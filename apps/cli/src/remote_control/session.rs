//! What the terminal and the web page do to one running Claude Code: who is typing, and the
//! prompts and dialog answers that wait for it.

use std::collections::VecDeque;
use std::io::Write;
use std::time::{Duration, Instant};

use super::relay::{OpenDialog, RemoteCommand, Status};
use super::screen::{dialog_open, footer_mode, parse_dialog, prompt_accepts_input, prompt_text, screen_busy, Dialog};

const MAX_QUEUED_PROMPTS: usize = 20;
/// How long an arrow key may take to move the marker before it is sent again.
const ANSWER_STEP: Duration = Duration::from_millis(500);
/// An answer that has not reached its option by then is dropped, never confirmed.
pub(super) const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// A dialog still on screen this long after its Enter is offered again.
const ANSWER_SETTLE: Duration = Duration::from_millis(1500);

/// Follows the dialog on screen and walks the marker to the option the web page chose.
#[derive(Default)]
pub(super) struct DialogTracker {
    sequence: u64,
    pub(super) open: Option<OpenDialog>,
    pub(super) answer: Option<Answer>,
    /// The dialog Enter was sent to, until it leaves the screen.
    confirmed: Option<(Dialog, Instant)>,
}

pub(super) struct Answer {
    option: usize,
    deadline: Instant,
    /// Where the marker was when the last arrow was sent, and when.
    moved: Option<(usize, Instant)>,
}

impl DialogTracker {
    pub(super) fn update(&mut self, dialog: Option<Dialog>, now: Instant) {
        let same = |a: &Dialog, b: &Dialog| (&a.title, &a.body, &a.question, &a.options) == (&b.title, &b.body, &b.question, &b.options);
        if let Some((confirmed, at)) = &self.confirmed {
            if dialog.as_ref().is_some_and(|d| same(d, confirmed)) && now.duration_since(*at) < ANSWER_SETTLE {
                self.open = None;
                return;
            }
            self.confirmed = None;
        }
        self.open = dialog.map(|dialog| {
            let id = match &self.open {
                Some(open) if same(&open.dialog, &dialog) => open.id.clone(),
                _ => {
                    self.sequence += 1;
                    self.answer = None;
                    self.sequence.to_string()
                }
            };
            OpenDialog { id, dialog }
        });
        if self.open.is_none() {
            self.answer = None;
        }
    }

    pub(super) fn choose(&mut self, id: &str, option: usize, now: Instant) {
        if self.open.as_ref().is_some_and(|open| open.id == id && option < open.dialog.options.len()) {
            self.answer = Some(Answer { option, deadline: now + ANSWER_TIMEOUT, moved: None });
        }
    }

    /// The next key of a pending answer, if one is due. Enter only follows a screen that shows
    /// the marker on the chosen option.
    pub(super) fn next_key(&mut self, now: Instant) -> Option<&'static str> {
        let dialog = &self.open.as_ref()?.dialog;
        let answer = self.answer.as_mut()?;
        if now >= answer.deadline {
            self.answer = None;
            return None;
        }
        if dialog.selected == answer.option {
            self.answer = None;
            if dialog.input {
                return None;
            }
            self.confirmed = Some((dialog.clone(), now));
            self.open = None;
            return Some("enter");
        }
        if answer.moved.is_some_and(|(from, at)| from == dialog.selected && now.duration_since(at) < ANSWER_STEP) {
            return None;
        }
        answer.moved = Some((dialog.selected, now));
        Some(if answer.option > dialog.selected { "down" } else { "up" })
    }
}

pub(super) fn screen_status(
    screen: &vt100::Screen,
    local_dirty: bool,
    injection_pending: bool,
    queued: usize,
) -> &'static str {
    if dialog_open(screen) {
        "attention"
    } else if injection_pending || screen_busy(screen) {
        "working"
    } else if queued > 0 {
        if local_dirty {
            "local"
        } else {
            "waiting"
        }
    } else if !local_dirty && prompt_accepts_input(screen) {
        "ready"
    } else {
        "starting"
    }
}

pub(super) fn can_inject(screen: &vt100::Screen, local_dirty: bool, injection_pending: bool) -> bool {
    !local_dirty
        && !injection_pending
        && !dialog_open(screen)
        && !screen_busy(screen)
        && prompt_accepts_input(screen)
}

pub(super) fn key_bytes(key: &str) -> Option<&'static [u8]> {
    Some(match key {
        "shift-tab" => b"\x1b[Z",
        "up" => b"\x1b[A",
        "down" => b"\x1b[B",
        "enter" => b"\r",
        "escape" => b"\x1b",
        "y" => b"y",
        "n" => b"n",
        "space" => b" ",
        "ctrl-c" => b"\x03",
        _ => return None,
    })
}

/// A web prompt written to the prompt box and not yet seen to leave it.
struct Injection {
    at: Instant,
    /// How the prompt starts: while the box still shows it, it was not submitted.
    snippet: String,
}

/// How long the screen gets to show an injected prompt before the box is read for it.
const INJECTION_SETTLE: Duration = Duration::from_millis(250);

