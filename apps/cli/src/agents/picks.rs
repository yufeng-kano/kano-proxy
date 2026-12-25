//! Separate model & effort (docs/cli.md § Command surface, `agent config`). Claude Code
//! saves a `/model` or `/effort` pick to the user's own `settings.json`, also from a launched
//! session. A launch with the setting on keeps those picks in a file of its own and puts the
//! user's file back.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::doc::{write_private, Doc, Kind};
use super::now_iso;

const TICK: Duration = Duration::from_millis(500);
/// How long a command of this session waits for the change it made to the settings file.
const COMMAND_WAIT: Duration = Duration::from_secs(2);
/// How long a change waits for the command that made it before it counts as another session's.
const CHANGE_WAIT: Duration = Duration::from_secs(3);

/// A model and the effort of each model: what the launches picked, or what the user's
/// `settings.json` holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picks {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub efforts: BTreeMap<String, String>,
}

impl Picks {
    /// The defaults in a Claude Code settings document.
    pub fn of(settings: &Doc) -> Self {
        let efforts = settings
            .get("modelSettings")
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|(model, own)| Some((model.clone(), own.get("effortLevel")?.as_str()?.to_string())))
            .collect();
        // `default` is Claude Code's word for no choice.
        let model = settings.get("model").and_then(|v| v.as_str().map(str::to_string)).filter(|m| m != "default");
        Self { model, efforts }
    }

    /// The launches' own picks. The first separate launch starts from the user's defaults.
    pub fn load(path: &Path, own: &Picks) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).with_context(|| format!("{} is not valid; delete it to start from your own defaults", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(own.clone()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_private(path, format!("{}\n", serde_json::to_string_pretty(self)?).as_bytes())
    }

    /// `modelSettings` for the launch's settings file.
    pub fn model_settings(&self) -> Value {
        Value::Object(self.efforts.iter().map(|(model, effort)| (model.clone(), json!({ "effortLevel": effort }))).collect())
    }
}

/// `<state dir>/claude-code-picks.json`.
pub fn picks_path(state_path: &Path) -> PathBuf {
    state_path.with_file_name("claude-code-picks.json")
}

/// The hidden `agent session-hook`, Claude Code's `SessionStart` hook in a separate launch:
/// appends the time and the session's transcript path to `sessions`. It never fails the session.
pub fn session_hook(sessions: &Path) {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let input: Value = serde_json::from_str(&input).unwrap_or_default();
    if let Some(transcript) = input["transcript_path"].as_str() {
        // The launch created the file; one that is gone belongs to a launch that ended.
        if let Ok(mut file) = fs::OpenOptions::new().append(true).open(sessions) {
            let _ = file.write_all(format!("{} {transcript}\n", now_millis()).as_bytes());
        }
    }
}

/// `2026-12-25T06:17:17.599Z`, the form of a transcript's timestamps.
fn now_millis() -> String {
    let millis = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().subsec_millis();
    format!("{}.{millis:03}Z", now_iso().trim_end_matches('Z'))
}

/// A command of the launched session that saved a default.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Command {
    /// `/model`, with the effort when it set one too.
    Model(Option<String>),
    /// `/effort`; `None` is `/effort auto`, which clears it.
    Effort(Option<String>),
}

/// The command a transcript line answers, when it saved a default at or after `since`.
fn saved_default(line: &str, since: &str) -> Option<Command> {
    // The cheap test first: most lines are model traffic, and some are large.
    if !line.contains("<local-command-stdout>") {
        return None;
    }
    let row: Value = serde_json::from_str(line).ok()?;
    // A resumed or branched session's transcript also holds the commands of its past.
    if row["timestamp"].as_str()? < since {
        return None;
    }
    let content = row["content"].as_str().or_else(|| row["message"]["content"].as_str())?;
    let answer = content.strip_prefix("<local-command-stdout>")?;
    if answer.starts_with("Effort level set to auto") || answer.starts_with("Cleared effort from settings") {
        return Some(Command::Effort(None));
    }
    if let Some(rest) = answer.strip_prefix("Set effort level to ") {
        // Not `(this session only)`; an organization's own default words the rest differently.
        return rest.contains("(saved").then(|| Command::Effort(rest.split_whitespace().next().map(str::to_string)));
    }
    let effort = answer.split_once(" with `").and_then(|(_, rest)| rest.split_once("` effort")).map(|(level, _)| level.to_string());
    (answer.starts_with("Set model to ") && answer.contains("saved as your default")).then_some(Command::Model(effort))
}

