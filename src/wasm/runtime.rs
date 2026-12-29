// SPDX-License-Identifier: MPL-2.0
//! No imports. Guest exchange buffers are bounds checked in linear memory.
mod adapter;
use super::*;
use std::{
    io,
    os::{fd::AsFd, unix::net::UnixStream},
};
use wasmi::{
    Config, Engine, Instance, Memory, Module, Store, StoreLimits, StoreLimitsBuilder, TypedFunc,
};

const HEAP: usize = 8 << 20;
const FUEL: u64 = 20_000_000;
type StoreState = Store<StoreLimits>;
pub(super) struct Guest {
    store: StoreState,
    memory: Memory,
    init_fn: TypedFunc<(i32, i32, i32), i32>,
    step: TypedFunc<i32, i32>,
    input: usize,
    output: usize,
    hash: blake3::Hash,
    adapter: Option<adapter::Adapter>,
}
impl Guest {
    pub fn new(bytes: &[u8], contract: Option<project::Contract>) -> Result<Self> {
        let mut cfg = Config::default();
        cfg.consume_fuel(true)
            .compilation_mode(wasmi::CompilationMode::Eager);
        let engine = Engine::new(&cfg);
        let module = Module::new(&engine, bytes)?;
        ensure!(
            module.imports().next().is_none(),
            "WASM imports are disabled"
        );
        let limits = StoreLimitsBuilder::new()
            .memory_size(HEAP)
            .table_elements(4096)
            .instances(1)
            .tables(1)
            .memories(1)
            .build();
        let mut store = Store::new(&engine, limits);
        store.limiter(|x| x);
        store.set_fuel(FUEL)?;
        let instance = Instance::new(&mut store, &module, &[])?;
        let (init, step, adapter) = if let Some(id) = contract {
            (
                "robio_init",
                "robio_step",
                Some(adapter::Adapter::new(&instance, &mut store, id)?),
            )
        } else {
            ("init", "step", None)
        };
        Ok(Self {
            adapter,
            memory: instance
                .get_memory(&mut store, "memory")
                .context("missing memory")?,
            init_fn: instance.get_typed_func(&mut store, init)?,
            step: instance.get_typed_func(&mut store, step)?,
            input: 0,
            output: 0,
            store,
            hash: blake3::hash(bytes),
        })
    }
    pub fn init(&mut self, n: u8, hz: u8, fill: bool) -> Result<()> {
        self.input = self
            .init_fn
            .call(&mut self.store, (n.into(), hz.into(), fill.into()))?
            .try_into()?;
        if let Some(adapter) = &mut self.adapter {
            self.output = self.input;
            return adapter.init(self.memory.data(&self.store), self.input, n, hz, fill);
        }
        self.output = self.input + usize::from(n) * 7;
        ensure!(
            self.output + 8192 <= self.memory.data_size(&self.store),
            "invalid exchange buffer"
        );
        Ok(())
    }
    fn advance(&mut self, tick: u32, inputs: &[u8], out: &mut [u8]) -> Result<usize> {
        self.store.set_fuel(FUEL)?;
        self.memory.write(&mut self.store, self.input, inputs)?;
        let size: usize = self.step.call(&mut self.store, tick as i32)?.try_into()?;
        ensure!((1..=out.len()).contains(&size), "invalid WASM view length");
        self.memory
            .read(&self.store, self.output, &mut out[..size])?;
        Ok(size)
    }