/// One running Claude Code, from the outside.
pub(super) struct Session {
    parser: vt100::Parser,
    /// Claude Code's input.
    writer: Box<dyn Write + Send>,
    /// Web prompts waiting for the prompt box to be free.
    queued: VecDeque<String>,
    /// Someone at the terminal has typed into the prompt box and not sent it.
    local_dirty: bool,
    injection: Option<Injection>,
    dialogs: DialogTracker,
    permission_mode: Option<String>,
    last_terminal: String,
    last_terminal_at: Instant,
}

impl Session {
    pub(super) fn new(rows: u16, cols: u16, writer: Box<dyn Write + Send>) -> Self {
        Self {
            parser: vt100::Parser::new(rows, cols, 0),
            writer,
            queued: VecDeque::new(),
            local_dirty: false,
            injection: None,
            dialogs: DialogTracker::default(),
            permission_mode: None,
            last_terminal: String::new(),
            last_terminal_at: Instant::now() - Duration::from_secs(1),
        }
    }

    fn write(&mut self, bytes: &[u8]) -> bool {
        self.writer.write_all(bytes).and_then(|_| self.writer.flush()).is_ok()
    }

    /// Claude Code wrote to its terminal.
    pub(super) fn output(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
        self.settle_injection();
    }

    /// An injected prompt is through once the prompt box no longer shows it.
    fn settle_injection(&mut self) {
        let Some(injection) = self.injection.as_ref().filter(|i| i.at.elapsed() >= INJECTION_SETTLE) else { return };
        let Some(text) = prompt_text(self.parser.screen()) else { return };
        if injection.snippet.is_empty() || !text.contains(&injection.snippet) {
            self.injection = None;
        }
    }

    /// Bytes from the local terminal.
    pub(super) fn typed(&mut self, bytes: &[u8]) {
        // Someone at the terminal is answering: do not move the marker under them.
        // Bare terminal replies also land here, and only cost a second press.
        self.dialogs.answer = None;
        self.write(bytes);
        if bytes.iter().any(|b| matches!(*b, b'\r' | b'\n' | 0x03 | 0x04)) || bytes == b"\x1b" {
            self.local_dirty = false;
        } else if bytes.first() != Some(&0x1b) && !dialog_open(self.parser.screen()) {
            // Terminal replies to Claude Code's own cursor/colour queries start with ESC; they
            // are not the user typing, and counting them would keep every web prompt queued
            // forever. A key that answers a dialog leaves nothing in the prompt box either.
            self.local_dirty = true;
        }
    }

    /// A command from the web page.
    pub(super) fn command(&mut self, command: RemoteCommand) {
        match command {
            RemoteCommand::Prompt(text) => {
                if self.queued.len() < MAX_QUEUED_PROMPTS {
                    self.queued.push_back(text);
                }
            }
            RemoteCommand::Answer { dialog, option } => self.dialogs.choose(&dialog, option, Instant::now()),
            // In a dialog Shift+Tab can approve the request or leave auto mode.
            RemoteCommand::Key(key) if key == "shift-tab" && dialog_open(self.parser.screen()) => {}
            RemoteCommand::Key(key) => {
                self.dialogs.answer = None;
                let answering = dialog_open(self.parser.screen());
                let Some(bytes) = key_bytes(&key) else { return };
                self.write(bytes);
                match key.as_str() {
                    "y" | "n" | "space" if !answering => self.local_dirty = true,
                    "enter" | "escape" | "ctrl-c" => {
                        self.local_dirty = false;
                        self.injection = None;
                    }
                    _ => {}
                }
            }
        }
    }

    /// Follow the local terminal's size; `true` when it changed.
    pub(super) fn resize(&mut self, rows: u16, cols: u16) -> bool {
        let changed = self.parser.screen().size() != (rows, cols);
        if changed {
            self.parser.set_size(rows, cols);
        }
        changed
    }

    /// The screen's text when it changed since the last call, at most ten times a second.
    pub(super) fn changed_terminal(&mut self) -> Option<String> {
        let current = self.parser.screen().contents();
        if current == self.last_terminal || self.last_terminal_at.elapsed() < Duration::from_millis(100) {
            return None;
        }
        self.last_terminal = current.clone();
        self.last_terminal_at = Instant::now();
        Some(current)
    }

    /// Take the next step of whatever waits, a dialog answer or a queued prompt, and say where
    /// the session stands.
    pub(super) fn tick(&mut self) -> Status {
        self.settle_injection();
        let now = Instant::now();
        self.dialogs.update(parse_dialog(self.parser.screen()), now);
        if let Some(bytes) = self.dialogs.next_key(now).and_then(key_bytes) {
            self.write(bytes);
        }
        // Hidden while a dialog is up: the last one shown still holds.
        if let Some(mode) = footer_mode(self.parser.screen()) {
            self.permission_mode = Some(mode);
        }
        if can_inject(self.parser.screen(), self.local_dirty, self.injection.is_some()) {
            if let Some(text) = self.queued.pop_front() {
                let clean = text.replace('\u{1b}', "");
                if self.write(format!("\x1b[200~{clean}\x1b[201~\r").as_bytes()) {
                    self.injection = Some(Injection { at: Instant::now(), snippet: clean.chars().take(16).collect() });
                }
            }
        }
        Status {
            status: screen_status(self.parser.screen(), self.local_dirty, self.injection.is_some(), self.queued.len()).to_string(),
            queued: self.queued.len() as u32,
            permission_mode: self.permission_mode.clone(),
            dialog: self.dialogs.open.clone(),
        }
    }
}
