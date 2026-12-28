//! Reading Claude Code's screen: the prompt box, dialogs and the footer.

use serde::Serialize;

const MAX_DIALOG_OPTIONS: usize = 20;

fn screen_rows(screen: &vt100::Screen) -> Vec<String> {
    let width = screen.size().1;
    screen
        .rows(0, width)
        .map(|row| row.trim_end().to_string())
        .collect()
}

/// Text after the input prompt glyph on the cursor's row, and whether the cursor sits on its
/// first character. Claude Code's predicted-prompt suggestion is drawn in the box like that,
/// with the cursor at its start; typed text has the cursor at its end.
fn prompt_draft(screen: &vt100::Screen) -> Option<(String, bool)> {
    let rows = screen_rows(screen);
    let (row, col) = screen.cursor_position();
    let line = rows.get(row as usize)?;
    let glyph = line.find('❯').or_else(|| line.find('›'))?;
    let glyph_char = line[glyph..].chars().next()?;
    let after = &line[glyph + glyph_char.len_utf8()..];
    let lead = after.len() - after.trim_start().len();
    let text = after.trim();
    let width = |sample: &str| sample.chars().map(|c| if c as u32 >= 0x1100 { 2 } else { 1 }).sum::<usize>();
    let start_col = width(&line[..glyph]) + 1 + width(&after[..lead]);
    Some((text.to_string(), !text.is_empty() && col as usize == start_col))
}

/// Text after the input prompt glyph on the cursor's row, if the cursor is on one.
pub(super) fn prompt_text(screen: &vt100::Screen) -> Option<String> {
    prompt_draft(screen).map(|(text, _)| text)
}

pub(super) fn is_placeholder(text: &str) -> bool {
    text.is_empty()
        || text.starts_with("Try ")
        || text.starts_with("Type ")
        || text.contains("? for shortcuts")
}

/// The prompt box shows a placeholder, including Claude Code's predicted-prompt suggestion
/// (drawn as text with the cursor at its first character, not typed input).
pub(super) fn prompt_accepts_input(screen: &vt100::Screen) -> bool {
    prompt_draft(screen).is_some_and(|(text, suggestion)| is_placeholder(&text) || suggestion)
}

/// A full-width line: the edge of the prompt box or of a dialog.
fn is_rule(row: &str, cols: usize) -> bool {
    let row = row.trim();
    row.chars().count() + 2 >= cols && row.chars().all(|c| matches!(c, '─' | '▔'))
}

/// The cursor sits in the prompt box, so no dialog is up whatever the conversation above says.
fn at_prompt_box(screen: &vt100::Screen) -> bool {
    let rows = screen_rows(screen);
    let row = screen.cursor_position().0 as usize;
    let cols = screen.size().1 as usize;
    rows.get(row).is_some_and(|line| line.starts_with(['❯', '›']))
        && row > 0
        && is_rule(&rows[row - 1], cols)
}

pub(super) fn modal_open(screen: &vt100::Screen) -> bool {
    if at_prompt_box(screen) {
        return false;
    }
    let rows = screen_rows(screen);
    let lines: Vec<String> = rows
        .iter()
        .rev()
        .take(24)
        .map(|line| line.to_lowercase())
        .collect();
    let has = |needle: &str| lines.iter().any(|line| line.contains(needle));
    let numbered = (has("1. yes") || has("1. no"))
        && (has("2. no") || has("2. yes") || has("3. no") || has("esc to cancel"));
    numbered
        || has("needs your permission")
        || has("trust this folder")
        || has("esc to cancel")
        || (has("do you want to") && (has("yes") || has("allow") || has("no")))
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct DialogOption {
    pub(super) label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) detail: Option<String>,
}

