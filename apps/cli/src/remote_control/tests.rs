use super::screen::*;
use super::session::*;
use super::transcript::*;
use super::*;
use crate::api;

#[test]
fn generated_ids_are_uuid_shaped_and_distinct() {
    let a = remote_session_id("same");
    let b = claude_session_id("same");
    assert_eq!(a.len(), 36);
    assert_eq!(a.as_bytes()[14], b'4');
    assert_eq!(&a[8..9], "-");
    assert_ne!(a, b);
    assert!(a.chars().all(|c| c.is_ascii_hexdigit() || c == '-'));
}

#[test]
fn prompt_and_modal_detection_follow_the_pty_screen() {
    let mut parser = vt100::Parser::new(24, 80, 0);
    parser.process(b"\x1b[2J\x1b[H\x1b[1;1H\xe2\x9d\xaf ");
    assert_eq!(prompt_text(parser.screen()).as_deref(), Some(""));
    assert!(can_inject(parser.screen(), false, false));

    parser.process(b"Try \"fix a bug\"");
    assert!(is_placeholder(&prompt_text(parser.screen()).unwrap()));
    assert!(!can_inject(parser.screen(), true, false));

    parser.process(b"\x1b[2J\x1b[HDo you want to proceed?\r\n\xe2\x9d\xaf 1. Yes\r\n  2. No");
    assert!(modal_open(parser.screen()));
    assert!(!can_inject(parser.screen(), false, false));

    let mut busy = vt100::Parser::new(24, 80, 0);
    busy.process(b"\x1b[2J\x1b[22;1Hesc to interrupt\r\n\x1b[24;1H\xe2\x9d\xaf ");
    assert!(screen_busy(busy.screen()));
    assert!(!can_inject(busy.screen(), false, false));
}

#[test]
fn a_predicted_prompt_suggestion_is_not_typed_input() {
    let mut parser = screen(80, &[RULE, "❯ remote control 完成度如何", RULE, "  ⏵⏵ auto mode on (shift+tab to cycle)"]);
    // Claude Code draws the suggestion with the cursor on its first character.
    parser.process(b"\x1b[2;3H");
    assert_eq!(prompt_text(parser.screen()).as_deref(), Some("remote control 完成度如何"));
    assert!(can_inject(parser.screen(), false, false));
    assert_eq!(screen_status(parser.screen(), false, false, 0), "ready");
    // Typed text has the cursor at its end.
    parser.process(b"\x1b[2;28H");
    assert!(!prompt_accepts_input(parser.screen()));
    assert!(!can_inject(parser.screen(), false, false));
}

fn screen(cols: u16, rows: &[&str]) -> vt100::Parser {
    let mut parser = vt100::Parser::new(40, cols, 0);
    parser.process(rows.join("\r\n").as_bytes());
    parser
}

fn labels(dialog: &Dialog) -> Vec<&str> {
    dialog.options.iter().map(|option| option.label.as_str()).collect()
}

// Screens below follow Claude Code 2.1.358 against a stub upstream.
const RULE: &str = "────────────────────────────────────────────────────────────";

fn bash_dialog(selected: usize) -> vt100::Parser {
    let marker = |n: usize| if n == selected { "❯" } else { " " };
    let options = [
        format!(" {} 1. Yes", marker(0)),
        format!(" {} 2. Yes, and allow /private/etc access and touch /tmp/a.txt", marker(1)),
        "      commands".to_string(),
        format!(" {} 3. Yes, and switch to auto mode · auto mode handles", marker(2)),
        format!(" {} 4. No", marker(3)),
    ];
    let mut rows = vec!["❯ 1. an earlier message", "  2. that looks like a list", "", RULE, " Bash command", " Gather stats", "", "╌╌╌╌╌╌", " │ touch /tmp/a.txt &&", " │  wc -l", "╌╌╌╌╌╌", "", " Do you want to proceed?"];
    rows.extend(options.iter().map(String::as_str));
    rows.extend(["", " tab to amend · esc to cancel"]);
    screen(62, &rows)
}

