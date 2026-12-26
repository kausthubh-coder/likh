//! The few things likh does the moment they're said, without asking a model:
//! scrolling, going back, tabs, opening an app. The model hears the same words
//! and asks for the same step seconds later; `same_deed` keeps it from
//! happening twice.
//!
//! Only a whole sentence counts ("scroll down", never "scroll down to the
//! prices"), and only steps that are easy to take back are in the list. They
//! still go through `desktop_do` and all of its checks.

use serde_json::{Value, json};

const MAC: bool = cfg!(target_os = "macos");

/// Lowercase words, without politeness or "a bit".
fn plain(text: &str) -> String {
    let lower = text.to_lowercase().replace('’', "'");
    let words: Vec<&str> =
        lower.split(|c: char| !(c.is_alphanumeric() || c == '\'')).filter(|w| !w.is_empty()).collect();
    let mut words = words.as_slice();
    loop {
        words = match words {
            ["please" | "ok" | "okay" | "now" | "and" | "hey" | "likh" | "um" | "uh", rest @ ..]
            | ["can" | "could", "you", rest @ ..]
            | [rest @ .., "please" | "now"]
            | [rest @ .., "a", "bit" | "little"]
            | [rest @ .., "for", "me"]
                if !rest.is_empty() =>
            {
                rest
            }
            _ => return words.join(" "),
        };
    }
}

/// The step for a finished sentence, if it's one of these.
pub fn step(sentence: &str) -> Option<Value> {
    let key = |windows: &str, mac: &str| Some(json!({"do": "key", "keys": if MAC { mac } else { windows }}));
    let scroll = |direction: &str, amount: u32| Some(json!({"do": "scroll", "direction": direction, "amount": amount}));
    match plain(sentence).as_str() {
        "scroll down" | "keep scrolling" | "scroll" | "scroll more" | "scroll down more" => scroll("down", 5),
        "scroll up" | "scroll back up" | "scroll up more" => scroll("up", 5),
        "scroll down a lot" => scroll("down", 15),
        "scroll up a lot" => scroll("up", 15),
        "page down" | "next page down" => key("pagedown", "pagedown"),
        "page up" => key("pageup", "pageup"),
        "go to the top" | "scroll to the top" | "back to the top" | "scroll to top" => key("ctrl+home", "cmd+up"),
        "go to the bottom" | "scroll to the bottom" | "scroll to bottom" => key("ctrl+end", "cmd+down"),
        "go back" | "back" => key("alt+left", "cmd+["),
        "go forward" => key("alt+right", "cmd+]"),
        "new tab" | "open a new tab" | "open new tab" => key("ctrl+t", "cmd+t"),
        "next tab" => key("ctrl+tab", "ctrl+tab"),
        "previous tab" | "last tab" => key("ctrl+shift+tab", "ctrl+shift+tab"),
        "reopen that tab" | "reopen the tab" | "reopen tab" => key("ctrl+shift+t", "cmd+shift+t"),
        "undo" | "undo that" => key("ctrl+z", "cmd+z"),
        "zoom in" => key("ctrl+=", "cmd+="),
        "zoom out" => key("ctrl+-", "cmd+-"),
        text => app_in(text).map(|app| json!({"do": "open", "app": app})),
    }
}

/// The app in a sentence that's still being said: "open Chrome and go to..."
/// opens Chrome while the rest is spoken. Opening it twice does nothing.
pub fn opening(so_far: &str) -> Option<Value> {
    let text = plain(so_far);
    let (first, _) = text.split_once(" and ").or_else(|| text.split_once(" then "))?;
    app_in(first).map(|app| json!({"do": "open", "app": app}))
}

fn app_in(text: &str) -> Option<String> {
    let name = ["open up ", "open ", "switch to ", "launch "].iter().find_map(|verb| text.strip_prefix(verb))?;
    let name = name.strip_suffix(" app").unwrap_or(name);
    let name = name.strip_prefix("the ").unwrap_or(name);
    // Most apps have one of these inside: only the model can tell which is meant.
    let inside =
        ["settings", "preferences", "downloads", "history", "bookmarks", "extensions", "menu", "file", "search"];
    let vague = ["it", "that", "this", "a", "an", "my", "your", "another", "new", "one", "first", "second", "last"];
    let words: Vec<&str> = name.split(' ').collect();
    let fits = (1..=3).contains(&words.len())
        && !inside.contains(&name)
        && !words.iter().any(|w| vague.contains(w))
        && !name.contains('\'');
    fits.then(|| name.to_owned())
}

