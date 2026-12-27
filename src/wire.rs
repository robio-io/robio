// SPDX-License-Identifier: MPL-2.0
//! Binary loopback protocol. The runtime replicates opaque fixed-width words.
//! The game defines their units and validates commands.
use anyhow::{Result, ensure};

pub const VERSION: u8 = 3;
pub const HZ: u32 = 60;
pub const BATCH: usize = 3;
pub const SEATS: usize = 2;
pub const WORDS: usize = 16;
pub type State = [i16; WORDS];
pub const FULL_SIZE: usize = 5 + 2 * WORDS;
const _: () = assert!(WORDS == 16);

pub const HELLO: u8 = 1;
pub const WELCOME: u8 = 2;
pub const FULL: u8 = 3;
pub const DELTA: u8 = 4;
pub const INPUT: u8 = 5;
pub const FINISHED: u8 = 6;
pub const FULL_ROOM: u8 = 7;
pub const READ_ONLY: u8 = 8;
pub const END: u8 = 9;
pub const RECEIPT: u8 = 10;
pub const GAP: u8 = 11;
pub const TICKET: u8 = 12;
pub const RECONNECT: u8 = 13;
pub const RESUME: u8 = 14;
pub const TIMING_BYTES: usize = 2;
pub const METRICS: usize = 8;

// Simulator metadata stays outside canonical frames so hashes are independent
// of delivery timing. The input acknowledgement is per seat.
pub fn timed(snapshot: &[u8], due: u32, ack: u32) -> Result<Vec<u8>> {
    let sent = tick(snapshot)?;
    ensure!(ack <= sent && due >= sent, "inconsistent delivery timing");
    let mut out = Vec::with_capacity(TIMING_BYTES + snapshot.len());
    out.extend(snapshot);
    out.push(u8::try_from(due - sent)?);
    out.push(u8::try_from(sent - ack)?);
    Ok(out)
}

pub fn timing(frame: &[u8], now: u32) -> Result<(u32, u32)> {
    ensure!(
        frame.len() >= 5 + TIMING_BYTES && tick(frame)? == now,
        "invalid delivery tick"
    );
    let delay = u32::from(frame[frame.len() - 2]);
    let lag = u32::from(frame[frame.len() - 1]);
    ensure!(delay <= HZ && lag <= now, "invalid delivery metadata");
    Ok((now + delay, now - lag))
}

pub fn tick(bytes: &[u8]) -> Result<u32> {
    ensure!(bytes.len() >= 5, "missing tick");
    Ok(u32::from_le_bytes(bytes[1..5].try_into()?))
}

pub fn full(tick: u32, state: &State) -> [u8; FULL_SIZE] {
    let mut frame = [0; FULL_SIZE];
    frame[0] = FULL;
    frame[1..5].copy_from_slice(&tick.to_le_bytes());
    for (field, value) in frame[5..].as_chunks_mut::<2>().0.iter_mut().zip(state) {
        field.copy_from_slice(&value.to_le_bytes());
    }
    frame
}

// WebSocket delivery is ordered and lossless. Use the prior frame as the base.
// Send a full state whenever the mask would cost as much as the omitted fields.
pub fn update(tick: u32, base: &State, state: &State) -> Vec<u8> {
    let mut mask = 0u16;
    for (index, (old, new)) in base.iter().zip(state).enumerate() {
        if old != new {
            mask |= 1 << index;
        }
    }
    let size = 7 + mask.count_ones() as usize * 2;
    if size >= FULL_SIZE {
        return full(tick, state).to_vec();
    }
    let mut out = Vec::with_capacity(size);
    out.push(DELTA);
    out.extend(tick.to_le_bytes());
    out.extend(mask.to_le_bytes());
    for (index, word) in state.iter().enumerate() {
        if mask & (1 << index) != 0 {
            out.extend(word.to_le_bytes());
        }
    }
    out
}

pub fn decode(bytes: &[u8], expected: u32, base: Option<&State>) -> Result<State> {
    ensure!(tick(bytes)? == expected, "unexpected snapshot tick");
    let (mut next, mask, fields) = match bytes[0] {
        FULL => ([0; WORDS], u16::MAX, &bytes[5..]),
        DELTA if bytes.len() >= 7 => {
            let mask = u16::from_le_bytes(bytes[5..7].try_into()?);
            (
                *base.ok_or_else(|| anyhow::anyhow!("missing baseline"))?,
                mask,
                &bytes[7..],
            )
        }
        _ => anyhow::bail!("invalid snapshot type or length"),
    };
    ensure!(
        fields.len() == 2 * mask.count_ones() as usize,
        "wrong snapshot length"
    );
    let mut values = fields.as_chunks::<2>().0.iter();
    for (i, word) in next.iter_mut().enumerate() {
        if mask & (1 << i) != 0 {
            *word = i16::from_le_bytes(*values.next().unwrap());
        }
    }
    Ok(next)
}

