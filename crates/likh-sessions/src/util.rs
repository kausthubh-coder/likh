//! Argument checks and text shaping shared by every backend.
//!
//! Every value that reaches a command line or a JSON-RPC call goes through one
//! of these checks first, so a spoken or model-written argument can never turn
//! into a flag, a second command, or an unbounded payload.

use serde_json::{Map, Value, json};
use std::path::PathBuf;

pub const PROMPT_MAX: usize = 20_000;
pub const TITLE_MAX: usize = 120;

pub fn obj<'a>(args: &'a Value, allowed: &[&str]) -> Result<&'a Map<String, Value>, String> {
    let map = match args {
        Value::Object(map) => map,
        Value::Null => return Err("Arguments must be a JSON object.".into()),
        _ => return Err("Arguments must be a JSON object.".into()),
    };
    if let Some(unknown) = map.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!("Unknown argument '{unknown}'."));
    }
    Ok(map)
}

fn get<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    map.get(key).filter(|v| !v.is_null())
}

fn plain_string<'a>(map: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, String> {
    match get(map, key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(format!("'{key}' must be a string.")),
    }
}

/// Free text: a prompt or message. Newlines are fine; NUL and empty are not.
pub fn text(map: &Map<String, Value>, key: &str, max: usize) -> Result<String, String> {
    let s = plain_string(map, key)?.ok_or_else(|| format!("'{key}' is required."))?;
    if s.trim().is_empty() {
        return Err(format!("'{key}' is empty."));
    }
    if s.contains('\0') {
        return Err(format!("'{key}' contains a NUL character."));
    }
    if s.chars().count() > max {
        return Err(format!("'{key}' is longer than {max} characters."));
    }
    Ok(s.to_string())
}

/// One line of display text (a title or name): control characters become spaces.
pub fn line(map: &Map<String, Value>, key: &str, max: usize) -> Result<Option<String>, String> {
    let Some(s) = plain_string(map, key)? else {
        return Ok(None);
    };
    let cleaned: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return Err(format!("'{key}' is empty."));
    }
    if cleaned.chars().count() > max {
        return Err(format!("'{key}' is longer than {max} characters."));
    }
    Ok(Some(cleaned))
}

/// An opaque id from T3, Codex or Claude Code. It can never start with `-`,
/// so it can't be read as a flag, and it holds no spaces or path separators.
pub fn is_id(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
        && s.len() <= 128
        // `%`: T3 run ids percent-encode the launch id (`run:thread:mcp%3Alaunch%3A…:ordinal:1`).
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.' | '%'))
}

pub fn id(map: &Map<String, Value>, key: &str) -> Result<String, String> {
    opt_id(map, key)?.ok_or_else(|| format!("'{key}' is required."))
}

pub fn opt_id(map: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match plain_string(map, key)? {
        None => Ok(None),
        Some(s) if is_id(s.trim()) => Ok(Some(s.trim().to_string())),
        Some(_) => Err(format!("'{key}' is not a valid id.")),
    }
}

pub fn ids(map: &Map<String, Value>, key: &str, max: usize) -> Result<Vec<String>, String> {
    let list = match get(map, key) {
        Some(Value::Array(list)) => list,
        Some(_) => return Err(format!("'{key}' must be a list of ids.")),
        None => return Err(format!("'{key}' is required.")),
    };
    if list.is_empty() || list.len() > max {
        return Err(format!("'{key}' needs 1 to {max} ids."));
    }
    let mut out: Vec<String> = Vec::new();
    for item in list {
        match item.as_str().map(str::trim) {
            Some(s) if is_id(s) => {
                if !out.iter().any(|o| o == s) {
                    out.push(s.to_string());
                }
            }
            _ => return Err(format!("'{key}' holds an invalid id.")),
        }
    }
    Ok(out)
}

/// A model or provider slug, such as `gpt-6` or `claudeAgent`.
pub fn opt_slug(map: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match plain_string(map, key)? {
        None => Ok(None),
        Some(s) => {
            let ok = s.len() <= 80
                && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
                && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/'));
            if ok { Ok(Some(s.to_string())) } else { Err(format!("'{key}' is not a valid name.")) }
        }
    }
}

