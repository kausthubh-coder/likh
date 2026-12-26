//! What may run without asking, what must ask, and what never runs.
//! Pure rules, so every verdict is tested without an OS.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Macos,
}

impl Platform {
    pub const fn host() -> Platform {
        if cfg!(target_os = "macos") { Platform::Macos } else { Platform::Windows }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mod {
    Ctrl,
    Alt,
    Shift,
    /// The Windows key on Windows, Command on macOS.
    Meta,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// A letter, digit or punctuation key, lowercase.
    Char(char),
    Enter,
    Tab,
    Escape,
    Space,
    Backspace,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    Insert,
    F(u8),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Combo {
    /// Sorted, no repeats.
    pub mods: Vec<Mod>,
    pub key: Key,
}

const PUNCTUATION: &str = "-=[]\\;',./`";

fn parse_mod(word: &str) -> Option<Mod> {
    Some(match word {
        "ctrl" | "control" | "ctl" => Mod::Ctrl,
        "alt" | "option" | "opt" => Mod::Alt,
        "shift" => Mod::Shift,
        "cmd" | "command" | "win" | "windows" | "super" | "meta" => Mod::Meta,
        _ => return None,
    })
}

fn parse_key(word: &str) -> Option<Key> {
    let key = match word {
        "enter" | "return" => Key::Enter,
        "tab" => Key::Tab,
        "esc" | "escape" => Key::Escape,
        "space" | "spacebar" => Key::Space,
        "backspace" => Key::Backspace,
        "delete" | "del" | "forwarddelete" => Key::Delete,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" | "pgup" => Key::PageUp,
        "pagedown" | "pgdn" => Key::PageDown,
        "up" | "arrowup" => Key::Up,
        "down" | "arrowdown" => Key::Down,
        "left" | "arrowleft" => Key::Left,
        "right" | "arrowright" => Key::Right,
        "insert" | "ins" => Key::Insert,
        "plus" => Key::Char('='),
        "minus" => Key::Char('-'),
        _ => {
            if let Some(n) = word.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
                return (1..=24).contains(&n).then_some(Key::F(n));
            }
            let mut chars = word.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            if c.is_ascii_alphanumeric() || PUNCTUATION.contains(c) {
                Key::Char(c.to_ascii_lowercase())
            } else {
                return None;
            }
        }
    };
    Some(key)
}

/// `"ctrl+shift+t"`, `"Cmd+Return"`, `"tab"`. One key, any modifiers.
pub fn parse_combo(text: &str) -> Result<Combo, String> {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.len() > 64 {
        return Err("keys must name one key, like \"tab\" or \"ctrl+s\"".into());
    }
    let parts: Vec<&str> = lower.split('+').map(str::trim).collect();
    let (last, rest) = parts.split_last().ok_or("keys is empty")?;
    let mut mods = Vec::new();
    for part in rest {
        mods.push(parse_mod(part).ok_or_else(|| format!("\"{part}\" is not a modifier (ctrl, alt, shift, cmd/win)"))?);
    }
    let key = parse_key(last).ok_or_else(|| format!("\"{last}\" is not a key likh can press"))?;
    mods.sort();
    mods.dedup();
    Ok(Combo { mods, key })
}

impl Combo {
    pub fn label(&self, platform: Platform) -> String {
        let mut parts: Vec<String> = self
            .mods
            .iter()
            .map(|m| {
                match (m, platform) {
                    (Mod::Ctrl, _) => "Ctrl",
                    (Mod::Alt, Platform::Macos) => "Option",
                    (Mod::Alt, Platform::Windows) => "Alt",
                    (Mod::Shift, _) => "Shift",
                    (Mod::Meta, Platform::Macos) => "Cmd",
                    (Mod::Meta, Platform::Windows) => "Win",
                }
                .to_string()
            })
            .collect();
        parts.push(match self.key {
            Key::Char(c) => c.to_ascii_uppercase().to_string(),
            Key::F(n) => format!("F{n}"),
            Key::Enter => "Enter".into(),
            Key::Tab => "Tab".into(),
            Key::Escape => "Esc".into(),
            Key::Space => "Space".into(),
            Key::Backspace => "Backspace".into(),
            Key::Delete => "Delete".into(),
            Key::Home => "Home".into(),
            Key::End => "End".into(),
            Key::PageUp => "Page Up".into(),
            Key::PageDown => "Page Down".into(),
            Key::Up => "Up".into(),
            Key::Down => "Down".into(),
            Key::Left => "Left".into(),
            Key::Right => "Right".into(),
            Key::Insert => "Insert".into(),
        });
        parts.join("+")
    }

    /// Arrows, Tab, Esc and paging, with nothing held.
    pub fn is_navigation(&self) -> bool {
        use Key::*;
        self.mods.is_empty()
            && matches!(self.key, Tab | Up | Down | Left | Right | Home | End | PageUp | PageDown | Escape)
    }

    fn has(&self, mods: &[Mod], key: Key) -> bool {
        self.key == key && mods.iter().all(|m| self.mods.contains(m))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyVerdict {
    /// Moves focus, scrolls, copies or finds: nothing changes.
    Allow,
    /// Could change something: the person approves this exact combo.
    Ask,
    /// Locks, logs out, force quits or opens a command prompt. Never sent.
    Deny(&'static str),
}

/// Superset matching, as agent-desktop's blocked combos: adding a modifier
/// to a dangerous shortcut usually gives another dangerous one.
pub fn classify_combo(combo: &Combo, platform: Platform) -> KeyVerdict {
    use Key::*;
    use Mod::*;
    let denied: &[(&[Mod], Key, &str)] = match platform {
        Platform::Windows => &[
            (&[Meta], Char('l'), "locks the PC"),
            (&[Meta], Char('r'), "opens the Run box, which starts any command"),
            (&[Ctrl, Alt], Delete, "opens the security screen"),
            (&[Meta], Char('x'), "opens the power menu"),
        ],
        Platform::Macos => &[
            (&[Ctrl, Meta], Char('q'), "locks the Mac"),
            (&[Meta, Shift], Char('q'), "logs out"),
            (&[Meta, Alt], Escape, "opens Force Quit"),
            (&[Ctrl, Meta], Char('f'), "changes full screen"),
        ],
    };
    if let Some((_, _, why)) = denied.iter().find(|(m, k, _)| combo.has(m, *k)) {
        return KeyVerdict::Deny(why);
    }
    let primary = match platform {
        Platform::Windows => Ctrl,
        Platform::Macos => Meta,
    };
    let navigation = matches!(combo.key, Tab | Up | Down | Left | Right | Home | End | PageUp | PageDown | Escape);
    let moves = matches!(combo.key, Up | Down | Left | Right | Home | End | PageUp | PageDown);
    // Easy to take back: selecting, undo, tabs, the address bar, back and
    // forward, zoom. Nothing here sends, saves, closes or deletes.
    let history: &[(&[Mod], Key)] = match platform {
        Platform::Windows => &[(&[Alt], Left), (&[Alt], Right)],
        Platform::Macos => &[(&[Meta], Char('[')), (&[Meta], Char(']')), (&[Ctrl, Shift], Tab), (&[Ctrl], Tab)],
    };
    let safe = (combo.mods.is_empty() && navigation)
        || (combo.mods == [Shift] && (combo.key == Tab || moves))
        || (combo.mods == [primary]
            && (moves || matches!(combo.key, Char('c' | 'f' | 'a' | 'z' | 'y' | 't' | 'l' | '=' | '-' | '0'))))
        || (platform == Platform::Windows && combo.mods == [primary] && combo.key == Tab)
        || (platform == Platform::Windows && combo.mods == [Ctrl, Shift] && combo.key == Tab)
        || (combo.mods.len() == 2
            && combo.mods.contains(&primary)
            && combo.mods.contains(&Shift)
            && (moves || matches!(combo.key, Char('t' | 'z'))))
        || history.iter().any(|(mods, key)| combo.mods == *mods && combo.key == *key);
    if safe { KeyVerdict::Allow } else { KeyVerdict::Ask }
}

/// Words that mark a control whose press sends, deletes, buys or signs out.
/// Pressing one asks first even when the control is named and confirmed.
const RISKY: &[&str] = &[
    "send",
    "delete",
    "remove",
    "erase",
    "discard",
    "trash",
    "purchase",
    "buy",
    "pay",
    "checkout",
    "check out",
    "place order",
    "place your order",
    "place my order",
    "complete order",
    "complete your order",
    "payment",
    "donate",
    "subscribe",
    "book now",
    "withdraw",
    "deactivate",
    "clear all",
    "order now",
    "submit",
    "confirm",
    "transfer",
    "publish",
    "post",
    "share",
    "sign out",
    "log out",
    "logout",
    "uninstall",
    "format",
    "reset",
    "unsubscribe",
    "merge",
    "deploy",
    "approve",
    "decline",
    "reject",
    "reply",
    "forward",
    "empty",
    "overwrite",
    "replace all",
    "close account",
    "cancel subscription",
    "install",
    "allow",
    "grant",
    "accept",
    "restart",
    "shut down",
    "shutdown",
    "quit",
    "exit",
    "run",
    "execute",
    "terminal",
];

/// The risky word in `name`, matched on word boundaries, if any.
pub fn risky_word(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let joined = words.join(" ");
    RISKY.iter().copied().find(|risky| {
        let padded = format!(" {joined} ");
        padded.contains(&format!(" {risky} "))
    })
}

/// Programs for making things, where "Run" and "Reset" are the daily work and
/// act on the person's own project.
const WORKSHOPS: &[&str] = &[
    "code",
    "visual studio code",
    "cursor",
    "windsurf",
    "zed",
    "xcode",
    "android studio",
    "intellij idea",
    "pycharm",
    "webstorm",
    "clion",
    "rider",
    "goland",
    "sublime text",
    "unity",
    "unreal editor",
    "unrealeditor",
    "godot",
    "blender",
    "roblox studio",
    "robloxstudio",
    "gamemaker",
    "logic pro",
    "garageband",
    "ableton live",
    "fl studio",
    "figma",
];

fn is_workshop(app: &str) -> bool {
    let app = app.trim().to_lowercase();
    // "Unity 6.2", "Godot_v4.6", "Ableton Live 12 Suite": the version comes after.
    WORKSHOPS.iter().any(|name| {
        app.strip_prefix(name).is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphabetic() || c == '-'))
    })
}

/// The word in a control's name that makes likh ask before pressing it. The
/// person wants likh to act as they speak, so it's only what can't be taken
/// back: opening a mail to forward isn't, sending it is.
pub fn asks_first(name: &str, app: &str) -> Option<&'static str> {
    let word = risky_word(name)?;
    let harmless = matches!(word, "forward" | "format")
        || (is_workshop(app) && matches!(word, "run" | "execute" | "reset" | "restart" | "format"));
    // "Run and send": a second word may still be one that matters.
    let others = || {
        let left = name.to_lowercase().replace(word, " ");
        risky_word(&left).filter(|w| *w != word)
    };
    if harmless { others() } else { Some(word) }
}

/// A field whose Enter, or a line break typed into it, sends what's in it to
/// other people.
pub fn sends_on_enter(app: &str, title: &str, field: &str) -> bool {
    const CHATS: &[&str] = &[
        "messages",
        "slack",
        "discord",
        "whatsapp",
        "telegram",
        "signal",
        "messenger",
        "teams",
        "microsoft teams",
        "instagram",
        "wechat",
        "line",
        "viber",
        "zoom",
        "zoom workplace",
    ];
    let words = |t: &str| -> Vec<String> {
        t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
    };
    let chat = |t: &str| CHATS.contains(&t.trim().to_lowercase().as_str());
    // A browser's title is "Direct messages - Slack - Google Chrome".
    chat(app)
        || title.split(['-', '|', '–', '—', '•', '·']).any(chat)
        || words(field).iter().any(|w| {
            matches!(
                w.as_str(),
                "message"
                    | "messages"
                    | "reply"
                    | "comment"
                    | "comments"
                    | "tweet"
                    | "post"
                    | "recipient"
                    | "recipients"
            )
        })
}

/// A combo `classify_combo` isn't sure of runs anyway, unless it can't be
/// taken back here. `sends`: the keyboard is where Enter sends something.
/// `files`: a file manager is in front.
pub fn combo_asks(combo: &Combo, platform: Platform, sends: bool, files: bool) -> bool {
    use Key::{Backspace, Char, Delete, Enter, F};
    let has = |m| combo.mods.contains(&m);
    match platform {
        // Quitting takes unsaved work in some apps.
        Platform::Macos if has(Mod::Meta) && combo.key == Char('q') => return true,
        Platform::Windows if has(Mod::Alt) && combo.key == F(4) => return true,
        // Windows' own shortcuts reach past the app in front.
        Platform::Windows if has(Mod::Meta) => return true,
        _ => {}
    }
    match combo.key {
        Enter => sends,
        // Mail's own "send" shortcut.
        Char('d') => sends && has(Mod::Meta) && has(Mod::Shift),
        Delete | Backspace => files,
        _ => false,
    }
}

/// Apps whose windows are never sent as a picture without a yes: their
/// secrets aren't only in password fields.
pub fn keeps_secrets(app: &str) -> bool {
    let app = app.to_lowercase();
    ["1password", "bitwarden", "lastpass", "dashlane", "keepass", "keychain access", "passwords", "proton pass"]
        .iter()
        .any(|name| app.starts_with(name))
}

/// Keys held during a click or a drag: `"shift"`, `"cmd+alt"`.
pub fn parse_held(text: &str) -> Result<Vec<Mod>, String> {
    let mut mods = text
        .to_ascii_lowercase()
        .split('+')
        .map(|w| {
            parse_mod(w.trim())
                .ok_or_else(|| format!("\"{}\" can't be held with the mouse: use ctrl, alt, shift or cmd", w.trim()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    mods.sort();
    mods.dedup();
    Ok(mods)
}

/// Leaves text selected, so what's typed next takes its place.
pub fn selects(combo: &Combo, platform: Platform) -> bool {
    use Key::{Char, Down, End, Home, Left, PageDown, PageUp, Right, Up};
    let primary = if platform == Platform::Macos { Mod::Meta } else { Mod::Ctrl };
    (combo.key == Char('a') && combo.mods == [primary])
        || (combo.mods.contains(&Mod::Shift)
            && matches!(combo.key, Up | Down | Left | Right | Home | End | PageUp | PageDown))
}

pub fn copies(combo: &Combo, platform: Platform) -> bool {
    combo.key == Key::Char('c') && combo.mods == [if platform == Platform::Macos { Mod::Meta } else { Mod::Ctrl }]
}

pub fn is_plain_enter(combo: &Combo) -> bool {
    combo.mods.is_empty() && combo.key == Key::Enter
}

/// A field whose Enter looks something up: "Search", "Address and search bar".
pub fn is_search_field(name: &str) -> bool {
    let lower = name.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).collect();
    risky_word(name).is_none()
        && (["search", "find", "filter"].iter().any(|w| words.contains(w)) || lower.contains("address bar"))
}

/// Would a browser's address bar go to this, not search for it?
pub fn reads_as_address(text: &str) -> bool {
    let text = text.trim();
    let first = text.split(['/', '?', '#']).next().unwrap_or_default();
    text.contains("://")
        || (!first.contains(char::is_whitespace) && (first.contains(['.', ':']) || first == "localhost"))
}

/// The link an address bar would open for this, short enough to read in full.
pub fn typed_link(text: &str) -> Option<String> {
    let text = text.trim();
    if !reads_as_address(text) || text.len() > 300 {
        return None;
    }
    check_url(&if text.contains("://") { text.to_owned() } else { format!("https://{text}") }).ok()
}

/// Programs that show files, where a double-click opens whatever it's on.
pub fn is_file_manager(app: &str) -> bool {
    matches!(app.trim().to_lowercase().as_str(), "explorer" | "file explorer" | "finder")
}

/// A control that sends the message being written, and nothing else.
pub fn is_send(name: &str) -> bool {
    // "Send (Ctrl+Enter)": the shortcut isn't part of the name.
    let bare: String = name.split('(').next().unwrap_or_default().to_lowercase();
    let words: Vec<&str> = bare.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    matches!(words.as_slice(), ["send"] | ["send", "now"] | ["send", "message"] | ["send", "email"] | ["send", "reply"])
}

/// Words on a screen where "Send" could move money.
pub fn mentions_money(text: &str) -> bool {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).collect();
    text.contains(['$', '€', '£', '₹'])
        || [
            "pay", "payment", "payments", "paypal", "venmo", "zelle", "cashapp", "amount", "transfer", "bank",
            "wallet", "checkout", "crypto", "bitcoin", "usdt", "wise", "revolut", "invoice",
        ]
        .iter()
        .any(|w| words.contains(w))
}

/// Every word of `name` is a word of `text`.
pub fn names_in(name: &str, text: &str) -> bool {
    let split = |t: &str| -> Vec<String> {
        t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
    };
    let (wanted, there) = (split(name), split(text));
    !wanted.is_empty() && wanted.iter().all(|w| there.contains(w))
}

/// One person, as far as the words show: no list, channel or group.
pub fn is_one_person(name: &str) -> bool {
    let lower = name.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    (1..=4).contains(&words.len())
        && !name.contains([',', '#', '&', ';', '+'])
        && ![
            "and",
            "all",
            "everyone",
            "everybody",
            "group",
            "team",
            "channel",
            "others",
            "them",
            "him",
            "her",
            "it",
            "us",
            "list",
            "here",
            "me",
            "you",
            "class",
            "family",
            "someone",
            "somebody",
            "anyone",
            "message",
            "messages",
            "chat",
            "reply",
            "email",
            "mail",
            "text",
            "general",
            "inbox",
            "type",
            "write",
            "search",
            "to",
        ]
        .iter()
        .any(|w| words.contains(w))
}

pub const MAX_TEXT: usize = 2000;

/// Text to type: bounded, no control characters but newline and tab.
pub fn check_text(text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Err("text is empty".into());
    }
    if text.chars().count() > MAX_TEXT {
        return Err(format!("text is longer than {MAX_TEXT} characters; split it"));
    }
    if text.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return Err("text has control characters likh won't type".into());
    }
    Ok(())
}

/// An http or https link a browser may open. No credentials, no control
/// characters, no other scheme: a `file:` or custom scheme link could start
/// a program.
pub fn check_url(text: &str) -> Result<String, String> {
    let url = text.trim();
    if url.len() > 2048 {
        return Err("the link is too long".into());
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '\\' || c == '"') {
        return Err("the link has spaces or characters a link can't have".into());
    }
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or("only http and https links open")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err("links with a user name or password don't open".into());
    }
    let (host, port, ipv6) = match authority.strip_prefix('[') {
        Some(bracketed) => {
            let (inside, after) = bracketed.split_once(']').ok_or("the link's address isn't closed")?;
            (inside, after.strip_prefix(':'), true)
        }
        None => match authority.split_once(':') {
            Some((host, port)) => (host, Some(port), false),
            None => (authority, None, false),
        },
    };
    if let Some(port) = port {
        let valid = !port.is_empty()
            && port.chars().all(|c| c.is_ascii_digit())
            && port.parse::<u32>().is_ok_and(|p| (1..=65535).contains(&p));
        if !valid {
            return Err("the link's port isn't a number from 1 to 65535".into());
        }
    }
    if host.is_empty() || host.starts_with('.') || host.contains("..") {
        return Err("the link has no host".into());
    }
    let host_ok = if ipv6 {
        host.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
    } else {
        host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    };
    if !host_ok {
        return Err("the link's host has characters a host can't have".into());
    }
    Ok(url.to_string())
}

/// App names the person can say: letters, digits, spaces and a few marks.
/// Never a path, so a name can't reach a script or a program by location.
pub fn check_app_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err("name the app, like \"Notes\" or \"Microsoft Word\"".into());
    }
    if name
        .chars()
        .any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '%' | '$' | '`') || c.is_control())
    {
        return Err("an app name can't be a path or hold special characters".into());
    }
    Ok(name.to_string())
}