pub fn inputs(start: u32, commands: [u8; BATCH]) -> [u8; 5 + BATCH] {
    let mut frame = [0; 5 + BATCH];
    frame[0] = INPUT;
    frame[1..5].copy_from_slice(&start.to_le_bytes());
    frame[5..].copy_from_slice(&commands);
    frame
}

pub fn parse_inputs(bytes: &[u8], expected: u32) -> Result<[u8; BATCH]> {
    ensure!(
        bytes.len() == 5 + BATCH && bytes[0] == INPUT,
        "expected input batch"
    );
    ensure!(tick(bytes)? == expected, "stale or skipped input batch");
    Ok(bytes[5..].try_into()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_change_mask_round_trips_and_never_expands() {
        let base = [i16::MIN; WORDS];
        for mask in 0..=u16::MAX {
            let state = std::array::from_fn(|i| {
                if mask & (1 << i) != 0 {
                    i16::MAX
                } else {
                    base[i]
                }
            });
            let encoded = update(3, &base, &state);
            assert_eq!(
                encoded.len(),
                FULL_SIZE.min(7 + 2 * mask.count_ones() as usize)
            );
            assert_eq!(decode(&encoded, 3, Some(&base)).unwrap(), state);
        }
    }

    #[test]
    fn snapshot_metadata_is_relative_and_checked() {
        let state = full(90, &State::default());
        let packet = timed(&state, 95, 84).unwrap();
        assert_eq!(packet.len(), FULL_SIZE + 2);
        assert_eq!(timing(&packet, 90).unwrap(), (95, 84));
        assert!(timing(&packet, 87).is_err());
        assert!(timing(&[], 90).is_err());
        assert!(timed(&state, 89, 84).is_err());
        assert!(timed(&state, 91, 99).is_err());
        assert!(timed(&state, 400, 84).is_err());
    }

    #[test]
    fn invalid_frames_do_not_apply() {
        let base = [0; WORDS];
        let mut d = update(3, &base, &base);
        assert!(decode(&d, 3, None).is_err());
        assert!(decode(&d, 6, Some(&base)).is_err());
        d[6] = 128;
        assert!(decode(&d, 3, Some(&base)).is_err());
        let full = full(0, &base);
        for len in 0..full.len() {
            assert!(decode(&full[..len], 0, None).is_err());
        }
        assert!(parse_inputs(&full, 0).is_err());
        assert!(parse_inputs(&inputs(3, [0; BATCH]), 6).is_err());
    }
}

// Direct datagram experiment, deliberately separate from the reliable WebSocket
// service. A forwarding socket loses, duplicates and reorders actual packets.
#[cfg(test)]
mod datagram_trial {
    use super::*;
    use std::{net::UdpSocket, time::Duration};

    #[test]
    fn loopback_udp_never_applies_a_delta_across_a_gap() -> Result<()> {
        let socket = || UdpSocket::bind(("127.0.0.1", 0));
        let (sender, proxy, client) = (socket()?, socket()?, socket()?);
        for s in [&client, &proxy] {
            s.set_read_timeout(Some(Duration::from_secs(2)))?;
        }
        sender.connect(proxy.local_addr()?)?;
        let mut previous = State::default();
        let mut received = Vec::new();
        for n in 0..=6u32 {
            let mut state = previous;
            state[n as usize] = 10 + n as i16;
            let data = if n % 3 == 0 {
                full(3 * n, &state).to_vec()
            } else {
                update(3 * n, &previous, &state)
            };
            sender.send(&data)?;
            let mut buf = [0; FULL_SIZE];
            let count = proxy.recv(&mut buf)?;
            received.push(buf[..count].to_vec());
            previous = state;
        }
        let mut view = None;
        let mut confirmed = None;
        let mut applied = Vec::new();
        // Drop packet 1. Deliver 5 before 4 and duplicate it. Full 6 repairs.
        for id in [0, 2, 3, 5, 4, 4, 6] {
            proxy.send_to(&received[id], client.local_addr()?)?;
            let mut bytes = [0; FULL_SIZE];
            let len = client.recv(&mut bytes)?;
            let t = tick(&bytes[..len])?;
            if confirmed.is_some_and(|last| t <= last)
                || (bytes[0] == DELTA && confirmed != t.checked_sub(BATCH as u32))
            {
                continue;
            }
            view = Some(decode(&bytes[..len], t, view.as_ref())?);
            confirmed = Some(t);
            applied.push(t);
        }
        assert_eq!(applied, [0, 9, 12, 18]);
        assert_eq!(view, Some(previous));
        Ok(())
    }
}
