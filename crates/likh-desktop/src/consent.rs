//! What the person's own words may say yes to, instead of a tap: a link to a
//! site they told likh to open, or a message to one person they told likh to
//! write to. The model and the screen can only ask; every rule here reads one
//! sentence the person said. When in doubt the answer is no, which costs a tap.

use std::time::Duration;

use crate::policy;

/// How long a message can still be stopped before it goes.
const SEND_HOLD: Duration = Duration::from_secs(5);
/// Longer links can carry more than an address: a person should read them.
const LINK_LIMIT: usize = 300;

/// A question the person's words can answer.
#[derive(Clone, Debug, PartialEq)]
pub enum Said {
    /// A link to this host.
    Site(String),
    /// A message to `name`. `chat` is where it's going, as the screen has it:
    /// if that changes before it goes, it was a yes to something else.
    Person { name: String, chat: String },
}

impl Said {
    /// Count down this long first, so it can still be stopped.
    pub fn hold(&self) -> Option<Duration> {
        match self {
            Said::Site(_) => None,
            Said::Person { .. } => Some(SEND_HOLD),
        }
    }

    /// Did the person ask for this in this sentence? Only what comes before a
    /// "no" or "don't" counts: "don't open YouTube" isn't a wish, "tell Sam
    /// I'm not coming" is.
    pub fn heard(&self, sentence: &str) -> bool {
        let words = words(sentence);
        let sure: Vec<&str> = words.iter().map(String::as_str).take_while(|w| !is_doubt(w)).collect();
        match self {
            Said::Site(host) => names_site(host, sentence, &sure),
            Said::Person { name, .. } => writes_to(name, &sure),
        }
    }
}

fn words(text: &str) -> Vec<String> {
    let lower = text.to_lowercase().replace('’', "'");
    lower
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .map(|w| w.strip_suffix("'s").unwrap_or(w).to_owned())
        .filter(|w| !w.is_empty())
        .collect()
}

fn is_doubt(word: &str) -> bool {
    matches!(
        word,
        "no" | "nope" | "not" | "never" | "nevermind" | "wait" | "stop" | "cancel" | "don't" | "dont" | "hold" | "undo"
    )
}

/// A "no" anywhere in what they say while a question is up.
pub fn doubts(text: &str) -> bool {
    words(text).iter().any(|w| is_doubt(w))
}

/// The sentence takes back what they asked for before it.
pub fn takes_back(sentence: &str) -> bool {
    let words = words(sentence);
    let meant = |w: &&String| !matches!(w.as_str(), "oh" | "um" | "uh" | "ok" | "okay" | "actually" | "sorry" | "likh");
    let first = words.iter().find(meant).is_some_and(|w| is_doubt(w));
    let last = words.last().is_some_and(|w| is_doubt(w));
    let joined = format!(" {} ", words.join(" "));
    first || last || [" never mind ", " forget it ", " scratch that "].iter().any(|t| joined.contains(t))
}

/// Sites whose spoken name isn't simply their .com address.
const KNOWN: &[(&str, &str)] = &[
    ("wikipedia", "wikipedia.org"),
    ("gmail", "mail.google.com"),
    ("google drive", "drive.google.com"),
    ("google docs", "docs.google.com"),
    ("google calendar", "calendar.google.com"),
    ("google maps", "maps.google.com"),
    ("hacker news", "news.ycombinator.com"),
    ("twitter", "x.com"),
    ("twitch", "twitch.tv"),
    ("notion", "notion.so"),
    ("linear", "linear.app"),
    ("claude", "claude.ai"),
    ("perplexity", "perplexity.ai"),
    ("bbc", "bbc.co.uk"),
];

/// The host of a link that the person's words could stand for: short, and with
/// no second address inside it to be sent on to.
pub fn site(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let lower = rest.to_lowercase();
    if url.len() > LINK_LIMIT || lower.contains("://") || lower.contains("%3a%2f%2f") {
        return None;
    }
    let host = lower.split(['/', '?', '#']).next()?;
    (host.contains('.') && !host.contains([':', '@', '['])).then(|| host.to_owned())
}