/// An absolute path to a folder that exists on this machine.
pub fn dir(map: &Map<String, Value>, key: &str) -> Result<PathBuf, String> {
    let s = plain_string(map, key)?.ok_or_else(|| format!("'{key}' is required."))?;
    let path = PathBuf::from(s);
    if !path.is_absolute() || s.contains('\0') {
        return Err(format!("'{key}' must be an absolute folder path."));
    }
    if !path.is_dir() {
        return Err(format!("'{key}' is not a folder on this computer."));
    }
    Ok(path)
}

pub fn opt_dir(map: &Map<String, Value>, key: &str) -> Result<Option<PathBuf>, String> {
    match get(map, key) {
        None => Ok(None),
        Some(_) => dir(map, key).map(Some),
    }
}

/// A T3 project: its id, or an absolute path inside it.
pub fn project(map: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    let Some(s) = plain_string(map, key)? else {
        return Ok(None);
    };
    let s = s.trim();
    if is_id(s) {
        return Ok(Some(s.to_string()));
    }
    let path = PathBuf::from(s);
    if path.is_absolute() && !s.contains('\0') && path.exists() {
        return Ok(Some(s.to_string()));
    }
    Err(format!("'{key}' must be a T3 project id or an absolute path inside a project."))
}

pub fn opt_bool(map: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
    match get(map, key) {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("'{key}' must be true or false.")),
    }
}

pub fn count(map: &Map<String, Value>, key: &str, default: u64, max: u64) -> Result<u64, String> {
    match get(map, key) {
        None => Ok(default),
        Some(v) => match v.as_u64() {
            Some(n) if (1..=max).contains(&n) => Ok(n),
            _ => Err(format!("'{key}' must be a whole number from 1 to {max}.")),
        },
    }
}

pub fn choice(map: &Map<String, Value>, key: &str, allowed: &[&str], default: Option<&str>) -> Result<String, String> {
    match plain_string(map, key)? {
        Some(s) if allowed.contains(&s) => Ok(s.to_string()),
        Some(_) => Err(format!("'{key}' must be one of: {}.", allowed.join(", "))),
        None => default.map(str::to_string).ok_or_else(|| format!("'{key}' is required: {}.", allowed.join(", "))),
    }
}

/// Model options as `id -> value`, each safe to pass as `--option=id=value`.
pub fn options(map: &Map<String, Value>, key: &str) -> Result<Vec<(String, String)>, String> {
    let obj = match get(map, key) {
        None => return Ok(Vec::new()),
        Some(Value::Object(obj)) => obj,
        Some(_) => return Err(format!("'{key}' must be an object of option id to value.")),
    };
    if obj.len() > 8 {
        return Err(format!("'{key}' holds more than 8 options."));
    }
    let word = |s: &str| {
        !s.is_empty()
            && s.len() <= 40
            && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    let mut out = Vec::new();
    for (id, value) in obj {
        let value = match value {
            Value::String(s) => s.clone(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            _ => {
                return Err(format!("Option '{id}' must be a string, number or boolean."));
            }
        };
        if !word(id) || !word(&value) {
            return Err(format!("Option '{id}' has an unsafe id or value."));
        }
        out.push((id.clone(), value));
    }
    Ok(out)
}

/// Shorten to `max` characters on a character boundary.
pub fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn one_line(s: &str, max: usize) -> String {
    clip(&s.split_whitespace().collect::<Vec<_>>().join(" "), max)
}

/// The tool result shape the Codex dynamic-tool protocol takes.
pub fn reply(text: impl Into<String>) -> Vec<Value> {
    vec![json!({ "type": "inputText", "text": clip(&text.into(), 12_000) })]
}

/// Quote a prompt for an approval card: one block, clipped, clearly delimited.
pub fn quote(s: &str) -> String {
    format!("«{}»", clip(s.trim(), 600))
}

/// A random UUID v4 string without pulling in a crate: std's hasher is seeded
/// per process from the OS, mixed with the clock and a counter.
pub fn uuid() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut bytes = [0u8; 16];
    for half in 0..2 {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        h.write_u128(
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0),
        );
        bytes[half * 8..half * 8 + 8].copy_from_slice(&h.finish().to_le_bytes());
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}
