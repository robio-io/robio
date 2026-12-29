// SPDX-License-Identifier: MPL-2.0
//! Two-seat protocol 2 fixture. Each seat sees only its own last command.
use std::{
    io::{self, Read, Write},
    os::{fd::AsFd, unix::net::UnixStream},
};

fn main() -> io::Result<()> {
    let mut channel = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut views = [[0; 5]; 2];
    loop {
        let mut header = [0; 5];
        channel.read_exact(&mut header)?;
        assert_eq!(header[4], 2);
        for view in &mut views {
            let mut command = [0; 5]; // size and three timing bytes
            channel.read_exact(&mut command)?;
            match u16::from_le_bytes([command[0], command[1]]) {
                0 => (),
                5 => channel.read_exact(view)?,
                _ => panic!("unexpected command size"),
            }
        }
        for view in views {
            channel.write_all(&[5, 0])?;
            channel.write_all(&view)?;
        }
    }
}
