// SPDX-License-Identifier: MIT-0
// A two-seat ready check with no Robio SDK or third-party dependencies.
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::{fd::AsFd, unix::net::UnixStream};

fn main() -> io::Result<()> {
    // Duplicate descriptor zero rather than taking ownership of stdin.
    let mut socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut input = BufReader::new(socket.try_clone()?);
    let mut ready = 0u8;
    let mut header = [0; 6];
    while !input.fill_buf()?.is_empty() {
        input.read_exact(&mut header)?;
        // u32 tick, u8 seat count, then ceil(seats/8) presence bytes.
        let [_, _, _, _, 2, online @ 0..=3] = header else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        // A player who leaves must explicitly ready up after reconnecting.
        ready &= online;
        for id in 0..2 {
            let mut size = [0; 2];
            input.read_exact(&mut size)?;
            match u16::from_le_bytes(size) {
                0 => continue,
                1 => {
                    let mut value = [0];
                    input.read_exact(&mut value)?;
                    let bit = 1 << id;
                    if online & bit != 0 && value[0] <= 1 {
                        ready = (ready & !bit) | (value[0] << id);
                    }
                }
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        // A length prefix and a two-byte view for each player.
        socket.write_all(&[2, 0, online, ready, 2, 0, online, ready])?;
    }
    Ok(())
}
