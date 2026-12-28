// SPDX-License-Identifier: MPL-2.0
//! Fluxyard ABI: no imports, one shared view. Guest memory offsets are never host pointers.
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
}
impl Guest {
    pub fn new(bytes: &[u8]) -> Result<Self> {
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
        Ok(Self {
            memory: instance
                .get_memory(&mut store, "memory")
                .context("missing memory")?,
            init_fn: instance.get_typed_func(&mut store, "init")?,
            step: instance.get_typed_func(&mut store, "step")?,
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

    // Fluxyard keeps all persistent state in linear memory. Only restore at a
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
        match op[0] {
            b'S' => {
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
                let mut bytes = Vec::new();
                flate2::read::ZlibDecoder::new(&data[header.len()..])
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

pub(super) fn serve(n: u8, fill: bool) -> Result<()> {
    let hz: u8 = std::env::var("ROBIO_TICK_HZ")?.parse()?;
    ensure!((30..=128).contains(&hz), "unsupported Fluxyard clock");
    let mut socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut reader = io::BufReader::new(socket.try_clone()?);
    let mut guest = Guest::new(&project::read_bounded(Path::new("game.wasm"), MAX_MODULE)?)?;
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
        for row in inputs.chunks_exact_mut(7) {
            let mut item = [0; 5];
            reader.read_exact(&mut item)?;
            let size = u16::from_le_bytes([item[0], item[1]]);
            ensure!(matches!(size, 0 | 3), "unexpected Fluxyard command");
            row[0] = size as u8;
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