/// Keeps one launch's picks out of the user's settings while the session runs.
struct Watcher {
    settings: PathBuf,
    picks: PathBuf,
    sessions: PathBuf,
    /// What the user's file holds when no pick of this session is in it.
    own: Picks,
    /// How far each transcript has been read.
    read: BTreeMap<String, u64>,
    commands: Vec<(Command, Instant)>,
    /// What the file held on the last tick, and since when.
    seen: (Picks, Instant),
}

impl Watcher {
    fn tick(&mut self, now: Instant, last: bool) -> Result<()> {
        self.read_commands(now);
        // A file caught in the middle of a write reads on the next tick.
        let doc = match Doc::load(Kind::Json, &self.settings) {
            Ok(doc) => doc,
            Err(e) if last && !self.commands.is_empty() => return Err(e),
            Err(_) => return Ok(()),
        };
        let current = Picks::of(&doc);
        if current != self.seen.0 {
            self.seen = (current.clone(), now);
            // Claude Code may still be writing the rest of the same pick.
            if !last {
                return Ok(());
            }
        }
        if self.commands.is_empty() {
            if current != self.own && now - self.seen.1 >= CHANGE_WAIT {
                self.own = current;
            }
            return Ok(());
        }
        // A pick equal to what the user's file already held changes nothing there.
        if current == self.own && !last && self.commands.iter().any(|(_, at)| now - *at < COMMAND_WAIT) {
            return Ok(());
        }
        let mut picks = Picks::load(&self.picks, &self.own)?;
        for model in current.efforts.keys().chain(self.own.efforts.keys()) {
            let effort = current.efforts.get(model);
            if effort == self.own.efforts.get(model) {
                continue;
            }
            match effort {
                Some(effort) => picks.efforts.insert(model.clone(), effort.clone()),
                None => picks.efforts.remove(model),
            };
        }
        for (command, _) in &self.commands {
            let level = match command {
                Command::Model(effort) => {
                    picks.model = current.model.clone();
                    if effort.is_none() {
                        continue;
                    }
                    effort
                }
                Command::Effort(level) => level,
            };
            if current.efforts != self.own.efforts {
                continue;
            }
            // The answer does not name the model the effort is for. The file did not change, so
            // it is one the file already holds at this level and the picks do not: the picked
            // model when there are several, and none rather than a guess.
            let models: BTreeSet<&String> = current.efforts.keys().chain(picks.efforts.keys()).collect();
            let mut meant: Vec<String> =
                models.into_iter().filter(|m| current.efforts.get(*m) == level.as_ref() && picks.efforts.get(*m) != level.as_ref()).cloned().collect();
            if meant.len() > 1 {
                let picked = picks.model.as_deref().and_then(|m| m.split('[').next()).unwrap_or_default();
                meant.retain(|m| !picked.is_empty() && m.contains(picked));
            }
            if let [model] = &meant[..] {
                match level {
                    Some(level) => picks.efforts.insert(model.clone(), level.clone()),
                    None => picks.efforts.remove(model),
                };
            }
        }
        picks.save(&self.picks)?;
        self.restore(&current)?;
        // Only now: a write that failed is tried again on the next tick.
        self.commands.clear();
        Ok(())
    }

