// SPDX-License-Identifier: MPL-2.0
//! Materialize a party with an all-or-nothing directory rename. Only
//! nonsecret metadata and paths to the final files may reach CLI stdout.
use crate::{live::guest, release::Stage};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) struct Export {
    stage: Stage,
    destination: PathBuf,
    pub request_id: String,
}
impl Export {
    pub fn new(path: &Path) -> Result<Self> {
        let name = path
            .file_name()
            .context("expected a new directory for player files")?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let destination = parent.canonicalize()?.join(name);
        ensure!(
            destination.to_str().is_some(),
            "use a UTF-8 output directory"
        );
        match destination.symlink_metadata() {
            Ok(_) => anyhow::bail!(
                "party destination already exists. Check for previously issued invitations or choose a new directory"
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let stage = Stage::create(&destination)?;
        let mut hash = blake3::Hasher::new_derive_key("robio party destination v1");
        hash.update(destination.as_os_str().as_encoded_bytes());
        let request_id = hash.finalize().to_hex().to_string();
        Ok(Self {
            stage,
            destination,
            request_id,
        })
    }

    pub fn install(self, booking: &Value, links: Option<Value>) -> Result<Value> {
        let seats = booking["seats"].as_array().context("missing party seats")?;
        let links = links
            .as_ref()
            .and_then(Value::as_array)
            .context("missing private player invitations")?;
        ensure!(
            !seats.is_empty() && seats.len() == links.len(),
            "incomplete party"
        );
        let mut files = Vec::with_capacity(seats.len());
        for (seat, link) in seats.iter().zip(links) {
            let id = seat
                .as_u64()
                .filter(|&id| id < 128)
                .context("invalid seat number")?;
            ensure!(
                link["seat"] == id && link["contractId"] == booking["contractId"],
                "seat or contract mismatch"
            );
            let name = format!("seat-{id}.robio-seat.json");
            let path = self.destination.join(&name);
            let mut saved = guest::save(&self.stage.path().join(&name), link)?;
            saved["file"] = json!(path);
            saved["next"][2] = json!(path);
            files.push(saved);
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        ensure!(
            files
                .iter()
                .all(|f| f["expiresAt"].as_u64().is_some_and(|end| end > now)),
            "seat invitation expired during export"
        );
        self.stage.finish(&self.destination)?;
        Ok(Value::Array(files))
    }
}