/// What people call an app, and what the computer calls it.
pub fn also_called(name: &str) -> &'static [&'static str] {
    match name.trim().to_lowercase().as_str() {
        "chrome" | "google chrome" => &["google chrome", "chrome"],
        "edge" | "microsoft edge" => &["microsoft edge", "msedge"],
        "brave" => &["brave browser"],
        "vs code" | "vscode" | "visual studio code" => &["visual studio code", "code"],
        "word" | "microsoft word" => &["microsoft word", "winword"],
        "excel" => &["microsoft excel"],
        "powerpoint" | "microsoft powerpoint" => &["microsoft powerpoint", "powerpnt"],
        "outlook" => &["microsoft outlook", "olk"],
        "teams" => &["microsoft teams", "ms-teams"],
        "onenote" => &["microsoft onenote"],
        "file explorer" | "files" => &["explorer", "finder"],
        "zoom" => &["zoom workplace", "zoom.us"],
        "chatgpt" | "chat gpt" => &["chatgpt"],
        "imessage" => &["messages"],
        _ => &[],
    }
}

/// Programs that run commands: opening one would hand voice a shell.
pub const SHELL_PROGRAMS: &[&str] = &[
    "cmd",
    "powershell",
    "pwsh",
    "powershell_ise",
    "wt",
    "windowsterminal",
    "conhost",
    "wscript",
    "cscript",
    "mshta",
    "rundll32",
    "regsvr32",
    "regedit",
    "reg",
    "bash",
    "wsl",
    "sh",
    "msiexec",
    "control",
    "mmc",
    "terminal",
    "iterm",
    "iterm2",
    "warp",
    "alacritty",
    "kitty",
    "wezterm",
    "hyper",
    "script editor",
    "automator",
    "osascript",
];

