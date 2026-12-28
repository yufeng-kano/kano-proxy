//! Following the transcript file Claude Code writes.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use super::relay::MAX_LINE_BYTES;

/// The only session entries the web page reads. The rest (request bodies, file snapshots) is
/// large enough to push the conversation out of the bounded transcript, so it stays local.
const RELAYED_ENTRIES: [&str; 5] = ["user", "assistant", "system", "permission-mode", "mode"];

pub(super) fn is_relayed(line: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Entry<'a> {
        #[serde(rename = "type", borrow)]
        kind: std::borrow::Cow<'a, str>,
    }
    serde_json::from_str::<Entry>(line).is_ok_and(|entry| RELAYED_ENTRIES.contains(&entry.kind.as_ref()))
}

pub(super) fn claude_config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".claude"))
}

fn find_transcript(config_dir: &Path, session_id: &str) -> Option<PathBuf> {
    let projects = config_dir.join("projects");
    let entries = std::fs::read_dir(&projects).ok()?;
    for entry in entries.flatten() {
        let candidate = entry.path().join(format!("{session_id}.jsonl"));
        if candidate.is_file() {
            return Some(candidate);
        }
        if entry.path().is_dir() {
            if let Ok(children) = std::fs::read_dir(entry.path()) {
                for child in children.flatten() {
                    let candidate = child.path().join(format!("{session_id}.jsonl"));
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
    }
    None
}

pub(super) fn watch_transcript(
    config_dir: PathBuf,
    session_id: String,
    stop: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<String>,
) {
    let mut file: Option<std::fs::File> = None;
    let mut pending: Vec<u8> = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        if file.is_none() {
            if let Some(path) = find_transcript(&config_dir, &session_id) {
                file = std::fs::File::open(&path).ok();
            }
        }
        if let Some(open) = file.as_mut() {
            let mut chunk = [0u8; 64 * 1024];
            loop {
                match open.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        pending.extend_from_slice(&chunk[..n]);
                        while let Some(pos) = pending.iter().position(|b| *b == b'\n') {
                            let line = pending.drain(..=pos).collect::<Vec<u8>>();
                            let line =
                                String::from_utf8_lossy(&line[..line.len().saturating_sub(1)])
                                    .to_string();
                            if line.len() <= MAX_LINE_BYTES
                                && is_relayed(&line)
                                && tx.send(line).is_err()
                            {
                                return;
                            }
                        }
                        if pending.len() > MAX_LINE_BYTES {
                            pending.clear();
                        }
                    }
                    Err(_) => break,
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}
