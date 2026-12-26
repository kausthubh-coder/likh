//! Signing in to T3 the way T3 documents for outside agents
//! (docs/user/outside-agents.md, docs/internals/environment-auth.md):
//! OAuth 2.1 authorization code with PKCE (S256), a stateless public client
//! registration, and a loopback redirect (RFC 8252). The person approves in
//! T3's own page with a pairing code or their signed-in browser, and picks
//! the access. Likh never sees the pairing code or T3's own secrets.

use crate::error::{Result, T3Error};
use crate::http::Http;
use crate::valid::{self, Origin};
use serde_json::{Value, json};
use std::fmt;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
/// RFC 8252 §7.3: T3 matches loopback redirects on everything but the port.
const REDIRECT_PATH: &str = "/callback";
const REGISTERED_REDIRECT: &str = "http://127.0.0.1/callback";

/// A T3 sign-in Likh can use. The token is kept out of `Debug` and `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct Credential {
    pub(crate) origin: Origin,
    pub(crate) client_id: String,
    pub(crate) access_token: String,
    /// Unix seconds. T3 issues 30 days and has no refresh token.
    pub(crate) expires_at: u64,
    pub(crate) scope: String,
}

impl Credential {
    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    pub fn expires_at_unix(&self) -> u64 {
        self.expires_at
    }

    pub fn is_expired(&self) -> bool {
        now_unix() >= self.expires_at
    }

    /// The person approved more than read-only: starting, steering,
    /// grouping and organizing threads can work.
    pub fn can_operate(&self) -> bool {
        self.scope.split_whitespace().any(|s| s == "orchestration:operate")
    }

    /// The scopes T3 granted, as T3 wrote them.
    pub fn scope(&self) -> &str {
        &self.scope
    }

    pub(crate) fn to_json(&self) -> String {
        json!({
            "v": 1,
            "origin": self.origin.as_str(),
            "clientId": self.client_id,
            "accessToken": self.access_token,
            "expiresAt": self.expires_at,
            "scope": self.scope,
        })
        .to_string()
    }

    pub(crate) fn from_json(text: &str) -> Result<Self> {
        let bad = || T3Error::Store("the saved T3 sign-in is unreadable".into());
        let v: Value = serde_json::from_str(text).map_err(|_| bad())?;
        if v["v"] != 1 {
            return Err(bad());
        }
        let s = |k: &str| v[k].as_str().map(str::to_string).ok_or_else(bad);
        Ok(Credential {
            origin: Origin::parse(&s("origin")?).map_err(|_| bad())?,
            client_id: s("clientId")?,
            access_token: s("accessToken")?,
            expires_at: v["expiresAt"].as_u64().ok_or_else(bad)?,
            scope: s("scope")?,
        })
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credential")
            .field("origin", &self.origin)
            .field("expires_at", &self.expires_at)
            .field("scope", &self.scope)
            .field("access_token", &"<redacted>")
            .finish()
    }
}

pub(crate) fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

struct Metadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: String,
    revocation_endpoint: Option<String>,
}

fn metadata(http: &Http, origin: &Origin) -> Result<Metadata> {
    let reply = http.get(&format!("{}/.well-known/oauth-authorization-server", origin.as_str()))?;
    if reply.status != 200 {
        return Err(T3Error::NotRunning(format!("{origin} has no T3 sign-in (HTTP {})", reply.status)));
    }
    let v: Value =
        serde_json::from_str(&reply.body).map_err(|_| T3Error::Protocol("its sign-in metadata isn't JSON".into()))?;
    let endpoint = |key: &str| -> Result<String> {
        let url = v[key].as_str().ok_or_else(|| T3Error::Protocol(format!("its sign-in metadata has no {key}")))?;
        // The verifier and the token only ever go back to the server we asked.
        if !url.starts_with(&format!("{}/", origin.as_str())) {
            return Err(T3Error::Protocol(format!("its {key} points away from {origin}")));
        }
        Ok(url.to_string())
    };
    let issuer = v["issuer"].as_str().unwrap_or_default().to_string();
    if issuer != origin.as_str() {
        return Err(T3Error::Protocol(format!("the server at {origin} says it is {}", valid::clip(&issuer, 80))));
    }
    let methods = &v["code_challenge_methods_supported"];
    if !methods.as_array().is_some_and(|m| m.iter().any(|x| x == "S256")) {
        return Err(T3Error::Protocol("it doesn't offer PKCE S256".into()));
    }
    Ok(Metadata {
        issuer,
        authorization_endpoint: endpoint("authorization_endpoint")?,
        token_endpoint: endpoint("token_endpoint")?,
        registration_endpoint: endpoint("registration_endpoint")?,
        revocation_endpoint: endpoint("revocation_endpoint").ok(),
    })
}

