//! The record of one launch (docs/cli.md § Runtime behavior): what its key is revoked by, now
//! or, when the launch dies, by the next one.

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::{launch_dir, say};
use crate::agents::now_stamp;
use crate::api;
use crate::state::StateFile;

const REVOKE_TIMEOUT: Duration = Duration::from_secs(15);
/// A record with no key id is a launch that has not minted yet; older than this it is one
/// that died there.
const UNMINTED_RECORD_AGE: Duration = Duration::from_secs(60);

/// What a record says about its launch. Never the plaintext key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct RecordBody {
    /// The sign-in the key belongs to: only a launch signed in as the same device against
    /// the same server can revoke it, so only that one touches the record.
    pub(super) base_url: String,
    pub(super) device_id: String,
    pub(super) key_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) key_id: Option<String>,
}

/// One launch's record: `<launch-id>.lock`, held under an exclusive OS lock for as long as
/// the launch lives. The OS drops the lock when the process dies, however it dies — which
/// is how the next launch tells a dead launch from a running one.
pub(super) struct Record {
    pub(super) path: PathBuf,
    /// The handle the lock is on. Everything is written through it, in place: replacing
    /// the file would leave the lock on a file nobody can see.
    lock: fs::File,
    pub(super) body: RecordBody,
}

impl Record {
    pub(super) fn create(dir: &Path, body: RecordBody) -> Result<Self> {
        create_private_dir(dir)?;
        let base = format!("{}-{}", now_stamp(), std::process::id());
        for n in 0..100 {
            let id = if n == 0 { base.clone() } else { format!("{base}-{n}") };
            let path = dir.join(format!("{id}.lock"));
            match private_options().create_new(true).open(&path) {
                Ok(lock) => {
                    // Blocking: a sweep may hold a record it is looking at for an instant.
                    if let Err(e) = lock.lock() {
                        say(format_args!("· {} cannot be locked ({e}) — if this launch dies, its key is not revoked automatically", dir.display()));
                    }
                    let mut record = Self { path, lock, body };
                    record.write()?;
                    return Ok(record);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e).with_context(|| format!("cannot create {}", path.display())),
            }
        }
        bail!("cannot create a launch record in {}", dir.display())
    }

    /// In place, and never shorter first: the record only ever grows (it gains the key
    /// id), so a write cut short leaves the old text's head, not an empty file.
    fn write(&mut self) -> Result<()> {
        let text = serde_json::to_vec(&self.body)?;
        self.lock.seek(SeekFrom::Start(0))?;
        self.lock.write_all(&text)?;
        self.lock.set_len(text.len() as u64)?;
        self.lock.sync_all()?;
        Ok(())
    }

    pub(super) fn set_key(&mut self, key_id: &str) -> Result<()> {
        self.body.key_id = Some(key_id.to_string());
        self.write().with_context(|| format!("cannot write {}", self.path.display()))
    }

    /// `<launch-id>.<suffix>` beside the record.
    pub(super) fn sibling(&self, suffix: &str) -> PathBuf {
        self.path.with_extension(suffix)
    }

    /// The session is over: its files go. The record itself stays when the key could not
    /// be revoked — unlocked once this returns, so the next launch's sweep picks it up.
    pub(super) fn finish(self, revoked: bool) {
        remove_files(&self.path, revoked);
    }
}

/// Remove a record's sibling files, and the record itself when `with_record`.
fn remove_files(record: &Path, with_record: bool) {
    for suffix in ["settings.json", "mcp.json", "models.json", "sessions"] {
        let _ = fs::remove_file(record.with_extension(suffix));
    }
    if with_record {
        let _ = fs::remove_file(record);
    }
}

/// A record no living launch holds, locked by whoever found it.
struct Dead {
    path: PathBuf,
    /// `None`: not a record this version wrote.
    body: Option<RecordBody>,
    _lock: fs::File,
}

/// The records in `dir` no living launch holds, and how many a running launch holds. Only
/// "would block" means alive; a record that cannot be locked for any other reason, or
/// that is still being written, is left out of both.
fn records(dir: &Path) -> (Vec<Dead>, usize) {
    let mut dead = Vec::new();
    let mut live = 0;
    let Ok(entries) = fs::read_dir(dir) else { return (dead, live) };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("lock") {
            continue;
        }
        let Ok(mut file) = fs::OpenOptions::new().read(true).write(true).open(&path) else { continue };
        match file.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => {
                live += 1;
                continue;
            }
            Err(fs::TryLockError::Error(_)) => continue,
        }
        let mut text = String::new();
        if file.seek(SeekFrom::Start(0)).is_err() || file.read_to_string(&mut text).is_err() {
            continue;
        }
        // A key id is `key_…` and nothing else: it goes into a request path, and a record
        // is only a file — one that says otherwise is not a record.
        let body: Option<RecordBody> = serde_json::from_str::<RecordBody>(&text).ok().filter(|b| b.key_id.as_deref().is_none_or(is_key_id));
        if body.as_ref().is_none_or(|b| b.key_id.is_none()) {
            // A launch that has just created its record — unless it has been so a while.
            let age = entry.metadata().and_then(|m| m.modified()).ok().and_then(|at| SystemTime::now().duration_since(at).ok());
            if age.is_none_or(|age| age < UNMINTED_RECORD_AGE) {
                continue;
            }
        }
        dead.push(Dead { path, body, _lock: file });
    }
    (dead, live)
}