#[test]
fn a_permission_dialog_is_read_as_the_screen_words_it() {
    let dialog = parse_dialog(bash_dialog(1).screen()).unwrap();
    assert_eq!(dialog.title.as_deref(), Some("Bash command"));
    assert_eq!(dialog.body, ["Gather stats", "", "touch /tmp/a.txt &&", " wc -l"]);
    assert_eq!(dialog.question.as_deref(), Some("Do you want to proceed?"));
    assert_eq!(
        labels(&dialog),
        [
            "Yes",
            "Yes, and allow /private/etc access and touch /tmp/a.txt commands",
            "Yes, and switch to auto mode · auto mode handles",
            "No"
        ]
    );
    assert_eq!((dialog.selected, dialog.cancel, dialog.clipped, dialog.input), (1, true, false, false));
}

#[test]
fn questions_keep_their_descriptions_and_text_options_are_marked() {
    let rows = [
        RULE,
        "  Ask · Color",
        "",
        "  Which color do you prefer?",
        "    1. Red",
        "       A warm one that has a fairly long description so",
        "       that it wraps",
        "    2. Blue",
        "  ❯ 3. Type something else",
        "",
        "  ↑/↓ to navigate · enter to submit · esc to cancel",
    ];
    let mut parser = screen(60, &rows);
    parser.process(b"\x1b[9;8H");
    let dialog = parse_dialog(parser.screen()).unwrap();
    assert_eq!(labels(&dialog), ["Red", "Blue", "Type something else"]);
    assert_eq!(dialog.options[0].detail.as_deref(), Some("A warm one that has a fairly long description so that it wraps"));
    assert!(dialog.input);
    parser.process(b"\x1b[9;3H");
    assert!(!parse_dialog(parser.screen()).unwrap().input);
}

#[test]
fn an_unnumbered_dialog_is_read_too() {
    let rows = [RULE, " Trust this folder?", "", " /tmp/repo", "", " Files here can run code.", "", " ❯ No, exit", "   Yes, I trust this folder", "", " enter to confirm · esc to cancel"];
    let dialog = parse_dialog(screen(60, &rows).screen()).unwrap();
    assert_eq!(dialog.title.as_deref(), Some("Trust this folder?"));
    assert_eq!(dialog.body, ["/tmp/repo", "", "Files here can run code."]);
    assert_eq!(dialog.question, None);
    assert_eq!(labels(&dialog), ["No, exit", "Yes, I trust this folder"]);
    assert_eq!(dialog.selected, 0);
}

#[test]
fn what_is_not_one_plain_list_stays_with_the_terminal() {
    // Checkboxes.
    assert!(parse_dialog(screen(60, &[RULE, " Which?", " ❯ 1. [ ] Red", "   2. [ ] Blue", "      Submit", "", " space to toggle · esc to cancel"]).screen()).is_none());
    // A list scrolled past its first or last option.
    assert!(parse_dialog(screen(60, &[RULE, " Pick?", " ↑ 3. C", " ❯ 4. D", "   5. E", "", " esc to cancel"]).screen()).is_none());
    assert!(parse_dialog(screen(60, &[RULE, " Pick?", " ❯ 1. A", "   2. B", " ↓ 3. C", "", " esc to cancel"]).screen()).is_none());
    // Text typed in the prompt box, and an earlier message above it.
    let typed = screen(60, &["Do you want this?", RULE, "❯ 1. one", "  2. two", RULE, "  ⏸ manual mode on · ? for shortcuts"]);
    assert!(parse_dialog(typed.screen()).is_none());
    let mut idle = screen(60, &["❯ 1. one", "  2. two", "", "Do you want to go on, or not? 1. yes 2. no", RULE, "❯", RULE, "  ⏵⏵ auto mode on (shift+tab to cycle)"]);
    idle.process(b"\x1b[6;3H");
    assert!(parse_dialog(idle.screen()).is_none());
    assert!(!modal_open(idle.screen()), "a question in the conversation is not a dialog");
    assert!(can_inject(idle.screen(), false, false));
}