    /// Put back the values this session changed, and nothing else.
    fn restore(&self, picked: &Picks) -> Result<()> {
        if *picked == self.own {
            return Ok(());
        }
        // Through a link (a dotfiles repository), and with the file's own permissions.
        let path = fs::canonicalize(&self.settings).with_context(|| format!("cannot find {}", self.settings.display()))?;
        let Doc::Json(mut root) = Doc::load(Kind::Json, &path)? else { return Ok(()) };
        let settings = root.as_object_mut().context("the settings are not an object")?;
        if picked.model != self.own.model {
            match &self.own.model {
                Some(model) => settings.insert("model".into(), json!(model)),
                None => settings.shift_remove("model"),
            };
        }
        let models = settings.entry("modelSettings").or_insert_with(|| json!({})).as_object_mut().context("modelSettings is not an object")?;
        for model in picked.efforts.keys().chain(self.own.efforts.keys()) {
            let own = self.own.efforts.get(model);
            if picked.efforts.get(model) == own {
                continue;
            }
            let entry = models.entry(model.as_str()).or_insert_with(|| json!({}));
            let Some(fields) = entry.as_object_mut() else { continue };
            match own {
                Some(effort) => fields.insert("effortLevel".into(), json!(effort)),
                None => fields.shift_remove("effortLevel"),
            };
            if fields.is_empty() {
                models.shift_remove(model.as_str());
            }
        }
        if models.is_empty() {
            settings.shift_remove("modelSettings");
        }
        let permissions = fs::metadata(&path)?.permissions();
        write_private(&path, Doc::Json(root).render().as_bytes())?;
        fs::set_permissions(&path, permissions)?;
        Ok(())
    }

    /// The defaults this session saved since the last look at its transcripts.
    fn read_commands(&mut self, now: Instant) {
        let sessions = fs::read_to_string(&self.sessions).unwrap_or_default();
        // A transcript is reported again after `/compact`: its first report is the one that
        // tells this session's commands from older ones.
        let mut first = BTreeMap::new();
        for (since, transcript) in sessions.lines().filter_map(|line| line.split_once(' ')) {
            first.entry(transcript).or_insert(since);
        }
        for (transcript, since) in first {
            let read = self.read.entry(transcript.to_string()).or_insert(0);
            let Ok(mut file) = fs::File::open(transcript) else { continue };
            let mut new = Vec::new();
            if file.seek(SeekFrom::Start(*read)).is_err() || file.read_to_end(&mut new).is_err() {
                continue;
            }
            // Whole lines only: the rest is still being written.
            let Some(end) = new.iter().rposition(|b| *b == b'\n') else { continue };
            *read += end as u64 + 1;
            for line in String::from_utf8_lossy(&new[..end]).lines() {
                if let Some(command) = saved_default(line, since) {
                    self.commands.push((command, now));
                }
            }
        }
    }
}

/// A running watcher, on a thread of its own for the length of the session.
pub struct Watch {
    stop: mpsc::Sender<()>,
    thread: JoinHandle<Result<()>>,
}

