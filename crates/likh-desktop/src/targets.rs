//! Named targets: the controls one observation listed, each with an id that
//! stays the same while the control does, and the check that a target is
//! still the control the model (and the person approving) saw.

use crate::geometry::Rect;

/// A control as the OS describes it, in one shared vocabulary.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    /// Canonical role: `button`, `textfield`, `link`, ... (see `Role`).
    pub role: &'static str,
    /// What it's called: title, label, description or placeholder. Never its
    /// typed value, so typing into a field doesn't make it stale.
    pub name: String,
    /// The developer's id for it (UIA AutomationId, AXIdentifier), if any.
    pub native_id: String,
    /// Native units.
    pub rect: Rect,
    pub enabled: bool,
    pub focused: bool,
    /// A password field. Its value is never read.
    pub secure: bool,
    pub pid: u32,
    /// Open, ticked, chosen: what the model needs to know before it presses.
    /// Not part of a target's identity, so ticking a box keeps its id.
    pub state: State,
}

/// The states a look shows, the ones Codex's tree shows too.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    /// Some for controls that open and close (tree nodes, menus, combo boxes).
    pub expanded: Option<bool>,
    /// Some for checkboxes, switches and toggle buttons.
    pub checked: Option<bool>,
    /// A selected tab, row or list item.
    pub selected: bool,
}

impl State {
    /// The words for a look line, in a fixed order.
    pub fn words(&self) -> impl Iterator<Item = &'static str> {
        [
            self.expanded.map(|e| if e { "expanded" } else { "collapsed" }),
            self.checked.map(|c| if c { "checked" } else { "unchecked" }),
            self.selected.then_some("selected"),
        ]
        .into_iter()
        .flatten()
    }
}

/// Roles likh lists by default: things a person can press, pick or type in.
pub const INTERACTIVE: &[&str] = &[
    "button",
    "checkbox",
    "switch",
    "radio",
    "textfield",
    "textarea",
    "combobox",
    "popup",
    "link",
    "menuitem",
    "tab",
    "listitem",
    "treeitem",
    "cell",
    "slider",
    "spinner",
    "disclosure",
    "scrollbar",
];

/// Roles listed when the caller asks for text too.
pub const CONTEXT: &[&str] = &["text", "heading", "image", "document"];

pub fn is_text_input(role: &str) -> bool {
    matches!(role, "textfield" | "textarea" | "combobox")
}

/// A control that says the app is still working on it ("Loading", "Please
/// wait…"): what it's about to show isn't there yet.
pub fn says_loading(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    ["loading", "please wait", "searching", "connecting"].iter().any(|w| lower.starts_with(w)) && lower.len() < 40
}

/// Names are capped so one huge label can't fill the payload.
pub const NAME_LIMIT: usize = 80;
pub const VALUE_LIMIT: usize = 200;

/// How many other open apps one look lists.
pub const OPEN_APPS_LIMIT: usize = 12;

/// The other open apps, by the name `desktop_open` takes: no repeats, not
/// the app in front, nothing that runs commands, at most `OPEN_APPS_LIMIT`.
pub fn other_apps(names: impl IntoIterator<Item = String>, front: &str) -> Vec<String> {
    let front = front.trim().to_lowercase();
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for name in names {
        let name = clip(&name, 40);
        let lower = name.to_lowercase();
        if name.is_empty()
            || lower == front
            || seen.contains(&lower)
            || crate::policy::is_shell_program(&name)
            || crate::policy::is_shell_name(&name)
        {
            continue;
        }
        seen.push(lower);
        out.push(name);
        if out.len() == OPEN_APPS_LIMIT {
            break;
        }
    }
    out
}