/// One sign-in in progress. Open [`SignIn::authorize_url`] in the person's
/// browser, then call [`SignIn::finish`]; it waits for T3's redirect on a
/// loopback port only this process listens on.
pub struct SignIn {
    origin: Origin,
    issuer: String,
    token_endpoint: String,
    client_id: String,
    verifier: String,
    state: String,
    redirect_uri: String,
    authorize_url: String,
    listener: TcpListener,
    http: Http,
}

impl fmt::Debug for SignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignIn")
            .field("origin", &self.origin)
            .field("redirect_uri", &self.redirect_uri)
            .finish_non_exhaustive()
    }
}

impl SignIn {
    /// Reads T3's sign-in metadata, registers `client_name` (T3 shows it on
    /// the approval page, marked as self-declared) and opens the loopback
    /// listener. Sends nothing secret.
    pub fn start(origin: &Origin, client_name: &str) -> Result<SignIn> {
        let client_name = valid::line("app name", client_name, 100)?;
        let http = Http::new(HTTP_TIMEOUT);
        let meta = metadata(&http, origin)?;
        let reply = http.post(
            &meta.registration_endpoint,
            &[("accept", "application/json")],
            "application/json",
            &json!({
                "client_name": client_name,
                "redirect_uris": [REGISTERED_REDIRECT],
                "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code"],
                "response_types": ["code"],
            })
            .to_string(),
        )?;
        let registered: Value = serde_json::from_str(&reply.body).unwrap_or(Value::Null);
        let client_id = registered["client_id"]
            .as_str()
            .filter(|_| (200..300).contains(&reply.status))
            .ok_or_else(|| {
                T3Error::SignIn(format!(
                    "T3 wouldn't register Likh ({})",
                    registered["error_description"]
                        .as_str()
                        .map_or_else(|| format!("HTTP {}", reply.status), |d| d.to_string())
                ))
            })?
            .to_string();

        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| T3Error::SignIn(format!("no loopback port for the sign-in ({e})")))?;
        listener.set_nonblocking(true).map_err(|e| T3Error::SignIn(format!("loopback port setup failed ({e})")))?;
        let port =
            listener.local_addr().map_err(|e| T3Error::SignIn(format!("loopback port setup failed ({e})")))?.port();
        let redirect_uri = format!("http://127.0.0.1:{port}{REDIRECT_PATH}");

        let verifier = valid::b64url(&valid::random_bytes::<32>()?);
        let challenge = valid::b64url(ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes()).as_ref());
        let state = valid::b64url(&valid::random_bytes::<24>()?);
        let query = valid::form(&[
            ("response_type", "code"),
            ("client_id", &client_id),
            ("redirect_uri", &redirect_uri),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("state", &state),
            ("resource", &origin.mcp_url()),
        ]);
        Ok(SignIn {
            origin: origin.clone(),
            issuer: meta.issuer,
            token_endpoint: meta.token_endpoint,
            authorize_url: format!("{}?{query}", meta.authorization_endpoint),
            client_id,
            verifier,
            state,
            redirect_uri,
            listener,
            http,
        })
    }

    /// The page to open in the person's browser. It holds no secret: the
    /// PKCE verifier never leaves this process.
    pub fn authorize_url(&self) -> &str {
        &self.authorize_url
    }

    /// Waits up to `timeout` for the browser to come back with T3's answer,
    /// then trades the code (with the PKCE verifier) for a credential.
    /// Requests that aren't this sign-in's (a wrong path, a stale state) get
    /// an error page and the wait goes on.
    pub fn finish(self, timeout: Duration) -> Result<Credential> {
        let deadline = Instant::now() + timeout;
        loop {
            if Instant::now() >= deadline {
                return Err(T3Error::SignIn("no answer from the approval page in time".into()));
            }
            let mut stream = match self.listener.accept() {
                Ok((stream, _)) => stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    // Only while a sign-in is open; never while idle.
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                Err(e) => return Err(T3Error::SignIn(format!("the loopback port failed ({e})"))),
            };
            let Some(target) = request_target(&mut stream) else {
                respond(&mut stream, 400, "That wasn't a sign-in answer.");
                continue;
            };
            let (path, query) = target.split_once('?').unwrap_or((&target, ""));
            if path != REDIRECT_PATH {
                respond(&mut stream, 404, "Not found.");
                continue;
            }
            let params = valid::query_pairs(query);
            let get = |k: &str| params.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
            if get("state") != Some(self.state.as_str()) {
                respond(&mut stream, 400, "This answer belongs to another sign-in. Use the newest one from Likh.");
                continue;
            }
            // RFC 9207: T3 names itself; a different issuer means a mix-up.
            if get("iss").is_some_and(|iss| iss != self.issuer) {
                respond(&mut stream, 400, "This answer came from another server.");
                return Err(T3Error::SignIn("the answer came from another server".into()));
            }
            if let Some(error) = get("error") {
                let message = if error == "access_denied" {
                    "You declined, so Likh isn't connected."
                } else {
                    "T3 couldn't approve this sign-in."
                };
                respond(&mut stream, 200, message);
                return Err(if error == "access_denied" {
                    T3Error::Denied("the sign-in was declined".into())
                } else {
                    T3Error::SignIn(valid::clip(get("error_description").unwrap_or(error), 200))
                });
            }
            let Some(code) = get("code") else {
                respond(&mut stream, 400, "That answer had no code.");
                continue;
            };
            let result = self.exchange(code);
            match &result {
                Ok(_) => respond(&mut stream, 200, "Likh is connected to T3 Code. You can close this tab."),
                Err(e) => respond(&mut stream, 200, &format!("{e}")),
            }
            return result;
        }
    }

    fn exchange(&self, code: &str) -> Result<Credential> {
        let resource = self.origin.mcp_url();
        let reply = self.http.post(
            &self.token_endpoint,
            &[("accept", "application/json")],
            "application/x-www-form-urlencoded",
            &valid::form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", &self.redirect_uri),
                ("client_id", &self.client_id),
                ("code_verifier", &self.verifier),
                ("resource", &resource),
            ]),
        )?;
        let v: Value = serde_json::from_str(&reply.body).unwrap_or(Value::Null);
        if reply.status != 200 {
            return Err(T3Error::SignIn(valid::clip(
                v["error_description"].as_str().unwrap_or("T3 refused the sign-in code"),
                200,
            )));
        }
        let token = v["access_token"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| T3Error::Protocol("its token answer has no access_token".into()))?;
        if !v["token_type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("bearer")) {
            return Err(T3Error::Protocol("its token isn't a bearer token".into()));
        }
        Ok(Credential {
            origin: self.origin.clone(),
            client_id: self.client_id.clone(),
            access_token: token.to_string(),
            expires_at: now_unix() + v["expires_in"].as_u64().unwrap_or(0),
            scope: v["scope"].as_str().unwrap_or_default().to_string(),
        })
    }
}

