// SPDX-License-Identifier: MPL-2.0
//! ABI 2. Host chooses the actor and controller before invoking game code.
//! One tick shares a fuel budget across strategy calls and simulation.
use super::*;

pub(super) struct Adapter {
    contract: project::Contract,
    bot: TypedFunc<(i32, i32), i32>,
    fill: bool,
    grace: u32,
    last_seen: Vec<u32>,
}

impl Adapter {
    pub fn new(
        instance: &Instance,
        store: &mut StoreState,
        contract: project::Contract,
    ) -> Result<Self> {
        Ok(Self {
            contract,
            bot: instance.get_typed_func(store, "robio_bot")?,
            fill: false,
            grace: 0,
            last_seen: Vec::new(),
        })
    }

    pub fn init(&mut self, memory: &[u8], start: usize, n: u8, hz: u8, fill: bool) -> Result<()> {
        let buffer = memory
            .get(start..)
            .context("invalid WASM exchange address")?;
        ensure!(
            buffer.len() >= usize::from(n) * 8194
                && buffer.starts_with(self.contract.hex().as_bytes()),
            "P002: incompatible WASM ABI 2 module or buffer"
        );
        self.fill = fill;
        self.grace = 3 * u32::from(hz);
        self.last_seen = vec![0; usize::from(n)];
        Ok(())
    }

    // Checkpoints also bind the host policy and preserve the remaining human grace.
    pub fn bind(&self, header: &mut Vec<u8>) {
        header.extend(b"ABI2");
        header.extend(self.contract.id);
        header.push(self.fill.into());
    }

    pub fn save(&self, header: &mut Vec<u8>) {
        for tick in &self.last_seen {
            header.extend(tick.to_le_bytes());
        }
    }

    pub fn restore(&mut self, data: &mut &[u8], tick: u32) -> Result<()> {
        for seen in &mut self.last_seen {
            let mut bytes = [0; 4];
            data.read_exact(&mut bytes)?;
            *seen = u32::from_le_bytes(bytes);
            ensure!(*seen <= tick, "invalid checkpoint presence");
        }
        Ok(())
    }

    fn controller(&mut self, tick: u32, id: usize, human: bool) -> u8 {
        if human {
            self.last_seen[id] = tick;
            1
        } else if self.fill && tick.saturating_sub(self.last_seen[id]) > self.grace {
            2
        } else {
            0
        }
    }
}

impl Guest {
    pub(super) fn exchange_private(
        &mut self,
        p: &project::Project,
        tick: u32,
        connected: u128,
        reader: &mut impl Read,
        inputs: &mut Vec<u8>,
        response: &mut Vec<u8>,
    ) -> Result<()> {
        let adapter = self.adapter.as_mut().context("expected WASM ABI 2")?;
        self.store.set_fuel(FUEL)?;
        inputs.clear();
        let mut command = [0; 512];
        for id in 0..usize::from(p.seats) {
            let mut item = [0; 5];
            reader.read_exact(&mut item)?;
            let mut size = usize::from(u16::from_le_bytes([item[0], item[1]]));
            ensure!(size <= command.len(), "oversized human command");
            reader.read_exact(&mut command[..size])?;
            // A queued human command also wins a disconnect race.
            let control = adapter.controller(tick, id, size != 0 || connected & (1 << id) != 0);
            if control == 2 {
                size = adapter
                    .bot
                    .call(&mut self.store, (tick as i32, id as i32))?
                    .try_into()?;
                ensure!(size <= command.len(), "P011: oversized bot command");
                self.memory
                    .read(&self.store, self.input, &mut command[..size])?;
            }
            if size != 0 {
                p.layout
                    .input(&command[..size])
                    .with_context(|| format!("P004: invalid command for seat {id}"))?;
            }
            inputs.push(control);
            inputs.extend_from_slice(&item[2..]);
            inputs.extend((size as u16).to_le_bytes());
            inputs.extend_from_slice(&command[..size]);
        }
        self.memory.write(&mut self.store, self.input, inputs)?;
        let size: usize = self.step.call(&mut self.store, tick as i32)?.try_into()?;
        ensure!(
            size <= usize::from(p.seats) * 8194,
            "P006: oversized view batch"
        );
        response.resize(size, 0);
        self.memory.read(&self.store, self.output, response)?;
        let mut batch = &response[..];
        let layout = p.layout.view.as_ref().context("missing view layout")?;
        for id in 0..p.seats {
            let mut length = [0; 2];
            batch.read_exact(&mut length)?;
            let (view, rest) = batch
                .split_at_checked(usize::from(u16::from_le_bytes(length)))
                .context("P006: truncated view")?;
            layout
                .check(view)
                .with_context(|| format!("P006: invalid view for seat {id}"))?;
            batch = rest;
        }
        ensure!(batch.is_empty(), "P006: extra bytes after private views");
        Ok(())
    }
}