pub fn clip(text: &str, limit: usize) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= limit {
        collapsed
    } else {
        let mut out: String = collapsed.chars().take(limit.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Frames may move this much (native units) from rounding and still match.
pub const RECT_TOLERANCE: f64 = 3.0;

/// None while `now` is still the control `then` described; otherwise why not.
pub fn changed(then: &Snapshot, now: Option<&Snapshot>) -> Option<String> {
    let Some(now) = now else {
        return Some("it's gone".into());
    };
    if now.pid != then.pid {
        return Some("it now belongs to another app".into());
    }
    if now.role != then.role {
        return Some(format!("it changed from a {} to a {}", then.role, now.role));
    }
    if now.name != then.name {
        return Some("its label changed".into());
    }
    if !now.rect.close_to(&then.rect, RECT_TOLERANCE) {
        return Some("it moved".into());
    }
    if now.secure != then.secure {
        return Some("it became a password field".into());
    }
    None
}

/// FNV-1a: tiny, stable across runs and platforms (std's hasher is neither).
fn fnv1a(parts: &[&str]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for byte in part.bytes().chain(std::iter::once(0x1f)) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

/// The id a control gets: its role's first letter, four base-36 digits and a digit
/// of a hash of the app, role, name, developer id and how many identical
/// controls came before it in reading order. The same control in the same
/// app gets the same id on every look, so an overlay can keep pointing at it.
pub fn stable_id(app: &str, snap: &Snapshot, occurrence: usize) -> String {
    let occurrence = occurrence.to_string();
    let hash = fnv1a(&[app, snap.role, &snap.name, &snap.native_id, &occurrence]);
    // Ends in a digit, so an id never reads as a control's name.
    let mut digits = String::new();
    let mut n = hash;
    for base in [36, 36, 36, 36, 10] {
        let d = (n % base) as u32;
        digits.push(char::from_digit(d, 36).unwrap_or('0'));
        n /= base;
    }
    let initial = snap.role.chars().next().unwrap_or('x');
    format!("{initial}{digits}")
}

/// Ids for a whole observation, in order. Identical controls are told apart
/// by occurrence; a hash collision bumps the occurrence until the id is free.
pub fn assign_ids(app: &str, snaps: &[Snapshot]) -> Vec<String> {
    let mut seen: std::collections::HashMap<(String, &str, String), usize> = std::collections::HashMap::new();
    let mut taken = std::collections::HashSet::new();
    snaps
        .iter()
        .map(|s| {
            let key = (s.name.clone(), s.role, s.native_id.clone());
            let count = seen.entry(key).or_insert(0);
            let mut occurrence = *count;
            *count += 1;
            loop {
                let id = stable_id(app, s, occurrence);
                if taken.insert(id.clone()) {
                    return id;
                }
                occurrence += 1000;
            }
        })
        .collect()
}

/// An id from an earlier look (`stable_id`), not a name.
pub fn looks_like_id(text: &str) -> bool {
    text.len() == 6
        && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && text.ends_with(|c: char| c.is_ascii_digit())
        && text.starts_with(|c: char| c.is_ascii_lowercase())
}

/// What a named step can use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Named {
    Any,
    /// Somewhere to type.
    Field,
}

#[derive(Debug, PartialEq)]
pub enum Found {
    One(String),
    /// Several fit equally well: likh doesn't guess.
    Many(Vec<String>),
    None,
}

/// The control a person would mean by this name. The whole name first, then
/// the name without its shortcut ("Send (Ctrl+Enter)"), then a control whose
/// name has these words in a row. "Send button" may say its role.
pub fn named<'a>(wanted: &str, kind: Named, controls: impl Iterator<Item = (&'a String, &'a Snapshot)>) -> Found {
    const ROLES: &[(&str, &[&str])] = &[
        ("button", &["button", "popup", "disclosure"]),
        ("link", &["link"]),
        ("tab", &["tab"]),
        ("field", &["textfield", "textarea", "combobox"]),
        ("box", &["textfield", "textarea", "combobox", "checkbox"]),
        ("bar", &["textfield", "textarea", "combobox"]),
        ("checkbox", &["checkbox", "switch"]),
        ("menu", &["menuitem", "popup", "button"]),
    ];
    let plain = |t: &str| -> String {
        let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        words.join(" ").to_lowercase()
    };
    let controls: Vec<(&String, &Snapshot)> =
        controls.filter(|(_, s)| kind == Named::Any || is_text_input(s.role)).collect();
    let pick = |fits: &dyn Fn(&Snapshot) -> bool| -> Option<Found> {
        let mut hits: Vec<&(&String, &Snapshot)> = controls.iter().filter(|(_, s)| fits(s)).collect();
        if hits.iter().any(|(_, s)| s.enabled) {
            hits.retain(|(_, s)| s.enabled);
        }
        match hits.as_slice() {
            [] => None,
            [(id, _)] => Some(Found::One((*id).clone())),
            many => Some(Found::Many(many.iter().map(|(id, _)| (*id).clone()).collect())),
        }
    };
    let try_name = |want: &str, roles: Option<&[&str]>| -> Option<Found> {
        if want.is_empty() {
            return None;
        }
        let role = |s: &Snapshot| roles.is_none_or(|r| r.contains(&s.role));
        pick(&|s| role(s) && plain(&s.name) == want)
            .or_else(|| pick(&|s| role(s) && plain(s.name.split('(').next().unwrap_or_default()) == want))
            .or_else(|| pick(&|s| role(s) && format!(" {} ", plain(&s.name)).contains(&format!(" {want} "))))
    };
    let want = plain(wanted);
    if let Some(found) = try_name(&want, None) {
        return found;
    }
    ROLES
        .iter()
        .find_map(|(word, roles)| try_name(want.strip_suffix(word)?.trim_end(), Some(roles)))
        .unwrap_or(Found::None)
}

/// Reading order, with what's actionable first so a cap never cuts a
/// button for a label: enabled controls, disabled ones, then context.
pub fn order(a: &Snapshot, b: &Snapshot) -> std::cmp::Ordering {
    let group = |s: &Snapshot| -> u8 {
        if !INTERACTIVE.contains(&s.role) {
            2
        } else if s.enabled {
            0
        } else {
            1
        }
    };
    group(a)
        .cmp(&group(b))
        .then(((a.rect.y / 8.0).floor()).total_cmp(&(b.rect.y / 8.0).floor()))
        .then(a.rect.x.total_cmp(&b.rect.x))
}

/// The menu item someone means by `name`: the same words whatever the case and
/// a trailing "…", else the only one that starts with them.
pub fn menu_item(titles: &[String], name: &str) -> Option<usize> {
    let plain = |s: &str| s.trim().trim_end_matches(['…', '.']).trim().to_lowercase();
    let want = plain(name);
    if want.is_empty() {
        return None;
    }
    titles.iter().position(|t| plain(t) == want).or_else(|| {
        let mut starts = titles.iter().enumerate().filter(|(_, t)| plain(t).starts_with(&want));
        let first = starts.next()?;
        starts.next().is_none().then_some(first.0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_item_is_found_by_the_words_on_it() {
        let menu = ["New Window", "Save", "Save As…", "Export", "Share…", ""].map(String::from);
        let at = |name| menu_item(&menu, name);
        assert_eq!(at("save"), Some(1), "the whole name wins over a longer one");
        assert_eq!(at("Save as..."), Some(2));
        assert_eq!(at("share"), Some(4));
        assert_eq!(at("new"), Some(0), "the only one that starts so");
        assert_eq!(at("s"), None, "three start so");
        assert_eq!(at(""), None);
    }

    #[test]
    fn a_name_finds_the_control_a_person_would_mean_and_never_guesses() {
        let list: Vec<(String, Snapshot)> = [
            ("b1", "button", "Send (Ctrl+Enter)", true),
            ("b2", "button", "Schedule send", true),
            ("t1", "textfield", "Search mail", true),
            ("b3", "button", "Search", true),
            ("l1", "link", "Open", true),
            ("l2", "link", "Open", true),
            ("b4", "button", "Save", false),
            ("b5", "button", "Save", true),
            ("t2", "textarea", "Message to Sam Carter", true),
        ]
        .into_iter()
        .map(|(id, role, name, enabled)| (id.to_owned(), Snapshot { enabled, ..snap(role, name, 0.0, 0.0) }))
        .collect();
        let find = |wanted: &str, kind| named(wanted, kind, list.iter().map(|(id, s)| (id, s)));
        let one = |id: &str| Found::One(id.into());
        assert_eq!(find("send", Named::Any), one("b1"), "the shortcut isn't part of the name");
        assert_eq!(find("Send button", Named::Any), one("b1"));
        assert_eq!(find("Search", Named::Any), one("b3"), "a whole name wins");
        assert_eq!(find("Search", Named::Field), one("t1"), "typing needs a field");
        assert_eq!(find("Save", Named::Any), one("b5"), "one that works, over one that's disabled");
        assert_eq!(find("message to sam", Named::Field), one("t2"));
        assert_eq!(find("Open", Named::Any), Found::Many(vec!["l1".into(), "l2".into()]));
        assert_eq!(find("Sen", Named::Any), Found::None, "never part of a word");
        assert_eq!(find("", Named::Any), Found::None);
        assert_eq!(find("Delete", Named::Any), Found::None);
    }

    #[test]
    fn ids_are_told_from_names() {
        for n in 0..200 {
            let id = stable_id("app", &snap("button", &format!("Send {n}"), 0.0, 0.0), n);
            assert!(looks_like_id(&id), "{id}");
        }
        for name in ["Search", "search", "Inbox1", "reply to", ""] {
            assert!(!looks_like_id(name), "{name}");
        }
    }

    #[test]
    fn a_loading_label_is_told_from_a_control_that_mentions_loading() {
        for yes in ["Loading", "Loading…", "Please wait", "Searching your mail"] {
            assert!(says_loading(yes), "{yes}");
        }
        for no in ["", "Show details", "Lazy loading", "Loading dock schedule for the north warehouse team"] {
            assert!(!says_loading(no), "{no}");
        }
    }

    fn snap(role: &'static str, name: &str, x: f64, y: f64) -> Snapshot {
        Snapshot {
            role,
            name: name.into(),
            native_id: String::new(),
            rect: Rect::new(x, y, 80.0, 24.0),
            enabled: true,
            focused: false,
            secure: false,
            pid: 7,
            state: State::default(),
        }
    }

    #[test]
    fn the_same_control_keeps_its_id_across_looks() {
        let first = assign_ids("Mail", &[snap("button", "Send", 10.0, 10.0), snap("textfield", "To", 10.0, 50.0)]);
        // A new control above it changes the order but not Send's id.
        let second = assign_ids(
            "Mail",
            &[
                snap("button", "Bold", 0.0, 0.0),
                snap("button", "Send", 10.0, 12.0),
                snap("textfield", "To", 10.0, 50.0),
            ],
        );
        assert_eq!(first[0], second[1]);
        assert_eq!(first[1], second[2]);
        assert!(first[0].starts_with('b') && first[0].len() == 6);
        assert!(first[1].starts_with('t'));
    }

    #[test]
    fn identical_controls_get_different_ids_in_order() {
        let ids = assign_ids("App", &[snap("button", "OK", 0.0, 0.0), snap("button", "OK", 0.0, 40.0)]);
        assert_ne!(ids[0], ids[1]);
        let again = assign_ids("App", &[snap("button", "OK", 0.0, 0.0), snap("button", "OK", 0.0, 40.0)]);
        assert_eq!(ids, again);
        assert_ne!(assign_ids("Other", &[snap("button", "OK", 0.0, 0.0)])[0], ids[0]);
    }

    #[test]
    fn a_target_is_stale_when_it_moves_renames_or_leaves() {
        let then = snap("button", "Send", 100.0, 100.0);
        assert_eq!(changed(&then, Some(&then)), None);
        let mut nudged = then.clone();
        nudged.rect.x += 2.0;
        assert_eq!(changed(&then, Some(&nudged)), None);
        let mut moved = then.clone();
        moved.rect.y += 40.0;
        assert_eq!(changed(&then, Some(&moved)).as_deref(), Some("it moved"));
        let mut renamed = then.clone();
        renamed.name = "Delete".into();
        assert_eq!(changed(&then, Some(&renamed)).as_deref(), Some("its label changed"));
        let mut other = then.clone();
        other.pid = 8;
        assert!(changed(&then, Some(&other)).is_some());
        let mut secured = then.clone();
        secured.secure = true;
        assert!(changed(&then, Some(&secured)).is_some());
        assert_eq!(changed(&then, None).as_deref(), Some("it's gone"));
    }

    #[test]
    fn reading_order_puts_enabled_controls_first_then_rows() {
        let mut v =
            vec![snap("text", "Hello", 0.0, 0.0), snap("button", "B", 50.0, 100.0), snap("button", "A", 10.0, 101.0)];
        v[1].enabled = false;
        v.push(snap("link", "Docs", 0.0, 300.0));
        v.sort_by(order);
        let names: Vec<&str> = v.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["A", "Docs", "B", "Hello"]);
    }

    #[test]
    fn other_apps_lists_each_app_once_without_the_front_one_or_shells() {
        let names = ["Notes", "chrome", "notes", "Mail", "powershell", "Windows Terminal", "", "Chrome"];
        assert_eq!(other_apps(names.map(String::from), "mail"), ["Notes", "chrome"]);
        let many = (0..40).map(|i| format!("app{i}"));
        assert_eq!(other_apps(many, "").len(), OPEN_APPS_LIMIT);
    }

    #[test]
    fn clip_collapses_whitespace_and_caps_length() {
        assert_eq!(clip("  a \n b  ", 10), "a b");
        assert_eq!(clip("abcdef", 4), "abc…");
    }
}
