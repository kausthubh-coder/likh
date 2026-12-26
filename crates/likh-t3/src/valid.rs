//! Checked values. Every string this crate sends to T3 passes through here.

use crate::error::{Result, T3Error};
use base64::Engine;
use ring::rand::{SecureRandom, SystemRandom};
use std::fmt;

const ID_MAX: usize = 128;
pub(crate) const TITLE_MAX: usize = 120;
pub(crate) const MESSAGE_MAX: usize = 20_000;
pub(crate) const REASON_MAX: usize = 2_000;
const GROUP_NAME_MAX: usize = 40;

fn is_id(value: &str) -> bool {
    let mut chars = value.chars();
    value.len() <= ID_MAX
        && chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        // `%`: T3 run ids percent-encode the launch id (`run:thread:mcp%3Alaunch%3A…:ordinal:1`).
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '.' | '-' | '%'))
}

macro_rules! id_type {
    ($name:ident, $what:literal) => {
        #[doc = concat!("A T3 ", $what, " id: `[A-Za-z0-9][A-Za-z0-9_:.%-]{0,127}`, so it can't be a flag, a path or a URL.")]
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $name(String);

        impl $name {
            pub fn parse(value: &str) -> Result<Self> {
                if is_id(value) {
                    Ok(Self(value.to_string()))
                } else {
                    Err(T3Error::Invalid(format!(
                        "That isn't a T3 {} id: {:?}.",
                        $what,
                        clip(value, 40)
                    )))
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id_type!(ThreadId, "thread");
id_type!(ProjectId, "project");
id_type!(RunId, "run");
id_type!(GroupId, "group");

impl GroupId {
    /// A fresh id for a new group (T3 asks for a UUID).
    pub fn new_random() -> Result<Self> {
        Ok(Self(uuid()?))
    }
}

/// A T3 server's origin: `http(s)://host[:port]`, no path. Plain http is
/// accepted only on loopback, the same rule T3's sign-in follows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Origin(String);

impl Origin {
    pub fn parse(value: &str) -> Result<Self> {
        let bad = || T3Error::Invalid(format!("Not a T3 address: {:?}.", clip(value, 80)));
        let trimmed = value.trim().trim_end_matches('/');
        let trimmed = trimmed.strip_suffix("/mcp").unwrap_or(trimmed);
        let (scheme, rest) = trimmed.split_once("://").ok_or_else(bad)?;
        let scheme = scheme.to_ascii_lowercase();
        if rest.is_empty()
            || rest.contains(['/', '?', '#', '@', ' '])
            || !rest.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
        {
            return Err(bad());
        }
        let origin = Origin(format!("{scheme}://{}", rest.to_ascii_lowercase()));
        match scheme.as_str() {
            "https" => Ok(origin),
            "http" if origin.is_loopback() => Ok(origin),
            "http" => {
                Err(T3Error::Invalid("T3 only finishes a sign-in over https or on this computer (localhost).".into()))
            }
            _ => Err(bad()),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn host(&self) -> &str {
        let rest = self.0.split_once("://").map_or("", |(_, r)| r);
        if let Some(v6) = rest.strip_prefix('[') {
            return v6.split(']').next().unwrap_or("");
        }
        rest.split(':').next().unwrap_or("")
    }

    pub fn is_loopback(&self) -> bool {
        matches!(self.host(), "localhost" | "127.0.0.1" | "::1")
    }

    pub(crate) fn mcp_url(&self) -> String {
        format!("{}/mcp", self.0)
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One line of person-written text (a title, a group name, a reason).
pub(crate) fn line(what: &str, value: &str, max: usize) -> Result<String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(T3Error::Invalid(format!("The {what} is empty.")));
    }
    if value.chars().count() > max {
        return Err(T3Error::Invalid(format!("The {what} is longer than {max} characters.")));
    }
    if value.chars().any(char::is_control) {
        return Err(T3Error::Invalid(format!("The {what} must be one line.")));
    }
    Ok(value.to_string())
}

/// A message body: newlines and tabs are fine, other control characters are not.
pub(crate) fn text(what: &str, value: &str, max: usize) -> Result<String> {
    if value.trim().is_empty() {
        return Err(T3Error::Invalid(format!("The {what} is empty.")));
    }
    if value.chars().count() > max {
        return Err(T3Error::Invalid(format!("The {what} is longer than {max} characters.")));
    }
    if value.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
        return Err(T3Error::Invalid(format!("The {what} has control characters.")));
    }
    Ok(value.to_string())
}

pub(crate) fn group_name(value: &str) -> Result<String> {
    line("group name", value, GROUP_NAME_MAX)
}

/// A slug T3 uses for providers, models, option keys and icon names.
pub(crate) fn slug(what: &str, value: &str) -> Result<String> {
    let ok = !value.is_empty()
        && value.len() <= 64
        && value.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'));
    if ok && !value.contains("..") {
        Ok(value.to_string())
    } else {
        Err(T3Error::Invalid(format!("That isn't a valid {what}: {:?}.", clip(value, 40))))
    }
}

/// An RFC 3339 time such as `2026-12-21T09:00:00Z`.
pub(crate) fn timestamp(value: &str) -> Result<String> {
    let b = value.as_bytes();
    let shape = b.len() >= 20
        && b.len() <= 35
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && value.chars().all(|c| c.is_ascii_digit() || matches!(c, '-' | ':' | 'T' | 'Z' | '.' | '+'));
    if shape && (value.ends_with('Z') || value[19..].contains(['+', '-'])) {
        Ok(value.to_string())
    } else {
        Err(T3Error::Invalid(format!(
            "Snooze until needs a time like 2026-12-21T09:00:00Z, not {:?}.",
            clip(value, 40)
        )))
    }
}

pub(crate) fn clip(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max).collect();
    out.push('…');
    out
}

pub(crate) fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| T3Error::Protocol("this computer's random number generator failed".into()))?;
    Ok(buf)
}

pub(crate) fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn uuid() -> Result<String> {
    let mut b = random_bytes::<16>()?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]))
}

/// `application/x-www-form-urlencoded` and query-string encoding.
pub(crate) fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn url_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = value.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 2;
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8(out).ok()
}

pub(crate) fn query_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            Some((url_decode(k)?, url_decode(v)?))
        })
        .collect()
}

pub(crate) fn form(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v))).collect::<Vec<_>>().join("&")
}
