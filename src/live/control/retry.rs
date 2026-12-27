// SPDX-License-Identifier: MPL-2.0
//! Per-room idempotency for authenticated dispatchers. Keep refusals too.
//! Otherwise retrying after a later room committed could take newly freed
//! seats in an earlier room. Never evict a decision while the room runs.
use super::{Permit, hex};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io::Read, sync::Arc};

pub(in crate::live) const LIMIT: usize = 16_384;
pub(in crate::live) type Digest = [u8; 16];
fn digest(data: &[u8]) -> Digest {
    blake3::hash(data).as_bytes()[..16].try_into().unwrap()
}

pub(in crate::live) struct Request {
    key: Digest,
    scope: Digest,
}
impl Request {
    // The journal never stores the proof that retrieves a guest reservation.
    pub(super) fn guest(proof: &Digest) -> Self {
        let mut h = blake3::Hasher::new_derive_key("Robio drop-in request v1");
        h.update(proof);
        Self {
            key: h.finalize().as_bytes()[..16].try_into().unwrap(),
            scope: digest(b"Robio drop-in scope v1"),
        }
    }
    pub(super) fn new(key: &str, rooms: &[super::OperatorFile]) -> Result<Self> {
        ensure!(
            (1..=64).contains(&key.len())
                && key
                    .bytes()
                    .all(|x| x.is_ascii_alphanumeric() || b"._-".contains(&x)),
            "use 1..64 ASCII letters, numbers, dots, underscores or hyphens for --request-id"
        );
        let mut ordered = Vec::with_capacity(32 * rooms.len());
        for room in rooms {
            let key = super::operator_key(room)?;
            // Process-local operator keys change on every restart. A durable
            // pool's identity is the digest of its immutable private profile.
            let stable;
            let identity = if let Some(id) = &room.state_id {
                ensure!(
                    id.len() == 64
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                    "invalid room identity"
                );
                stable = blake3::hash(id.as_bytes());
                stable.as_bytes().as_slice()
            } else {
                key.as_bytes()
            };
            ensure!(
                !ordered.as_chunks::<32>().0.iter().any(|id| id == identity),
                "duplicate room in retryable match"
            );
            ordered.extend_from_slice(identity);
        }
        Ok(Self {
            key: digest(key.as_bytes()),
            scope: digest(&ordered),
        })
    }
    pub fn bytes(&self) -> [u8; 32] {
        let mut data = [0; 32];
        data[..16].copy_from_slice(&self.key);
        data[16..].copy_from_slice(&self.scope);
        data
    }
    pub fn read(input: &mut impl Read) -> std::io::Result<Self> {
        let mut key = [0; 16];
        let mut scope = [0; 16];
        input.read_exact(&mut key)?;
        input.read_exact(&mut scope)?;
        Ok(Self { key, scope })
    }
}

#[derive(Clone, Copy)]
pub(in crate::live) enum Decision {
    Conflict,
    Limit,
    Incompatible,
    Full,
    Booked([u8; 16]),
}

impl Decision {
    pub fn reply(self, permits: &[Arc<Permit>], count: u8, teams: u8, contract: &Value) -> Value {
        match self {
            Self::Conflict => json!({"ok":false,"code":"request_conflict",
                "message":"request ID already used with different rooms, party size or contract"}),
            Self::Limit => json!({"ok":false,"code":"request_limit",
                "message":"room retry history is full. Open a new pool for new parties"}),
            Self::Incompatible => json!({"ok":false,"code":"contract_mismatch"}),
            Self::Full => json!({"ok":false,"code":"no_capacity"}),
            Self::Booked(key) => {
                let reservation = hex(&key);
                let seats = permits
                    .iter()
                    .filter(|p| {
                        p.reservation.as_deref() == Some(reservation.as_str()) && p.valid(false)
                    })
                    .map(|p| p.seat)
                    .collect::<Vec<_>>();
                if seats.is_empty() || seats.len() != usize::from(count) {
                    return json!({"ok":false,"code":"reservation_stale",
                        "message":"original party expired or changed. Check room status before starting a new request"});
                }
                let first = seats[0];
                json!({"ok":true,"contractId":contract,"reservation":reservation,
                    "team":first % usize::from(teams),"seats":seats,"expiresAt":permits[first].unix_ms/1000})
            }
        }
    }
}

pub(in crate::live) type Stamp = (Digest, Digest);
pub(in crate::live) enum Lookup {
    Previous(Decision),
    New(Option<Stamp>),
}

#[derive(Default)]
pub(in crate::live) struct Ledger(BTreeMap<Digest, (Digest, Decision)>);
impl Ledger {
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn lookup(&self, request: Option<&Request>, count: u8, contract: &str) -> Result<Lookup> {
        let Some(request) = request else {
            return Ok(Lookup::New(None));
        };
        ensure!(contract.len() == 32, "invalid contract ID");
        let mut input = [0; 49];
        input[..16].copy_from_slice(&request.scope);
        input[16] = count;
        input[17..].copy_from_slice(contract.as_bytes());
        let signature = digest(&input);
        if let Some((prior, decision)) = self.0.get(&request.key) {
            if signature != *prior {
                return Ok(Lookup::Previous(Decision::Conflict));
            }
            return Ok(Lookup::Previous(*decision));
        }
        if self.len() >= LIMIT {
            return Ok(Lookup::Previous(Decision::Limit));
        }
        Ok(Lookup::New(Some((request.key, signature))))
    }
    pub fn record(&mut self, (id, signature): Stamp, decision: Decision) -> Result<()> {
        ensure!(
            self.len() < LIMIT && !self.0.contains_key(&id),
            "duplicate or excessive match decision"
        );
        self.0.insert(id, (signature, decision));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_limit_retains_every_previously_committed_decision() {
        let mut ledger = Ledger::default();
        let contract = "c".repeat(32);
        let request = |index: usize| Request {
            key: (index as u128).to_be_bytes(),
            scope: [13; 16],
        };
        for i in 0..LIMIT {
            let id = request(i);
            let Lookup::New(Some(stamp)) = ledger.lookup(Some(&id), 1, &contract).unwrap() else {
                panic!()
            };
            ledger.record(stamp, Decision::Booked(id.key)).unwrap();
        }
        assert!(matches!(
            ledger.lookup(Some(&request(LIMIT)), 1, &contract).unwrap(),
            Lookup::Previous(Decision::Limit)
        ));
        assert!(
            matches!(ledger.lookup(Some(&request(0)),1,&contract).unwrap(), Lookup::Previous(Decision::Booked(id)) if id==[0;16])
        );
        assert_eq!(ledger.len(), LIMIT);
    }
}
