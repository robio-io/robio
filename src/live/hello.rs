// SPDX-License-Identifier: MPL-2.0
//! Capability negotiation. Keep legacy Join and Welcome exactly
//! as deployed. A distinct opcode separates a checked join from a legacy resume.
use crate::project::Contract;
use anyhow::{Result, ensure};

pub const MISMATCH: u8 = 10;
const CHECKED: u8 = 11;
pub const CONFIRM: u8 = 12;
pub const PROBE: u8 = 13;
pub const RECOVER: u8 = 14;
pub const DROP_IN: u8 = 15;
pub const REMATCH: u8 = 16;
pub const READY: u8 = 17;
pub const FINISHED: u8 = 18;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hello {
    pub sparse: bool,
    pub rematch: bool,
    pub finished: bool,
    pub contract: Option<[u8; 16]>,
    pub resume: Option<(usize, [u8; 16])>,
    pub attempt: Option<[u8; 16]>,
}
impl Hello {
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let (sparse, contract, rest) = match (bytes.first(), bytes.len()) {
            (Some(1), 18 | 35) => (false, None, &bytes[18..]),
            (Some(1), 19 | 36) if bytes.last() == Some(&1) => {
                (true, None, &bytes[18..bytes.len() - 1])
            }
            (Some(&CHECKED), 35 | 52) if bytes[18] <= 1 => (
                bytes[18] == 1,
                Some(bytes[19..35].try_into()?),
                &bytes[35..],
            ),
            (Some(&CHECKED), 51 | 68)
                if matches!(bytes[18], 2 | 3 | 6 | 7)
                    || (bytes[1] == 2 && matches!(bytes[18], 10 | 11 | 14 | 15)) =>
            {
                (
                    bytes[18] & 1 != 0,
                    Some(bytes[19..35].try_into()?),
                    &bytes[51..],
                )
            }
            _ => anyhow::bail!("invalid join"),
        };
        let attempt = if contract.is_some() && bytes[18] & 2 != 0 {
            let nonce: [u8; 16] = bytes[35..51].try_into()?;
            ensure!(nonce != [0; 16], "empty join attempt secret");
            Some(nonce)
        } else {
            None
        };
        let resume = if rest.is_empty() {
            None
        } else {
            ensure!(rest[0] < 128, "invalid seat");
            Some((usize::from(rest[0]), rest[1..].try_into()?))
        };
        Ok(Self {
            finished: attempt.is_some() && bytes[18] & 8 != 0,
            rematch: attempt.is_some() && bytes[18] & 4 != 0,
            sparse,
            contract,
            resume,
            attempt,
        })
    }
    pub fn recovery(bytes: &[u8]) -> Result<Self> {
        ensure!(
            matches!(bytes.len(), 51 | 68) && bytes[0] == RECOVER,
            "invalid recovery probe"
        );
        let mut checked = bytes.to_vec();
        checked[0] = CHECKED;
        let hello = Self::decode(&checked)?;
        ensure!(hello.attempt.is_some(), "missing recovery secret");
        Ok(hello)
    }
    fn flags(&self) -> u8 {
        u8::from(self.sparse)
            | (u8::from(self.attempt.is_some()) << 1)
            | (u8::from(self.rematch) << 2)
            | (u8::from(self.finished) << 3)
    }
    pub fn matches(&self, room: Contract) -> bool {
        self.contract.map_or(!room.required, |id| id == room.id)
    }
    pub fn encode(self, version: u8, key: &[u8; 16]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(68);
        bytes.extend([if self.contract.is_some() { CHECKED } else { 1 }, version]);
        bytes.extend(key);
        if self.contract.is_some() {
            self.extend_welcome(&mut bytes);
        }
        if let Some(secret) = self.attempt {
            bytes.extend(secret);
        }
        if let Some((seat, ticket)) = self.resume {
            bytes.push(seat as u8);
            bytes.extend(ticket);
        }
        if self.sparse && self.contract.is_none() {
            bytes.push(1);
        }
        bytes
    }
    pub fn extend_welcome(self, bytes: &mut Vec<u8>) {
        if let Some(id) = self.contract {
            bytes.push(self.flags());
            bytes.extend(id);
        } else if self.sparse {
            bytes.push(1);
        }
    }
    pub fn accepts_welcome(self, version: u8, welcome: &[u8]) -> bool {
        let base = if version == 2 { 31 } else { 21 };
        let Some(tail) = welcome.get(base..) else {
            return false;
        };
        match self.contract {
            Some(id) => tail.len() == 17 && tail[0] == self.flags() && tail[1..] == id,
            None if self.sparse => tail == [1],
            None => tail.is_empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_and_checked_lengths_are_disjoint_by_opcode() {
        for version in [1, 2] {
            for sparse in [true, false] {
                for contract in [None, Some([7; 16])] {
                    for resume in [None, Some((127, [1; 16]))] {
                        let hello = Hello {
                            rematch: false,
                            finished: false,
                            contract,
                            attempt: None,
                            sparse,
                            resume,
                        };
                        let bytes = hello.encode(version, &[2; 16]);
                        assert_eq!(Hello::decode(&bytes).unwrap(), hello);
                        let mut welcome = vec![0; if version == 1 { 21 } else { 31 }];
                        hello.extend_welcome(&mut welcome);
                        assert!(hello.accepts_welcome(version, &welcome));
                        welcome.push(1);
                        assert!(!hello.accepts_welcome(version, &welcome));
                        if contract.is_some() {
                            for len in 0..=54 {
                                let mut input = bytes.clone();
                                input.resize(len, 0);
                                assert_eq!(Hello::decode(&input).is_ok(), matches!(len, 35 | 52));
                            }
                            let mut invalid = bytes;
                            invalid[18] = 2;
                            assert!(Hello::decode(&invalid).is_err());
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn confirmed_joins_roundtrip_without_ambiguous_flags_or_truncated_secrets() {
        for version in [1, 2] {
            for sparse in [true, false] {
                for resume in [None, Some((127, [7; 16]))] {
                    let hello = Hello {
                        rematch: false,
                        finished: false,
                        contract: Some([8; 16]),
                        sparse,
                        resume,
                        attempt: Some([5; 16]),
                    };
                    let data = hello.encode(version, &[9; 16]);
                    assert_eq!(data.len(), if resume.is_some() { 68 } else { 51 });
                    assert_eq!(Hello::decode(&data).unwrap(), hello);
                    for len in 0..=70 {
                        let mut input = data.clone();
                        input.resize(len, 0);
                        assert_eq!(Hello::decode(&input).is_ok(), matches!(len, 51 | 68));
                    }
                    let mut welcome = vec![0; if version == 1 { 21 } else { 31 }];
                    hello.extend_welcome(&mut welcome);
                    assert!(hello.accepts_welcome(version, &welcome));
                    let pos = welcome.len() - 17;
                    welcome[pos] &= 1;
                    assert!(!hello.accepts_welcome(version, &welcome));
                    let mut invalid = data.clone();
                    invalid[35..51].fill(0);
                    assert!(Hello::decode(&invalid).is_err());
                    let mut invalid = data;
                    invalid[18] |= 4;
                    let capable = Hello {
                        rematch: true,
                        ..hello
                    };
                    assert_eq!(Hello::decode(&invalid).unwrap(), capable);
                    assert_eq!(capable.encode(version, &[9; 16]), invalid);
                    invalid[18] |= 8;
                    if version == 2 {
                        let finished = Hello {
                            finished: true,
                            ..capable
                        };
                        assert_eq!(Hello::decode(&invalid).unwrap(), finished);
                        assert_eq!(finished.encode(version, &[9; 16]), invalid);
                    } else {
                        assert!(Hello::decode(&invalid).is_err());
                    }
                    invalid[18] |= 16;
                    assert!(Hello::decode(&invalid).is_err());
                }
            }
        }
    }
}
