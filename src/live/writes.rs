// SPDX-License-Identifier: MPL-2.0
//! Backpressure on the room's nonblocking WebSockets.
use super::{Duration, Instant, Message, Seat, io};
use tungstenite::Error;

// No separate application queue. The WebSocket and TLS limits still apply,
// so a large view may reach the byte limit before this time limit.
const GRACE: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct Writes {
    pub(super) blocked: Option<Instant>,
    pub(super) stalls: u64,
    pub(super) recovered: u64,
    pub(super) failures: u64,
    pub(super) last_error: Option<String>,
}

impl Writes {
    // Tungstenite retains a frame on WouldBlock, even after a partial write.
    // Never enqueue it twice. Later writes and explicit flushes preserve order.
    fn record(&mut self, result: tungstenite::Result<()>, now: Instant) -> bool {
        let reason = match result {
            Ok(()) => {
                if self.blocked.take().is_some() {
                    self.recovered += 1;
                }
                return true;
            }
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                let start = self.blocked.get_or_insert_with(|| {
                    self.stalls += 1;
                    now
                });
                if now.saturating_duration_since(*start) < GRACE {
                    return true;
                }
                "StallTimeout".to_owned()
            }
            Err(Error::Io(e)) => format!("{:?}", e.kind()),
            Err(Error::WriteBufferFull(_)) => "BufferFull".to_owned(),
            Err(Error::AlreadyClosed | Error::ConnectionClosed) => "Closed".to_owned(),
            Err(_) => "WebSocket".to_owned(),
        };
        self.blocked = None;
        self.failures += 1;
        self.last_error = Some(reason);
        false
    }
}

impl Seat {
    pub(super) fn write_message(&mut self, message: Message) -> bool {
        let Some(ws) = self.socket.as_mut() else {
            return false;
        };
        let result = ws.send(message);
        self.record_write(result)
    }

    fn record_write(&mut self, result: tungstenite::Result<()>) -> bool {
        if result.is_ok() && self.writes.blocked.is_none() {
            return true;
        }
        if self.writes.record(result, Instant::now()) {
            return true;
        }
        self.socket = None;
        false
    }

    pub(super) fn flush_socket(&mut self) -> bool {
        let Some(ws) = self.socket.as_mut() else {
            return false;
        };
        let result = ws.flush();
        self.record_write(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use tungstenite::{
        WebSocket,
        protocol::{Role, WebSocketConfig},
    };

    #[derive(Default)]
    struct Limited {
        budget: usize,
        bytes: Vec<u8>,
    }
    impl Read for Limited {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::WouldBlock.into())
        }
    }
    impl Write for Limited {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if self.budget == 0 {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let n = self.budget.min(data.len());
            self.bytes.extend(&data[..n]);
            self.budget -= n;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn socket() -> WebSocket<Limited> {
        let config = WebSocketConfig::default()
            .write_buffer_size(0)
            .max_write_buffer_size(32);
        WebSocket::from_raw_socket(Limited::default(), Role::Server, Some(config))
    }

    #[test]
    fn partial_frame_then_more_snapshots_flush_exactly_once_in_order() {
        let mut ws = socket();
        let mut writes = Writes::default();
        let now = Instant::now();
        ws.get_mut().budget = 3;
        for id in 1..=3 {
            let result = ws.send(Message::binary(vec![id; 3]));
            assert!(matches!(&result, Err(Error::Io(e)) if e.kind()==io::ErrorKind::WouldBlock));
            assert!(writes.record(result, now));
        }
        assert_eq!(writes.stalls, 1);
        ws.get_mut().budget = 50;
        assert!(writes.record(ws.flush(), now + GRACE / 2));
        assert_eq!(
            ws.get_ref().bytes,
            [130, 3, 1, 1, 1, 130, 3, 2, 2, 2, 130, 3, 3, 3, 3]
        );
        assert_eq!((writes.recovered, writes.failures), (1, 0));
        assert!(writes.blocked.is_none());
    }

    #[test]
    fn stalled_writer_cannot_extend_deadline_or_overflow_the_buffer() {
        let mut writes = Writes::default();
        let now = Instant::now();
        let mut ws = socket();
        assert!(writes.record(ws.send(Message::binary(vec![1])), now));
        assert!(writes.record(ws.flush(), now + GRACE / 2));
        assert!(!writes.record(ws.flush(), now + GRACE));
        assert_eq!(writes.last_error.as_deref(), Some("StallTimeout"));
        assert!(!writes.record(ws.send(Message::binary(vec![2; 32])), now));
        assert_eq!(writes.last_error.as_deref(), Some("BufferFull"));
        assert!(!writes.record(Err(Error::Io(io::ErrorKind::BrokenPipe.into())), now));
        assert_eq!(writes.last_error.as_deref(), Some("BrokenPipe"));
        assert_eq!(writes.failures, 3);
    }
}