#[test]
fn the_footer_names_the_permission_mode() {
    let mode = |line: &str| footer_mode(screen(80, &[RULE, "❯", RULE, line]).screen());
    assert_eq!(mode("  ⏵⏵ auto mode on (shift+tab to cycle)").as_deref(), Some("auto"));
    assert_eq!(mode("  ⏵⏵ accept edits on (shift+tab to cycle)").as_deref(), Some("acceptEdits"));
    assert_eq!(mode("  ⏸ plan mode on (shift+tab to cycle)").as_deref(), Some("plan"));
    assert_eq!(mode("  ⏸ manual mode on · ? for shortcuts").as_deref(), Some("default"));
    assert_eq!(mode("  ⏵⏵ night shift on").as_deref(), Some("night shift"));
    assert_eq!(mode("  ? for shortcuts"), None);
}

#[test]
fn an_answer_walks_to_its_option_and_confirms_once() {
    let at = |n: usize| parse_dialog(bash_dialog(n).screen());
    let start = Instant::now();
    let ms = |n: u64| start + Duration::from_millis(n);
    let mut dialogs = DialogTracker::default();
    dialogs.update(at(0), ms(0));
    let id = dialogs.open.clone().unwrap().id;
    dialogs.choose("another", 2, ms(0));
    dialogs.choose(&id, 9, ms(0));
    assert_eq!(dialogs.next_key(ms(0)), None, "a stale id or a missing option does nothing");

    dialogs.choose(&id, 2, ms(0));
    assert_eq!(dialogs.next_key(ms(0)), Some("down"));
    dialogs.update(at(0), ms(100));
    assert_eq!(dialogs.next_key(ms(100)), None, "waits for the marker to move");
    dialogs.update(at(1), ms(200));
    assert_eq!(dialogs.open.as_ref().unwrap().id, id, "moving the marker keeps the dialog");
    assert_eq!(dialogs.next_key(ms(200)), Some("down"));
    dialogs.update(at(2), ms(300));
    assert_eq!(dialogs.next_key(ms(300)), Some("enter"));
    dialogs.update(at(2), ms(400));
    assert!(dialogs.open.is_none(), "not offered again while Enter lands");
    assert_eq!(dialogs.next_key(ms(400)), None);
    dialogs.update(at(2), ms(2000));
    assert_ne!(dialogs.open.as_ref().unwrap().id, id, "the same request asked again is a new dialog");
}

#[test]
fn an_answer_dies_with_its_dialog() {
    let mut dialogs = DialogTracker::default();
    let now = Instant::now();
    dialogs.update(parse_dialog(bash_dialog(0).screen()), now);
    let id = dialogs.open.clone().unwrap().id;
    dialogs.choose(&id, 3, now);
    dialogs.update(None, now);
    dialogs.update(parse_dialog(bash_dialog(3).screen()), now);
    assert_eq!(dialogs.next_key(now), None);

    let id = dialogs.open.clone().unwrap().id;
    dialogs.choose(&id, 0, now);
    assert_eq!(dialogs.next_key(now + ANSWER_TIMEOUT), None);
    assert!(dialogs.answer.is_none());
}