pub fn is_shell_program(stem: &str) -> bool {
    let s = stem.trim().to_ascii_lowercase();
    let s = s.strip_suffix(".exe").or_else(|| s.strip_suffix(".app")).unwrap_or(&s);
    SHELL_PROGRAMS.contains(&s)
}

/// Start menu names of shells and consoles: "Windows PowerShell",
/// "Command Prompt", "Ubuntu", "Python 3.13".
pub fn is_shell_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    [
        "powershell",
        "command prompt",
        "terminal",
        "console",
        "wsl",
        "bash",
        "ubuntu",
        "debian",
        "kali",
        "opensuse",
        "python",
        "node.js",
        "cmd",
    ]
    .iter()
    .any(|w| lower.split(|c: char| !c.is_alphanumeric() && c != '.').collect::<Vec<_>>().join(" ").contains(w))
}

/// Extensions that run as scripts or installers when opened.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn is_script_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [
        ".bat", ".cmd", ".ps1", ".vbs", ".vbe", ".js", ".jse", ".wsf", ".wsh", ".hta", ".msc", ".reg", ".scr", ".msi",
        ".com", ".pif", ".sh", ".command", ".tool",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verdict(keys: &str, p: Platform) -> KeyVerdict {
        match parse_combo(keys) {
            Ok(c) => classify_combo(&c, p),
            Err(e) => panic!("{keys}: {e}"),
        }
    }

    #[test]
    fn only_what_cannot_be_taken_back_asks_first() {
        for (name, app, asks) in [
            ("Send", "Slack", true),
            ("Delete account", "Google Chrome", true),
            ("Buy now", "Safari", true),
            ("Install", "Code", true),
            ("Run", "Google Chrome", true),
            ("Run Project", "Godot", false),
            ("Run and Debug", "Visual Studio Code", false),
            ("Reset", "Unity 6.2", false),
            ("Run and delete", "Code", true),
            // Not the editor: a site called "Code..." or a helper named after it.
            ("Run", "Codecademy", true),
            ("Forward", "Google Chrome", false),
            ("Forward and send", "Mail", true),
            ("Play", "Spotify", false),
        ] {
            assert_eq!(asks_first(name, app).is_some(), asks, "{name} in {app}");
        }
    }

    #[test]
    fn keys_run_as_they_are_asked_for_except_the_ones_that_send_quit_or_delete_files() {
        let asks = |keys: &str, p, sends, files| combo_asks(&parse_combo(keys).expect(keys), p, sends, files);
        for keys in ["w", "space", "f5", "cmd+s", "cmd+r", "cmd+w", "cmd+shift+p", "enter", "cmd+enter", "delete"] {
            assert!(!asks(keys, Platform::Macos, false, false), "{keys}");
        }
        for keys in ["enter", "cmd+enter", "cmd+shift+d"] {
            assert!(asks(keys, Platform::Macos, true, false), "{keys} sends");
        }
        assert!(asks("cmd+q", Platform::Macos, false, false));
        assert!(asks("cmd+backspace", Platform::Macos, false, true));
        assert!(asks("alt+f4", Platform::Windows, false, false));
        assert!(asks("delete", Platform::Windows, false, true));
        assert!(asks("win+d", Platform::Windows, false, false));
        assert!(!asks("ctrl+s", Platform::Windows, false, false));
    }

    #[test]
    fn enter_sends_in_a_chat_and_nowhere_else() {
        assert!(sends_on_enter("Slack", "general", ""));
        assert!(sends_on_enter("Google Chrome", "Sam | Discord", "Text"));
        assert!(sends_on_enter("Google Chrome", "Instagram", "Message..."));
        assert!(sends_on_enter("Safari", "A video", "Add a comment"));
        assert!(!sends_on_enter("Visual Studio Code", "main.rs", "Editor content"));
        assert!(!sends_on_enter("Google Chrome", "YouTube", "Search"));
        assert!(!sends_on_enter("Godot", "player.gd", ""));
    }

    #[test]
    fn only_modifiers_are_held_with_the_mouse() {
        assert_eq!(parse_held("shift"), Ok(vec![Mod::Shift]));
        assert_eq!(parse_held("cmd+alt"), Ok(vec![Mod::Alt, Mod::Meta]));
        assert!(parse_held("w").is_err());
    }

    #[test]
    fn combos_parse_with_aliases_and_any_order() {
        assert_eq!(
            parse_combo("Shift+Control+T"),
            Ok(Combo { mods: vec![Mod::Ctrl, Mod::Shift], key: Key::Char('t') })
        );
        assert_eq!(parse_combo("cmd+return").map(|c| c.key), Ok(Key::Enter));
        assert_eq!(parse_combo("f12").map(|c| c.key), Ok(Key::F(12)));
        assert!(parse_combo("ctrl+").is_err());
        assert!(parse_combo("hyper+a").is_err());
        assert!(parse_combo("f25").is_err());
        assert!(parse_combo("ctrl+é").is_err());
    }

    #[test]
    fn navigation_copy_and_find_run_without_asking() {
        for k in ["tab", "shift+tab", "down", "pagedown", "esc", "ctrl+c", "ctrl+f"] {
            assert_eq!(verdict(k, Platform::Windows), KeyVerdict::Allow, "{k}");
        }
        assert_eq!(verdict("cmd+c", Platform::Macos), KeyVerdict::Allow);
        assert_eq!(verdict("ctrl+c", Platform::Macos), KeyVerdict::Ask);
    }

    #[test]
    fn anything_that_can_change_state_asks() {
        for k in ["enter", "ctrl+enter", "ctrl+s", "delete", "ctrl+v", "alt+f4", "a", "ctrl+shift+esc", "win+space"] {
            assert_eq!(verdict(k, Platform::Windows), KeyVerdict::Ask, "{k}");
        }
        assert_eq!(verdict("cmd+q", Platform::Macos), KeyVerdict::Ask);
    }

    #[test]
    fn shortcuts_that_are_easy_to_take_back_run_without_asking() {
        for k in ["ctrl+z", "ctrl+a", "ctrl+t", "ctrl+tab", "ctrl+shift+tab", "alt+left", "ctrl+end", "ctrl+shift+t"] {
            assert_eq!(verdict(k, Platform::Windows), KeyVerdict::Allow, "{k}");
        }
        for k in ["cmd+z", "cmd+[", "cmd+shift+t", "cmd+down", "ctrl+tab"] {
            assert_eq!(verdict(k, Platform::Macos), KeyVerdict::Allow, "{k}");
        }
        for k in ["ctrl+w", "ctrl+r", "ctrl+x", "ctrl+alt+z", "win+left", "ctrl+shift+n", "alt+enter", "ctrl+p"] {
            assert_eq!(verdict(k, Platform::Windows), KeyVerdict::Ask, "{k}");
        }
        assert_eq!(verdict("cmd+w", Platform::Macos), KeyVerdict::Ask);
    }

    #[test]
    fn a_send_button_is_told_from_one_that_moves_money_or_does_more() {
        for yes in ["Send", "Send (Ctrl+Enter)", "Send now", "send message"] {
            assert!(is_send(yes), "{yes}");
        }
        for no in ["Send money", "Send to everyone", "Schedule send", "Send feedback", "Post", "Reply all", ""] {
            assert!(!is_send(no), "{no}");
        }
        assert!(mentions_money("Amount") && mentions_money("PayPal: Home") && mentions_money("$20.00"));
        assert!(!mentions_money("Message Sam") && !mentions_money("Payton Lee - Slack"));
    }

    #[test]
    fn one_named_person_is_told_from_a_group() {
        for yes in ["Sam", "Priya Patel", "Dr. Ana de Armas"] {
            assert!(is_one_person(yes), "{yes}");
        }
        for no in [
            "",
            "Sam and Priya",
            "Sam, Priya",
            "#general",
            "everyone",
            "the team",
            "him",
            "Biology class",
            "message",
            "general",
        ] {
            assert!(!is_one_person(no), "{no}");
        }
        assert!(names_in("Sam", "Message to Sam Carter") && !names_in("Sam", "Message to Samantha"));
    }

    #[test]
    fn enter_in_a_search_field_searches_and_in_an_address_goes_somewhere() {
        for yes in ["Search", "Search mail", "Address and search bar", "Find in page", "Filter files"] {
            assert!(is_search_field(yes), "{yes}");
        }
        for no in ["Message Sam", "Email address", "Address line 1", "Wallet address", "Search and replace all", ""] {
            assert!(!is_search_field(no), "{no}");
        }
        for yes in ["evil.example/?d=1", "https://a.b", "localhost:3000", "a.b", "evil.com/?q=a b"] {
            assert!(reads_as_address(yes), "{yes}");
        }
        assert!(!reads_as_address("best pizza in town.") && !reads_as_address("weather"));
    }

    #[test]
    fn lock_run_logout_and_force_quit_never_run_even_with_extra_modifiers() {
        assert!(matches!(verdict("win+r", Platform::Windows), KeyVerdict::Deny(_)));
        assert!(matches!(verdict("win+shift+l", Platform::Windows), KeyVerdict::Deny(_)));
        assert!(matches!(verdict("ctrl+alt+del", Platform::Windows), KeyVerdict::Deny(_)));
        assert!(matches!(verdict("cmd+ctrl+q", Platform::Macos), KeyVerdict::Deny(_)));
        assert!(matches!(verdict("cmd+alt+shift+q", Platform::Macos), KeyVerdict::Deny(_)));
        assert!(matches!(verdict("cmd+option+esc", Platform::Macos), KeyVerdict::Deny(_)));
        // Win+R is only dangerous on Windows; Cmd+R reloads on a Mac.
        assert_eq!(verdict("cmd+r", Platform::Macos), KeyVerdict::Ask);
    }

    #[test]
    fn labels_use_the_platforms_names() {
        let c = parse_combo("meta+alt+k").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(c.label(Platform::Macos), "Option+Cmd+K");
        assert_eq!(c.label(Platform::Windows), "Alt+Win+K");
    }

    #[test]
    fn risky_names_match_whole_words_only() {
        assert_eq!(risky_word("Send"), Some("send"));
        assert_eq!(risky_word("Delete “Report 12”"), Some("delete"));
        assert_eq!(risky_word("Sign Out"), Some("sign out"));
        assert_eq!(risky_word("Place order"), Some("place order"));
        assert_eq!(risky_word("Place your order"), Some("place your order"));
        assert_eq!(risky_word("Sender name"), None);
        assert_eq!(risky_word("Postcode"), None);
        assert_eq!(risky_word("Show details"), None);
        assert_eq!(risky_word(""), None);
    }

    #[test]
    fn typed_text_is_bounded_and_printable() {
        assert!(check_text("hello\nworld\t!").is_ok());
        assert!(check_text("").is_err());
        assert!(check_text("bell\u{7}").is_err());
        assert!(check_text(&"x".repeat(MAX_TEXT + 1)).is_err());
        assert!(check_text(&"é".repeat(MAX_TEXT)).is_ok());
    }

    #[test]
    fn only_plain_web_links_open() {
        assert_eq!(check_url(" https://example.com/a?b=1#c "), Ok("https://example.com/a?b=1#c".into()));
        assert!(check_url("http://localhost:3000/").is_ok());
        assert!(check_url("https://[::1]:8080/x").is_ok());
        for bad in [
            "file:///C:/Windows/System32/cmd.exe",
            "javascript:alert(1)",
            "ms-settings:privacy",
            "https://user:pw@example.com",
            "https://exa mple.com",
            "https://",
            "https://example.com:99999/",
            "https://example.com:abc/",
            "https://ex\u{0}ample.com",
            "https://..evil/",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn app_names_are_names_not_paths() {
        assert_eq!(check_app_name(" Microsoft Word "), Ok("Microsoft Word".into()));
        for bad in ["", "C:\\Windows\\cmd.exe", "/bin/sh", "notes|calc", "%COMSPEC%", "a`b"] {
            assert!(check_app_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn shells_and_scripts_are_recognised() {
        assert!(is_shell_program("PowerShell.exe"));
        assert!(is_shell_program("Terminal.app"));
        assert!(is_shell_program("wt"));
        assert!(!is_shell_program("notepad.exe"));
        assert!(is_script_path("C:\\x\\setup.BAT"));
        assert!(is_shell_name("Windows PowerShell ISE"));
        assert!(is_shell_name("Developer Command Prompt for VS 2022"));
        assert!(is_shell_name("Ubuntu 24.04 LTS"));
        assert!(is_shell_name("Python 3.13 (64-bit)"));
        assert!(!is_shell_name("Microsoft Word"));
        assert!(!is_shell_name("Notepad"));
        assert!(!is_script_path("C:\\x\\notepad.exe"));
    }

    #[test]
    fn an_address_bar_opens_a_link_only_for_an_address() {
        assert_eq!(typed_link(" youtube.com/feed "), Some("https://youtube.com/feed".into()));
        assert_eq!(typed_link("http://news.bbc.co.uk"), Some("http://news.bbc.co.uk".into()));
        // Not a web address, or one likh doesn't open.
        for text in ["cat videos", "", "http://", "file:///C:/x", "javascript:alert(1)", "https://bank.com@evil.io"] {
            assert_eq!(typed_link(text), None, "{text}");
        }
        assert!(typed_link("http://é").is_none_or(|l| l == "http://é"), "any text is safe to look at");
    }
}
