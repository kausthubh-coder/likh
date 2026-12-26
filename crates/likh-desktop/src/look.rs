//! What one look says to the model, as compact text: one line per control,
//! and after an action only what changed. Codex's computer use does the same
//! (an indented text tree, diffs between looks); JSON objects with keys on
//! every control cost about twice the tokens, and every token is a delay in a
//! spoken conversation.

use crate::geometry::Rect;
use crate::targets::State;

/// One listed control: its id and the line the model reads.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub id: String,
    pub text: String,
}

/// The parts of a control's line.
pub struct Control<'a> {
    pub id: &'a str,
    pub role: &'a str,
    pub name: &'a str,
    pub value: Option<&'a str>,
    pub disabled: bool,
    pub secure: bool,
    pub focused: bool,
    pub state: State,
    /// Logical pixels.
    pub rect: Rect,
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `b7k2qx button "Send" 1210,60 64x28`, with `= "value"`, the state
/// (`expanded`, `checked`, `selected`...), `disabled`, `password` and
/// `focused` when they apply.
pub fn line(c: &Control) -> Line {
    let mut text = format!("{} {}", c.id, c.role);
    if !c.name.is_empty() {
        text.push(' ');
        text.push_str(&quote(c.name));
    }
    if let Some(value) = c.value.filter(|v| !v.is_empty()) {
        text.push_str(" = ");
        text.push_str(&quote(value));
    }
    for word in c.state.words() {
        text.push(' ');
        text.push_str(word);
    }
    for (on, word) in [(c.disabled, "disabled"), (c.secure, "password"), (c.focused, "focused")] {
        if on {
            text.push(' ');
            text.push_str(word);
        }
    }
    text.push_str(&format!(" {}", at(&c.rect)));
    Line { id: c.id.to_owned(), text }
}

/// `x,y wxh`, whole logical pixels.
pub fn at(r: &Rect) -> String {
    format!("{:.0},{:.0} {:.0}x{:.0}", r.x, r.y, r.w, r.h)
}

/// Above this many added and removed lines a diff is longer than a fresh list.
const DIFF_LIMIT: usize = 30;

/// What changed between two looks at the same window, or None when a full
/// list says it better (too much changed, or nothing was there before).
pub fn diff(before: &[Line], after: &[Line]) -> Option<String> {
    if before.is_empty() {
        return None;
    }
    let gone: Vec<&Line> = before.iter().filter(|b| !after.iter().any(|a| a.text == b.text)).collect();
    let new: Vec<&Line> = after.iter().filter(|a| !before.iter().any(|b| b.text == a.text)).collect();
    let changes = gone.len() + new.len();
    if changes > DIFF_LIMIT || changes * 2 > after.len().max(1) + before.len() {
        return None;
    }
    let kept = after.len() - new.len();
    if changes == 0 {
        return Some(format!("Nothing listed changed ({kept} controls)."));
    }
    let mut out = format!("{} changed, {kept} unchanged:", new.len().max(gone.len()));
    for line in &new {
        out.push_str("\n+ ");
        out.push_str(&line.text);
    }
    // A control whose line changed is shown once, as its new line.
    for line in gone.iter().filter(|g| !new.iter().any(|n| n.id == g.id)) {
        out.push_str("\n- ");
        out.push_str(&line.text);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control<'a>(id: &'a str, name: &'a str) -> Control<'a> {
        Control {
            id,
            role: "button",
            name,
            value: None,
            disabled: false,
            secure: false,
            focused: false,
            state: State::default(),
            rect: Rect::new(10.4, 20.6, 64.0, 28.0),
        }
    }

    #[test]
    fn a_line_is_short_and_says_only_what_applies() {
        assert_eq!(line(&control("b7k2qx", "Send")).text, "b7k2qx button \"Send\" 10,21 64x28");
        let mut field = control("t3k9qa", "To \"me\"");
        field.role = "textfield";
        field.value = Some("sam@");
        field.focused = true;
        assert_eq!(line(&field).text, "t3k9qa textfield \"To \\\"me\\\"\" = \"sam@\" focused 10,21 64x28");
        let mut pw = control("tq01mz", "");
        pw.secure = true;
        pw.disabled = true;
        assert_eq!(line(&pw).text, "tq01mz button disabled password 10,21 64x28");
        let mut node = control("ia1b2c", "Inbox");
        node.role = "treeitem";
        node.state = State { expanded: Some(false), checked: None, selected: true };
        assert_eq!(line(&node).text, "ia1b2c treeitem \"Inbox\" collapsed selected 10,21 64x28");
        let mut tick = control("cz9y8x", "Remember me");
        tick.role = "checkbox";
        tick.state.checked = Some(true);
        assert_eq!(line(&tick).text, "cz9y8x checkbox \"Remember me\" checked 10,21 64x28");
    }

    #[test]
    fn a_diff_lists_new_and_changed_lines_once_and_gone_ones() {
        let before: Vec<Line> = (0..10).map(|i| line(&control(&format!("b{i}"), &format!("B{i}")))).collect();
        let mut after = before.clone();
        after.remove(9);
        after[0] = line(&control("b0", "Renamed"));
        after.push(line(&control("n1", "New")));
        let text = diff(&before, &after).expect("small change");
        assert!(text.starts_with("2 changed, 8 unchanged:"), "{text}");
        assert!(text.contains("\n+ b0 button \"Renamed\""));
        assert!(text.contains("\n+ n1 button \"New\""));
        assert!(text.contains("\n- b9 button \"B9\""));
        assert!(!text.contains("\"B0\""), "a changed line shows only its new text: {text}");
    }

    #[test]
    fn no_change_and_big_change() {
        let before: Vec<Line> = (0..6).map(|i| line(&control(&format!("b{i}"), "x"))).collect();
        assert_eq!(diff(&before, &before).as_deref(), Some("Nothing listed changed (6 controls)."));
        let other: Vec<Line> = (0..6).map(|i| line(&control(&format!("c{i}"), "y"))).collect();
        assert_eq!(diff(&before, &other), None);
        assert_eq!(diff(&[], &other), None);
    }
}