/// Ends the sign-in on T3's side (RFC 7009 revocation), so it also leaves
/// T3's Settings → Connections. Forget it in your [`crate::TokenStore`] too.
pub fn revoke(credential: &Credential) -> Result<()> {
    let http = Http::new(HTTP_TIMEOUT);
    let meta = metadata(&http, &credential.origin)?;
    let Some(endpoint) = meta.revocation_endpoint else {
        return Err(T3Error::Refused {
            code: "unsupported".into(),
            message: "this T3 can't end a sign-in from outside; revoke Likh in Settings → Connections".into(),
        });
    };
    let reply = http.post(
        &endpoint,
        &[],
        "application/x-www-form-urlencoded",
        &valid::form(&[
            ("token", &credential.access_token),
            ("token_type_hint", "access_token"),
            ("client_id", &credential.client_id),
        ]),
    )?;
    if (200..300).contains(&reply.status) {
        Ok(())
    } else {
        Err(T3Error::Protocol(format!("revoking answered HTTP {}", reply.status)))
    }
}

/// The request target of one HTTP request (`/callback?...`), or None.
fn request_target(stream: &mut TcpStream) -> Option<String> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 || buf.len() > 16 * 1024 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let head = String::from_utf8_lossy(&buf);
    let mut parts = head.lines().next()?.split(' ');
    (parts.next()? == "GET").then_some(())?;
    parts.next().map(str::to_string)
}

fn respond(stream: &mut TcpStream, status: u16, message: &str) {
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let escaped = message.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>Likh</title><body style=\"font:16px system-ui;margin:3em\"><p>{escaped}</p>"
    );
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\ncache-control: no-store\r\nreferrer-policy: no-referrer\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
}