/// A choice Claude Code is asking for, exactly as its screen words it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Dialog {
    pub(super) title: Option<String>,
    /// Lines between the title and the question: the command, the diff, the plan.
    pub(super) body: Vec<String>,
    pub(super) question: Option<String>,
    pub(super) options: Vec<DialogOption>,
    /// Index of the option the marker is on.
    pub(super) selected: usize,
    /// The marked option is a text field: Enter would submit it empty.
    pub(super) input: bool,
    /// Its footer offers Esc.
    pub(super) cancel: bool,
    /// Its top is off the screen, so `title` and `body` are not known.
    pub(super) clipped: bool,
}

/// Reads the dialog at the foot of the screen. Anything that is not plainly one list with one
/// choice — a form with checkboxes, a scrolled list, a slider — is `None`, and stays with the
/// terminal mirror and its keys.
pub(super) fn parse_dialog(screen: &vt100::Screen) -> Option<Dialog> {
    if at_prompt_box(screen) {
        return None;
    }
    let cols = screen.size().1 as usize;
    let rows = screen_rows(screen);
    let indent = |row: &str| row.chars().take_while(|c| *c == ' ').count();
    let width = |text: &str| text.chars().map(|c| if c as u32 >= 0x1100 { 2 } else { 1 }).sum::<usize>();
    let numbered = |text: &str| -> Option<(usize, String)> {
        let (number, label) = text.split_once(". ")?;
        Some((number.parse().ok()?, label.trim().to_string()))
    };

    let marked = rows.iter().rposition(|row| row.trim_start().starts_with(['❯', '›']))?;
    let glyph = indent(&rows[marked]);
    // The marked row with its marker blanked, so every option starts in one column.
    let mut list = rows.clone();
    list[marked] = list[marked].replacen(['❯', '›'], " ", 1);
    let column = indent(&list[marked]);
    let is_numbered = numbered(list[marked].trim()).is_some();

    let mut start = marked;
    while !(is_numbered && numbered(list[start].trim()).is_some_and(|(n, _)| n == 1) && indent(&list[start]) == column) {
        let Some(above) = start.checked_sub(1).filter(|i| !list[*i].trim().is_empty() && indent(&list[*i]) >= column) else {
            break;
        };
        start = above;
    }

    let mut options: Vec<DialogOption> = Vec::new();
    let mut selected = None;
    let mut end = start;
    let mut previous_width = 0;
    while let Some(row) = list.get(end).filter(|row| !row.trim().is_empty()) {
        let text = row.trim();
        // More options than fit: the numbers on screen are not the whole list.
        if text.starts_with(['↑', '↓']) {
            return None;
        }
        let label = match indent(row) {
            at if at == column && is_numbered => numbered(text).filter(|(n, _)| *n == options.len() + 1).map(|(_, label)| label),
            at if at == column => Some(text.to_string()),
            _ => None,
        };
        if let Some(label) = label {
            if ["[ ]", "[x]", "[✓]", "[✔]", "◯", "◉", "☐", "☒"].iter().any(|mark| label.starts_with(mark)) {
                return None;
            }
            options.push(DialogOption { label, detail: None });
        } else if let Some(option) = options.last_mut().filter(|_| indent(row) > column) {
            // A label that ran to the edge continues; a line that would have fitted is its
            // description.
            let word = text.split(' ').next().map_or(0, width);
            let wrapped = previous_width + 1 + word + 2 > cols;
            let target = if option.detail.is_none() && wrapped { &mut option.label } else { option.detail.get_or_insert_default() };
            if !target.is_empty() {
                target.push(' ');
            }
            target.push_str(text);
        } else {
            // Part of the list this does not understand: never offer the rest without it.
            return None;
        }
        if end == marked {
            selected = Some(options.len() - 1);
        }
        previous_width = width(row);
        end += 1;
    }
    let selected = selected?;
    if !(2..=MAX_DIALOG_OPTIONS).contains(&options.len()) {
        return None;
    }

    // Between the dialog's top edge and its options: title, content, and the question last.
    let top = rows[..start].iter().rposition(|row| is_rule(row, cols));
    let above = &rows[top.map_or(0, |i| i + 1)..start];
    let last = above.iter().rposition(|row| !row.trim().is_empty());
    // A closing paragraph that asks nothing ("Files here can run code…") is content.
    let last = last.filter(|last| above[*last].trim_end().ends_with(['?', ':', '？', '：']));
    let question_start = last.map(|last| above[..last].iter().rposition(|row| row.trim().is_empty()).map_or(0, |i| i + 1));
    let paragraph = |lines: &[String]| lines.iter().map(|line| line.trim()).collect::<Vec<_>>().join(" ");
    let question = question_start.zip(last).map(|(from, to)| paragraph(&above[from..=to]));
    let mut title = None;
    let mut body: Vec<String> = Vec::new();
    if top.is_some() {
        for row in &above[..question_start.unwrap_or(above.len())] {
            let text = row.trim();
            if title.is_none() {
                title = (!text.is_empty()).then(|| text.to_string());
            } else if !text.is_empty() && text.chars().all(|c| c == '╌') {
                continue;
            } else {
                body.push(row.clone());
            }
        }
        let margin = body.iter().filter(|line| !line.is_empty()).map(|line| indent(line)).min().unwrap_or(0);
        for line in &mut body {
            let text = line.get(margin..).unwrap_or("");
            *line = text.strip_prefix("│ ").unwrap_or(text).to_string();
        }
        while body.first().is_some_and(|line| line.trim().is_empty()) {
            body.remove(0);
        }
        while body.last().is_some_and(|line| line.trim().is_empty()) {
            body.pop();
        }
    }

    // A list alone could be anything on screen; the footer or a question makes it a dialog.
    let footer = rows[end..].join("\n").to_lowercase();
    if footer.contains("to cycle") || footer.contains("? for shortcuts") {
        return None;
    }
    let cancel = footer.contains("esc to cancel");
    if !cancel
        && !footer.contains("enter to confirm")
        && !footer.contains("enter to select")
        && !question.as_deref().is_some_and(|text| text.ends_with('?'))
    {
        return None;
    }
    let (cursor_row, cursor_col) = screen.cursor_position();
    Some(Dialog {
        title,
        body,
        question,
        options,
        selected,
        input: cursor_row as usize == marked && cursor_col as usize > glyph + 1,
        cancel,
        clipped: top.is_none(),
    })
}