fn is_key_id(id: &str) -> bool {
    id.starts_with("key_") && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Revoke the keys of launches that died and delete their files (docs/cli.md § `agent
/// launch`). Never fatal: what cannot be revoked now stays for the next launch. A record
/// of an earlier sign-in of this machine cannot be revoked from here at all — its
/// credentials are gone — so it is deleted with a line saying where the key can be.
pub(super) async fn sweep(dir: &Path, base_url: &str, device_id: &str, access: &str) {
    for dead in records(dir).0 {
        let Some(body) = &dead.body else {
            remove_files(&dead.path, true);
            say("· a launch record could not be read and was deleted — a key named \"…-launch@…\" on the Access page with no session running can be revoked there");
            continue;
        };
        if body.base_url != base_url || body.device_id != device_id {
            remove_files(&dead.path, true);
            say(format_args!(
                "· key \"{}\" was left by a launch under an earlier sign-in ({}) and cannot be revoked from this one — if that device is still on the Access page, revoke it there",
                body.key_name, body.base_url
            ));
            continue;
        }
        let Some(key_id) = &body.key_id else {
            remove_files(&dead.path, true);
            say(format_args!(
                "· a launch died while minting its key — if \"{}\" is on the Access page with no session running, revoke it there",
                body.key_name
            ));
            continue;
        };
        match tokio::time::timeout(REVOKE_TIMEOUT, api::delete_key(base_url, access, key_id)).await {
            Ok(Ok(_)) => {
                remove_files(&dead.path, true);
                say(format_args!("✓ revoked key \"{}\", left by a launch that did not exit cleanly", body.key_name));
            }
            _ => {
                // The plaintext goes either way; the record waits for the next launch.
                remove_files(&dead.path, false);
                say(format_args!("· key \"{}\", left by a launch that did not exit cleanly, could not be revoked now", body.key_name));
            }
        }
    }
}

/// `kano-proxy logout`, once the server confirmed the device gone — its keys went with it,
/// so this sign-in's dead records only need deleting.
pub fn forget_dead(state_path: &Path, base_url: &str, device_id: &str) {
    for dead in records(&launch_dir(state_path)).0 {
        if dead.body.as_ref().is_none_or(|b| b.base_url == base_url && b.device_id == device_id) {
            remove_files(&dead.path, true);
        }
    }
}

/// `(running, left by a launch that died)` — for `kano-proxy status` and `logout`.
pub fn counts(state_path: &Path) -> (usize, usize) {
    let (dead, live) = records(&launch_dir(state_path));
    (live, dead.len())
}

/// How a launch's key came to be gone.
pub(super) enum Gone {
    Revoked,
    /// The sign-in it belonged to is gone, and with a device go the keys it minted.
    WithDevice,
}

/// Revoke the launch's key when the agent has exited. The token is refreshed now, never
/// reused: the session may have outlived the one it started with (a laptop that slept
/// does not notice), and a `401` on the delete itself must not be read as "already gone".
pub(super) async fn revoke(file: &StateFile, body: &RecordBody, key_id: &str) -> std::result::Result<Gone, String> {
    let state = file.load().map_err(|e| format!("{e:#}"))?;
    if state.base_url != body.base_url || state.device_id.as_deref() != Some(body.device_id.as_str()) {
        // Signed out (or in again as another device) during the session: nothing here
        // can revoke the key any more, and nothing needs to if the device is gone.
        return Ok(Gone::WithDevice);
    }
    let access = match api::fresh_access_token(file).await {
        Ok(access) => access,
        Err(e) if api::is_auth_rejection(&e) => return Ok(Gone::WithDevice),
        Err(e) => return Err(format!("{e:#}")),
    };
    match tokio::time::timeout(REVOKE_TIMEOUT, api::delete_key(&body.base_url, &access, key_id)).await {
        Ok(Ok(_)) => Ok(Gone::Revoked),
        Ok(Err(e)) => Err(format!("{e:#}")),
        Err(_) => Err(format!("no answer in {} s", REVOKE_TIMEOUT.as_secs())),
    }
}

fn private_options() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// A new file, `0600` from the moment it exists — it may hold the key.
pub(super) fn write_new_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = private_options().create_new(true).open(path).with_context(|| format!("cannot write {}", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// `0700`, also when it already existed looser: the names in it are the launches running.
fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).with_context(|| format!("cannot restrict {}", dir.display()))?;
    }
    Ok(())
}