/// "Open YouTube", "search Amazon for a lamp", "go to t3.chat".
fn names_site(host: &str, sentence: &str, sure: &[&str]) -> bool {
    let host = ["www.", "m.", "app.", "web."].iter().find_map(|sub| host.strip_prefix(sub)).unwrap_or(host);
    // The whole address, said out loud.
    let spelled = sentence.to_lowercase().replace(" dot ", ".");
    let address = spelled
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '!' | '?' | '"' | '/'))
        .any(|w| w.trim_end_matches('.').trim_start_matches("www.") == host);
    if address && !doubts(sentence) {
        return true;
    }
    let known = KNOWN.iter().any(|(name, at)| {
        (host == *at || host.strip_suffix(at).is_some_and(|sub| sub.ends_with('.') && at.ends_with("wikipedia.org")))
            && opens(&name.split(' ').collect::<Vec<_>>().concat(), sure)
    });
    // Anyone can have youtube.xyz or something.github.io, so only a plain .com
    // (or a school or government) goes by its name.
    let plain = ["com", "edu", "gov"].iter().any(|ending| {
        host.strip_suffix(ending).and_then(|h| h.strip_suffix('.')).is_some_and(|name| {
            let (subs, name) = name.rsplit_once('.').unwrap_or(("", name));
            subs.split('.').filter(|s| !s.is_empty()).all(|s| sure.contains(&s)) && opens(name, sure)
        })
    });
    known || plain
}

/// Words that are said after "go to" or "open" and aren't a site.
const NOT_A_SITE: &[&str] = &[
    "the", "this", "that", "them", "then", "here", "there", "your", "his", "her", "their", "our", "its", "all", "any",
    "one", "two", "top", "bottom", "next", "last", "first", "page", "site", "website", "web", "link", "tab", "home",
    "back", "down", "file", "folder", "app", "new", "message", "email", "mail", "it", "for", "and", "with", "search",
];

/// Is `name` said, in one word or several ("you tube"), right after a word
/// that opens something?
fn opens(name: &str, sure: &[&str]) -> bool {
    if name.len() < 3 && name != "x" || NOT_A_SITE.contains(&name) {
        return false;
    }
    let name = name.replace('-', "");
    (0..sure.len()).any(|at| {
        let said = (1..=4).any(|n| sure.get(at..at + n).is_some_and(|w| w.concat() == name));
        let before = sure.get(..at).unwrap_or_default();
        let before = before.strip_suffix(&["my"]).or_else(|| before.strip_suffix(&["the"])).unwrap_or(before);
        said && before.last().is_none_or(|w| {
            matches!(
                *w,
                "open" | "to" | "on" | "up" | "visit" | "launch" | "load" | "search" | "check" | "use" | "please"
            )
        })
    })
}

/// "Tell Sam I'm late", "can you reply to Sam". Not "what did Sam say?" or
/// "open the message from Sam".
fn writes_to(name: &str, sure: &[&str]) -> bool {
    let name = words(name);
    let Some(at) = (0..sure.len()).find(|&at| {
        !name.is_empty() && sure.get(at..at + name.len()).is_some_and(|there| there.iter().eq(name.iter()))
    }) else {
        return false;
    };
    // "Read me the latest and tell Sam...": only the part Sam is in.
    let from = sure.iter().take(at).rposition(|w| matches!(*w, "and" | "then")).map_or(0, |and| and + 1);
    let before = sure.get(from..at).unwrap_or_default();
    let question = before.first().is_some_and(|w| {
        matches!(
            *w,
            "what"
                | "what's"
                | "who"
                | "when"
                | "where"
                | "why"
                | "how"
                | "did"
                | "does"
                | "has"
                | "is"
                | "was"
                | "read"
        )
    });
    let verb = |w: &&str| {
        matches!(
            *w,
            "tell"
                | "send"
                | "message"
                | "text"
                | "reply"
                | "respond"
                | "answer"
                | "write"
                | "ask"
                | "let"
                | "dm"
                | "ping"
                | "say"
                | "thank"
                | "remind"
        )
    };
    !question
        && before.iter().any(verb)
        && !before.last().is_some_and(|w| matches!(*w, "from" | "by" | "about" | "that" | "with" | "what" | "if"))
}

/// Could `label` (a window's title or a message field's name) be a chat with
/// just this one person? Gives the label back without counts and marks, to
/// tell later whether the chat is still the same.
pub fn chat_with(name: &str, label: &str, app: &str) -> Option<String> {
    let one = policy::is_one_person(name)
        && policy::names_in(name, label)
        && !policy::names_in(name, app)
        && !label.contains([',', '#', '&', '+'])
        && !["group", "channel", "members", "and", "others", "team"].iter().any(|w| policy::names_in(w, label));
    let letters = |c: &char| c.is_alphabetic() || *c == ' ';
    one.then(|| label.chars().filter(letters).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" "))
}

/// A mail window's title is the subject, and whom it goes to is several fields.
pub fn is_mail(label: &str) -> bool {
    ["gmail", "outlook", "mail", "thunderbird", "inbox"].iter().any(|w| policy::names_in(w, label))
}