    // Guests keep persistent state in linear memory. Only restore at a
    // call boundary, on the identical module and tick, in the private worker.
    fn checkpoint(
        &mut self,
        tick: u32,
        reader: &mut impl Read,
        channel: &mut UnixStream,
    ) -> Result<()> {
        let mut op = [0];
        reader.read_exact(&mut op)?;
        let mut header = self.hash.as_bytes().to_vec();
        header.extend(tick.to_le_bytes());
        if let Some(adapter) = &self.adapter {
            adapter.bind(&mut header);
        }
        match op[0] {
            b'S' => {
                if let Some(adapter) = &self.adapter {
                    adapter.save(&mut header);
                }
                let mut zip = flate2::write::ZlibEncoder::new(header, flate2::Compression::fast());
                zip.write_all(self.memory.data(&self.store))?;
                let data = zip.finish()?;
                ensure!(data.len() <= 1 << 20, "checkpoint too large");
                channel.write_all(&(data.len() as u32).to_le_bytes())?;
                channel.write_all(&data)?;
            }
            b'L' => {
                let mut size = [0; 4];
                reader.read_exact(&mut size)?;
                let size = u32::from_le_bytes(size) as usize;
                ensure!(
                    size > header.len() && size <= 1 << 20,
                    "bad checkpoint length"
                );
                let mut data = vec![0; size];
                reader.read_exact(&mut data)?;
                ensure!(
                    data.starts_with(&header),
                    "checkpoint module or tick mismatch"
                );
                let mut compressed = &data[header.len()..];
                if let Some(adapter) = &mut self.adapter {
                    adapter.restore(&mut compressed, tick)?;
                }
                let mut bytes = Vec::new();
                flate2::read::ZlibDecoder::new(compressed)
                    .take(HEAP as u64 + 1)
                    .read_to_end(&mut bytes)?;
                let old = self.memory.data_size(&self.store);
                ensure!(
                    bytes.len() >= old && bytes.len() <= HEAP && bytes.len().is_multiple_of(65536),
                    "bad WASM checkpoint"
                );
                if bytes.len() > old {
                    self.memory
                        .grow(&mut self.store, ((bytes.len() - old) / 65536) as u64)?;
                }
                self.memory.write(&mut self.store, 0, &bytes)?;
                channel.write_all(b"R")?;
            }
            _ => anyhow::bail!("bad checkpoint opcode"),
        }
        Ok(())
    }
}

pub(super) fn serve(n: u8, fill: bool, presence: bool, contract_v2: Option<String>) -> Result<()> {
    let hz: u8 = std::env::var("ROBIO_TICK_HZ")?.parse()?;
    ensure!((30..=128).contains(&hz), "unsupported Fluxyard clock");
    let mut socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut reader = io::BufReader::new(socket.try_clone()?);
    let manifest = if let Some(id) = contract_v2 {
        let p = project::manifest(Path::new("."))?;
        ensure!(
            p.wasm_abi == 2
                && p.contract().hex() == id
                && p.seats == n
                && p.tick_hz == hz
                && presence
                && fill == p.command.iter().any(|a| a == "--fill"),
            "P002: changed worker contract"
        );
        Some(p)
    } else {
        None
    };
    let mut guest = Guest::new(
        &project::read_bounded(Path::new("game.wasm"), MAX_MODULE)?,
        manifest.as_ref().map(project::Project::contract),
    )?;
    guest.init(n, hz, fill)?;
    let mut inputs = vec![0; usize::from(n) * 7];
    let mut view = [0; 8192];
    let mut response = Vec::new();
    let mut header = [0; 5];
    while reader.read(&mut header[..1])? != 0 {
        reader.read_exact(&mut header[1..])?;
        let tick = u32::from_le_bytes(header[..4].try_into()?);
        if header[4] == 0 {
            guest.checkpoint(tick, &mut reader, &mut socket)?;
            continue;
        }
        ensure!(header[4] == n, "unexpected seat count");
        let mut connected = [0u8; 16];
        if presence {
            reader.read_exact(&mut connected[..usize::from(n).div_ceil(8)])?;
        }
        if let Some(p) = &manifest {
            guest.exchange_private(
                p,
                tick,
                u128::from_le_bytes(connected),
                &mut reader,
                &mut inputs,
                &mut response,
            )?;
            socket.write_all(&response)?;
            continue;
        }
        for (seat, row) in inputs.as_chunks_mut::<7>().0.iter_mut().enumerate() {
            let mut item = [0; 5];
            reader.read_exact(&mut item)?;
            let size = u16::from_le_bytes([item[0], item[1]]);
            ensure!(matches!(size, 0 | 3), "unexpected Fluxyard command");
            row[0] = if size == 0 && connected[seat / 8] & (1 << (seat % 8)) != 0 {
                1
            } else {
                size as u8
            };
            row[4..].copy_from_slice(&item[2..]);
            if size == 3 {
                reader.read_exact(&mut row[1..4])?
            }
        }
        let size = guest.advance(tick, &inputs, &mut view)?;
        response.clear();
        for _ in 0..n {
            response.extend((size as u16).to_le_bytes());
            response.extend_from_slice(&view[..size]);
        }
        socket.write_all(&response)?;
    }
    Ok(())
}