impl Watch {
    /// `sessions` is the file the hook appends to; `own` is what `settings` holds now.
    pub fn start(settings: PathBuf, picks: PathBuf, sessions: PathBuf, own: Picks) -> Self {
        let mut watcher = Watcher {
            settings,
            picks,
            sessions,
            seen: (own.clone(), Instant::now()),
            own,
            read: BTreeMap::new(),
            commands: Vec::new(),
        };
        let (stop, stopped) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            // The terminal is the agent's: a failure is told when the session ends, unless a
            // later try made up for it.
            while let Err(mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(TICK) {
                let _ = watcher.tick(Instant::now(), false);
            }
            watcher.tick(Instant::now(), true)
        });
        Self { stop, thread }
    }

    /// The agent has exited: one last look, and what went wrong on the way.
    pub fn finish(self) -> Result<()> {
        drop(self.stop);
        self.thread.join().unwrap_or_else(|_| anyhow::bail!("the watcher stopped"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SINCE: &str = "2026-12-25T06:00:00.000Z";

    /// A transcript line the way Claude Code 2.1.358 writes a command's answer.
    fn answer(text: &str, timestamp: &str) -> String {
        json!({
            "type": "user",
            "message": { "role": "user", "content": format!("<local-command-stdout>{text}</local-command-stdout>") },
            "timestamp": timestamp,
        })
        .to_string()
    }

    fn efforts(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(m, e)| (m.to_string(), e.to_string())).collect()
    }

    struct Session {
        dir: PathBuf,
        watcher: Watcher,
        now: Instant,
    }

    impl Session {
        fn new(name: &str, settings: Value) -> Self {
            let dir = std::env::temp_dir().join(format!("kano-picks-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let file = |name: &str| dir.join(name);
            fs::write(file("settings.json"), settings.to_string()).unwrap();
            fs::write(file("t.jsonl"), "").unwrap();
            fs::write(file("sessions"), format!("{SINCE} {}\n", file("t.jsonl").display())).unwrap();
            let own = Picks::of(&Doc::load(Kind::Json, &file("settings.json")).unwrap());
            let now = Instant::now();
            let watcher = Watcher {
                settings: file("settings.json"),
                picks: file("picks.json"),
                sessions: file("sessions"),
                seen: (own.clone(), now),
                own,
                read: BTreeMap::new(),
                commands: Vec::new(),
            };
            Self { dir, watcher, now }
        }

        fn say(&self, line: &str) {
            let mut file = fs::OpenOptions::new().append(true).open(self.dir.join("t.jsonl")).unwrap();
            file.write_all(format!("{line}\n").as_bytes()).unwrap();
        }

        fn write(&self, settings: Value) {
            fs::write(self.dir.join("settings.json"), settings.to_string()).unwrap();
        }

        /// Ticks for `seconds`, twice a second.
        fn run(&mut self, seconds: u64) {
            for _ in 0..seconds * 2 {
                self.now += TICK;
                self.watcher.tick(self.now, false).unwrap();
            }
        }

        fn settings(&self) -> Value {
            serde_json::from_str(&fs::read_to_string(self.dir.join("settings.json")).unwrap()).unwrap()
        }

        fn picks(&self) -> Option<Picks> {
            fs::read_to_string(self.dir.join("picks.json")).ok().map(|text| serde_json::from_str(&text).unwrap())
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn only_an_answer_that_saved_a_default_in_this_session_counts() {
        let now = "2026-12-25T06:17:17.599Z";
        let effort = "Set effort level to xhigh (saved as your default for new sessions): Deeper reasoning than high";
        assert_eq!(saved_default(&answer(effort, now), SINCE), Some(Command::Effort(Some("xhigh".into()))));
        assert_eq!(
            saved_default(&answer("Set model to `Fable 5.2` and saved as your default for new sessions with `high` effort", now), SINCE),
            Some(Command::Model(Some("high".into())))
        );
        // The other row type Claude Code uses for a local command.
        let system = json!({ "type": "system", "subtype": "local_command", "timestamp": now,
            "content": "<local-command-stdout>Set model to `Sonnet 5.6` and saved as your default for new sessions</local-command-stdout>" });
        assert_eq!(saved_default(&system.to_string(), SINCE), Some(Command::Model(None)));

        assert_eq!(saved_default(&answer("Effort level set to auto", now), SINCE), Some(Command::Effort(None)));
        let organization = "Set effort level to low (saved, though your organization starts new sessions on high effort)";
        assert_eq!(saved_default(&answer(organization, now), SINCE), Some(Command::Effort(Some("low".into()))));
        assert_eq!(saved_default(&answer("Set effort level to max (this session only): Maximum capability", now), SINCE), None);
        assert_eq!(saved_default(&answer(effort, "2026-12-25T05:59:59.999Z"), SINCE), None, "a resumed session's past");
        assert_eq!(saved_default(&answer("Set model to `Opus 5.6` for this session only", now), SINCE), None);
        let quoted = json!({ "timestamp": now, "message": { "content": format!("why does it say <local-command-stdout>{effort}?") } });
        assert_eq!(saved_default(&quoted.to_string(), SINCE), None, "a prompt that quotes one");
    }

    #[test]
    fn a_pick_of_the_session_moves_to_the_picks_and_the_users_file_is_put_back() {
        let before = json!({ "model": "sonnet", "modelSettings": { "claude-sonnet-5-6": { "effortLevel": "low" } }, "theme": "dark" });
        let mut s = Session::new("own", before.clone());
        s.write(json!({ "model": "fable", "modelSettings": {
            "claude-sonnet-5-6": { "effortLevel": "low" }, "claude-fable-5-2": { "effortLevel": "high" } }, "theme": "light" }));
        s.say(&answer("Set model to `Fable 5.2` and saved as your default for new sessions with `high` effort", "2026-12-25T06:01:00.000Z"));
        s.run(2);
        let mut after = before;
        after["theme"] = json!("light");
        assert_eq!(s.settings(), after, "the model and effort are back, a change to anything else stays");
        let all = efforts(&[("claude-sonnet-5-6", "low"), ("claude-fable-5-2", "high")]);
        assert_eq!(s.picks(), Some(Picks { model: Some("fable".into()), efforts: all }));

        // A user with no default of their own gets the absence back.
        let mut s = Session::new("absent", json!({}));
        s.say(&answer("Set effort level to low (saved as your default for new sessions): Quick", "2026-12-25T06:01:00.000Z"));
        s.write(json!({ "modelSettings": { "claude-opus-5-6": { "effortLevel": "low" } } }));
        s.run(2);
        assert_eq!(s.settings(), json!({}));
        assert_eq!(s.picks().unwrap().efforts, efforts(&[("claude-opus-5-6", "low")]));
    }

    #[test]
    fn a_pick_the_users_file_already_held_still_reaches_the_picks() {
        let settings = json!({ "model": "sonnet", "modelSettings": { "claude-sonnet-5-6": { "effortLevel": "low" }, "claude-opus-5-6": { "effortLevel": "high" } } });
        let mut s = Session::new("same", settings.clone());
        Picks { model: Some("opus".into()), efforts: efforts(&[("claude-sonnet-5-6", "high"), ("claude-opus-5-6", "high")]) }.save(&s.dir.join("picks.json")).unwrap();
        s.say(&answer("Set model to `Sonnet 5.6` and saved as your default for new sessions", "2026-12-25T06:01:00.000Z"));
        s.say(&answer("Set effort level to low (saved as your default for new sessions): Quick", "2026-12-25T06:01:01.000Z"));
        s.run(3);
        assert_eq!(s.settings(), settings);
        assert_eq!(s.picks(), Some(Picks { model: Some("sonnet".into()), efforts: efforts(&[("claude-sonnet-5-6", "low"), ("claude-opus-5-6", "high")]) }));
    }

    #[test]
    fn clearing_the_effort_clears_the_pick_and_not_the_users_own() {
        let settings = json!({ "model": "opus", "modelSettings": { "claude-opus-5-6": { "effortLevel": "high" } } });
        let mut s = Session::new("auto", settings.clone());
        s.write(json!({ "model": "opus", "modelSettings": { "claude-opus-5-6": {} } }));
        s.say(&answer("Effort level set to auto", "2026-12-25T06:01:00.000Z"));
        s.run(2);
        assert_eq!(s.settings(), settings);
        assert_eq!(s.picks().unwrap().efforts, efforts(&[]));
        // A pick the user's file never held: nothing changes there.
        Picks { model: Some("fable".into()), efforts: efforts(&[("claude-fable-5-2", "low"), ("claude-sonnet-5-6", "low")]) }.save(&s.dir.join("picks.json")).unwrap();
        s.say(&answer("Effort level set to auto", "2026-12-25T06:02:00.000Z"));
        s.run(3);
        assert_eq!(s.picks().unwrap().efforts, efforts(&[("claude-sonnet-5-6", "low")]), "the picked model's");
    }

    #[test]
    fn a_branched_transcript_does_not_repeat_the_commands_of_its_past() {
        let mut s = Session::new("branch", json!({ "model": "sonnet" }));
        let command = answer("Set model to `Fable 5.2` and saved as your default for new sessions", "2026-12-25T06:01:00.000Z");
        s.write(json!({ "model": "fable" }));
        s.say(&command);
        s.run(2);
        let branch = s.dir.join("branch.jsonl");
        fs::write(&branch, format!("{command}\n")).unwrap();
        let mut sessions = fs::OpenOptions::new().append(true).open(s.dir.join("sessions")).unwrap();
        writeln!(sessions, "2026-12-25T06:05:00.000Z {}", branch.display()).unwrap();
        s.run(4);
        assert_eq!(s.picks().unwrap().model.as_deref(), Some("fable"), "not the user's own sonnet");
    }

    #[test]
    fn a_write_that_failed_is_tried_again() {
        let mut s = Session::new("retry", json!({ "model": "sonnet" }));
        s.write(json!({ "model": "opus" }));
        s.say(&answer("Set model to `Opus 5.6` and saved as your default for new sessions", "2026-12-25T06:01:00.000Z"));
        // The picks file cannot be written while a directory is in its place.
        fs::create_dir_all(s.dir.join("picks.json")).unwrap();
        let failed = (1..=10u32).filter(|n| s.watcher.tick(s.now + TICK * *n, false).is_err()).count();
        assert!(failed > 0);
        assert_eq!(s.settings(), json!({ "model": "opus" }), "the pick is not lost before it is kept");
        fs::remove_dir(s.dir.join("picks.json")).unwrap();
        s.now += TICK * 10;
        s.run(1);
        assert_eq!((s.settings(), s.picks().unwrap().model.as_deref()), (json!({ "model": "sonnet" }), Some("opus")));
    }

    #[test]
    fn a_default_a_plain_claude_saved_is_left_alone() {
        let mut s = Session::new("foreign", json!({ "model": "sonnet" }));
        s.write(json!({ "model": "opus" }));
        s.run(5);
        assert_eq!((s.settings(), s.picks()), (json!({ "model": "opus" }), None));
        // It is what a later pick of this session goes back to.
        s.write(json!({ "model": "fable" }));
        s.say(&answer("Set model to `Fable 5.2` and saved as your default for new sessions", "2026-12-25T06:02:00.000Z"));
        s.run(2);
        assert_eq!(s.settings(), json!({ "model": "opus" }));
        assert_eq!(s.picks().unwrap().model.as_deref(), Some("fable"));
    }

    #[test]
    fn a_pick_right_before_the_exit_is_handled_by_the_last_look() {
        let mut s = Session::new("exit", json!({ "model": "sonnet" }));
        s.write(json!({ "model": "opus" }));
        s.say(&answer("Set model to `Opus 5.6` and saved as your default for new sessions", "2026-12-25T06:01:00.000Z"));
        s.watcher.tick(s.now + TICK, true).unwrap();
        assert_eq!(s.settings(), json!({ "model": "sonnet" }));
        assert_eq!(s.picks().unwrap().model.as_deref(), Some("opus"));
    }

    #[cfg(unix)]
    #[test]
    fn the_users_file_keeps_its_link_and_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let mut s = Session::new("link", json!({ "model": "sonnet" }));
        let (link, real) = (s.dir.join("settings.json"), s.dir.join("dotfiles.json"));
        fs::rename(&link, &real).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        s.write(json!({ "model": "opus" }));
        s.say(&answer("Set model to `Opus 5.6` and saved as your default for new sessions", "2026-12-25T06:01:00.000Z"));
        s.run(2);
        assert_eq!(s.settings(), json!({ "model": "sonnet" }));
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o644);
    }
}