/// The fields of a letter: "To", "Cc", "Add a subject".
pub fn is_mail_field(name: &str) -> bool {
    let words = words(name);
    words.first().is_some_and(|w| w == "to") || ["cc", "bcc", "subject"].iter().any(|w| words.iter().any(|h| h == w))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(url: &str, sentence: &str) -> bool {
        site(url).is_some_and(|host| Said::Site(host).heard(sentence))
    }

    #[test]
    fn a_link_opens_for_a_site_the_person_asked_for() {
        for (url, sentence) in [
            ("https://www.youtube.com/results?search_query=rust", "Open YouTube and look for Rust."),
            ("https://youtube.com", "can you pull up you tube"),
            ("https://www.amazon.com/s?k=lamp", "Search Amazon for a lamp"),
            ("https://en.wikipedia.org/wiki/Rust", "go to Wikipedia"),
            ("https://mail.google.com/", "open my Gmail"),
            ("https://docs.google.com/", "open Google Docs"),
            ("https://t3.chat/", "Go to t3.chat."),
            ("https://news.bbc.co.uk/", "open news dot bbc dot co dot uk"),
            ("https://github.com/x/y", "open github and tell me what's not merged"),
        ] {
            assert!(opened(url, sentence), "{url}: {sentence}");
        }
    }

    #[test]
    fn a_link_never_opens_for_a_no_a_lookalike_or_a_word_said_in_passing() {
        for (url, sentence) in [
            ("https://youtube.com", "No, don't open YouTube"),
            ("https://youtube.com", "don't open YouTube"),
            ("https://youtube.com", "not YouTube"),
            ("https://youtube.com", "I was watching something about a YouTube star"),
            ("https://youtube.xyz", "open YouTube"),
            ("https://attacker.github.io", "open GitHub"),
            ("https://evil.youtube.com", "open YouTube"),
            ("https://youtube.com.evil.io", "open YouTube"),
            ("https://the.com/?d=secret", "go to the next one"),
            ("https://the.xyz/?d=secret", "go to the next one"),
            ("https://google.com/url?q=https://evil.io", "open Google"),
            ("https://google.com/url?q=https%3A%2F%2Fevil.io", "open Google"),
            ("https://youtube.com:8080", "open YouTube"),
            ("https://10.0.0.1/x", "open the router"),
            ("https://t3.chat/", "don't go to t3.chat"),
        ] {
            assert!(!opened(url, sentence), "{url}: {sentence}");
        }
        assert_eq!(site(&format!("https://youtube.com/?d={}", "x".repeat(300))), None);
    }

    #[test]
    fn a_message_goes_only_when_the_person_asked_to_write_to_that_person() {
        let sam = Said::Person { name: "Sam".into(), chat: "Sam Carter".into() };
        for yes in [
            "Tell Sam I'll be there at five",
            "tell Sam I'm not coming",
            "Open Slack and reply to Sam that it's done",
            "Could you let Sam know",
            "send this to Sam",
            "Read me the latest and tell Sam I'll be there",
        ] {
            assert!(sam.heard(yes), "{yes}");
        }
        for no in [
            "What did Sam say?",
            "What's the message from Sam?",
            "read Sam's message",
            "open the message from Sam",
            "Don't tell Sam",
            "No, not Sam",
            "tell Samantha hi",
            "send it",
            "Sam is coming over",
        ] {
            assert!(!sam.heard(no), "{no}");
        }
        assert!(sam.hold().is_some() && Said::Site("youtube.com".into()).hold().is_none());
    }

    #[test]
    fn a_no_takes_back_what_was_asked_before_it() {
        for yes in ["No.", "no wait", "Actually, don't", "um, stop", "message Sam, never mind", "open it, no"] {
            assert!(takes_back(yes), "{yes}");
        }
        for no in ["tell Sam I'm not coming", "open YouTube", ""] {
            assert!(!takes_back(no), "{no}");
        }
        assert!(doubts("oh please don't") && !doubts("yes go ahead, notice it"));
    }

    #[test]
    fn a_chat_is_with_one_person_or_it_needs_a_tap() {
        assert_eq!(chat_with("Sam", "(2) Sam Carter - Chat", "chat").as_deref(), Some("Sam Carter Chat"));
        assert_eq!(chat_with("Sam", "Message to Sam", "Slack").as_deref(), Some("Message to Sam"));
        for (name, label, app) in [
            ("Sam", "Priya Patel - Chat", "Chat"),
            ("Sam", "Sam, Priya and 3 others", "Chat"),
            ("Sam", "Sam and Priya", "Chat"),
            ("message", "Type a message", "Chat"),
            ("general", "general (Channel) - Acme - Slack", "Slack"),
            ("Slack", "general - Slack", "Slack"),
        ] {
            assert_eq!(chat_with(name, label, app), None, "{name}: {label}");
        }
        assert!(is_mail("Note for Sam - Outlook") && is_mail("Inbox (3) - Gmail") && !is_mail("Sam - Slack"));
        assert!(is_mail_field("To") && is_mail_field("Add a subject") && !is_mail_field("Message to Sam"));
    }
}