#[test]
fn only_conversation_entries_are_relayed() {
    assert!(is_relayed(r#"{"type":"permission-mode","permissionMode":"plan"}"#));
    assert!(is_relayed(r#"{"sessionId":"x","message":{"type":"message"},"type":"assistant"}"#));
    assert!(!is_relayed(r#"{"type":"api-request-blob","data":"x"}"#));
    assert!(!is_relayed("not json"));
    assert!(!is_relayed(""));
}

#[test]
fn a_model_states_a_limit_only_when_the_catalog_knows_every_target() {
    let windows = HashMap::from([("big".to_string(), 1_000_000), ("small".to_string(), 200_000)]);
    let target = |model: &str| api::GroupTarget { model: model.into(), account_id: None };
    let model = |name: &str, targets: &[&str]| api::GroupModel { name: name.into(), targets: targets.iter().map(|t| target(t)).collect() };
    let group = Group {
        id: String::new(),
        slug: "claude-code".into(),
        models: vec![model("mine", &["claude-code/big", "claude-code/small"]), model("big", &["claude-code/big", "other/big-2"]), model("empty", &[])],
        launch: None,
    };
    let limits: Vec<_> = models_with_windows(&group, &windows).into_iter().map(|m| (m.name, m.context_window)).collect();
    assert_eq!(limits, [("mine".into(), Some(200_000)), ("big".into(), None), ("empty".into(), None)]);
}

#[test]
fn catalog_windows_are_read_from_either_cache_shape() {
    let dir = std::env::temp_dir().join(format!("kano-catalog-{}", new_session_id("test")));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a-cc.json"), r#"{"catalog":{"config":{"id":"x","models":[{"id":"one","runtime":{"max_input_tokens":1000}}]}}}"#).unwrap();
    std::fs::write(dir.join("published.json"), r#"{"document":{"surfaces":{"cc":{"model_selector_config":[{"models":[{"id":"two","runtime":{"max_input_tokens":2000}},{"id":"three"}]}]}}}}"#).unwrap();
    std::fs::write(dir.join("broken.json"), "{").unwrap();
    let windows = catalog_windows(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(windows, HashMap::from([("one".to_string(), 1000), ("two".to_string(), 2000)]));
}

#[test]
fn allowed_keys_map_to_terminal_bytes() {
    assert_eq!(key_bytes("enter"), Some(b"\r".as_slice()));
    assert_eq!(key_bytes("ctrl-c"), Some(b"\x03".as_slice()));
    assert_eq!(key_bytes("up"), Some(b"\x1b[A".as_slice()));
    assert_eq!(key_bytes("shift-tab"), Some(b"\x1b[Z".as_slice()));
    assert!(key_bytes("ctrl-d").is_none());
}

/// Claude Code's input, readable by the test.
#[derive(Clone, Default)]
struct Input(Arc<std::sync::Mutex<Vec<u8>>>);

impl Write for Input {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Input {
    fn take(&self) -> String {
        String::from_utf8(std::mem::take(&mut self.0.lock().unwrap())).unwrap()
    }
}

/// A session at an empty prompt box.
fn session() -> (Session, Input) {
    let input = Input::default();
    let mut session = Session::new(24, 80, Box::new(input.clone()));
    session.output(b"\x1b[2J\x1b[H\xe2\x9d\xaf ");
    (session, input)
}

#[test]
fn a_web_prompt_waits_for_the_one_being_typed() {
    let (mut session, input) = session();
    session.typed(b"half a thou");
    session.command(RemoteCommand::Prompt("from \u{1b}[31mthe web".into()));
    session.tick();
    assert_eq!(input.take(), "half a thou", "nothing cuts into what is being typed");

    session.typed(b"\r");
    session.tick();
    assert_eq!(input.take(), "\r\x1b[200~from [31mthe web\x1b[201~\r");
}

#[test]
fn a_second_prompt_waits_until_the_first_left_the_box() {
    let (mut session, input) = session();
    session.command(RemoteCommand::Prompt("one".into()));
    session.command(RemoteCommand::Prompt("two".into()));
    session.tick();
    assert_eq!(input.take(), "\x1b[200~one\x1b[201~\r");

    session.output(b"\x1b[2J\x1b[H\xe2\x9d\xaf one");
    std::thread::sleep(Duration::from_millis(300));
    session.tick();
    assert_eq!(input.take(), "", "the box still shows the first");

    session.output(b"\x1b[2J\x1b[H\xe2\x9d\xaf ");
    session.tick();
    assert_eq!(input.take(), "\x1b[200~two\x1b[201~\r");
}

#[test]
fn a_terminal_reply_is_not_typing_and_an_unknown_key_is_dropped() {
    let (mut session, input) = session();
    session.typed(b"\x1b[1;1R");
    session.command(RemoteCommand::Key("ctrl-d".into()));
    session.command(RemoteCommand::Prompt("go".into()));
    session.tick();
    assert_eq!(input.take(), "\x1b[1;1R\x1b[200~go\x1b[201~\r");
}

#[test]
fn shift_tab_never_reaches_a_dialog() {
    let (mut session, input) = session();
    session.command(RemoteCommand::Key("shift-tab".into()));
    assert_eq!(input.take(), "\x1b[Z");
    session.output(b"\x1b[2J\x1b[HDo you want to proceed?\r\n\xe2\x9d\xaf 1. Yes\r\n  2. No");
    session.command(RemoteCommand::Key("shift-tab".into()));
    assert_eq!(input.take(), "");
}

#[test]
fn only_a_changed_size_resizes() {
    let (mut session, _) = session();
    assert!(!session.resize(24, 80));
    assert!(session.resize(40, 120));
    assert!(!session.resize(40, 120));
}