/// The model asks for what likh just did by itself.
pub fn same_deed(done: &Value, asked: &Value) -> bool {
    let same = |key: &str| match (done[key].as_str(), asked[key].as_str()) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    };
    match done["do"].as_str() {
        Some("scroll") => {
            let pages = matches!(
                (done["direction"].as_str(), asked["keys"].as_str()),
                (Some("down"), Some("pagedown")) | (Some("up"), Some("pageup"))
            );
            (asked["do"] == "scroll" && same("direction")) || pages
        }
        Some("open") => {
            let (a, b) = (done["app"].as_str().unwrap_or_default(), asked["app"].as_str().unwrap_or_default());
            asked["do"] == "open" && !b.is_empty() && {
                let b = b.to_lowercase();
                b == a || b.ends_with(&format!(" {a}")) || a.ends_with(&format!(" {b}"))
            }
        }
        Some("key") => {
            // A click on the app's own Back or New tab button is the same thing.
            let button = match done["keys"].as_str() {
                Some("alt+left" | "cmd+[") => "back",
                Some("alt+right" | "cmd+]") => "forward",
                Some("ctrl+t" | "cmd+t") => "new tab",
                Some("ctrl+z" | "cmd+z") => "undo",
                _ => "\0",
            };
            // "Back", "Back (Alt+Left)", "Go back". Not "Feedback".
            let pressed = plain(asked["target"].as_str().unwrap_or_default().split('(').next().unwrap_or_default());
            let pressed = pressed.strip_prefix("go ").unwrap_or(&pressed);
            let paged = matches!(
                (done["keys"].as_str(), asked["direction"].as_str()),
                (Some("pagedown" | "ctrl+end" | "cmd+down"), Some("down"))
                    | (Some("pageup" | "ctrl+home" | "cmd+up"), Some("up"))
            );
            same("keys") || (asked["do"] == "click" && pressed == button) || paged
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_whole_sentence_is_done_at_once_and_a_longer_one_is_left_to_the_model() {
        assert_eq!(step("Scroll down."), Some(json!({"do": "scroll", "direction": "down", "amount": 5})));
        assert_eq!(step("Okay, can you scroll down a bit please?"), step("scroll down"));
        assert_eq!(step("Go back"), Some(json!({"do": "key", "keys": if MAC { "cmd+[" } else { "alt+left" }})));
        assert_eq!(step("Open Chrome."), Some(json!({"do": "open", "app": "chrome"})));
        assert_eq!(step("switch to the Notes app"), Some(json!({"do": "open", "app": "notes"})));
        for text in [
            "",
            "please",
            "Scroll down to the prices",
            "go back to what you said about rust",
            "don't scroll down",
            "open it",
            "open settings",
            "open a new document",
            "open Sam's message",
            "open the second one",
            "open the report about spring sales",
            "delete that",
            "close the tab",
            "send it",
        ] {
            assert_eq!(step(text), None, "{text}");
        }
    }

    #[test]
    fn an_app_opens_while_the_rest_is_still_being_said() {
        let chrome = Some(json!({"do": "open", "app": "chrome"}));
        assert_eq!(opening("Open Chrome and go to"), chrome);
        assert_eq!(opening("open chrome then"), None, "the next word isn't in yet");
        assert_eq!(opening("Open Chrome"), None);
        assert_eq!(opening("scroll down and open chrome"), None);
        assert_eq!(opening("open the report and send it to Sam"), Some(json!({"do": "open", "app": "report"})));
    }

    #[test]
    fn the_models_own_request_for_the_same_thing_is_recognised() {
        let down = step("scroll down").expect("a step");
        assert!(same_deed(&down, &json!({"do": "scroll", "direction": "down", "amount": 3})));
        assert!(same_deed(&down, &json!({"do": "key", "keys": "pagedown"})));
        assert!(!same_deed(&down, &json!({"do": "scroll", "direction": "up"})));
        let back = step("go back").expect("a step");
        assert!(same_deed(&back, &json!({"do": "click", "target": "Back"})));
        assert!(same_deed(&back, &json!({"do": "click", "target": "Go back (Alt+Left)"})));
        for other in ["Send", "Feedback", "Back up now"] {
            assert!(!same_deed(&back, &json!({"do": "click", "target": other})), "{other}");
        }
        let open = step("open chrome").expect("a step");
        assert!(same_deed(&open, &json!({"do": "open", "app": "Google Chrome"})));
        assert!(!same_deed(&open, &json!({"do": "open", "app": "Notes"})));
        assert!(!same_deed(&open, &json!({"do": "open", "url": "https://chrome.com"})));
    }
}