/// The permission mode the footer names ("⏵⏵ auto mode on (shift+tab to cycle)"), as the id
/// Claude Code's session file uses. A name this build does not know is passed on as shown.
pub(super) fn footer_mode(screen: &vt100::Screen) -> Option<String> {
    let rows = screen_rows(screen);
    rows.iter().rev().filter(|row| !row.trim().is_empty()).take(3).find_map(|row| {
        let text = row.trim().strip_prefix("⏵⏵").or_else(|| row.trim().strip_prefix('⏸'))?;
        let name = text.split_once(" on").map(|(name, _)| name.trim())?;
        Some(
            match name.to_lowercase().as_str() {
                "auto mode" => "auto",
                "plan mode" => "plan",
                "accept edits" => "acceptEdits",
                "bypass permissions" => "bypassPermissions",
                "manual mode" => "default",
                "don't ask" | "don’t ask" => "dontAsk",
                _ => return Some(name.chars().take(40).collect()),
            }
            .to_string(),
        )
    })
}

pub(super) fn screen_busy(screen: &vt100::Screen) -> bool {
    let rows = screen_rows(screen);
    let tail = rows
        .iter()
        .filter(|row| !row.trim().is_empty())
        .rev()
        .take(8)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    tail.contains("esc to interrupt") || tail.contains("ctrl-c to interrupt")
}

pub(super) fn dialog_open(screen: &vt100::Screen) -> bool {
    modal_open(screen) || parse_dialog(screen).is_some()
}
