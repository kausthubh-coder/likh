//! MCP over Streamable HTTP (protocol 2025-06-18), as T3's `/mcp` speaks it:
//! `initialize`, then `tools/call` with the `mcp-session-id` T3 hands back.
//! Crate-private on purpose: callers get typed operations, never a raw tool call.

use crate::error::{Result, T3Error};
use crate::http::{Http, Reply};
use crate::oauth::Credential;
use crate::valid;
use serde_json::{Value, json};
use std::time::Duration;

const PROTOCOL: &str = "2025-06-18";
const TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) struct Mcp {
    http: Http,
    endpoint: String,
    authorization: String,
    session: Option<String>,
    next_id: u64,
}

impl Mcp {
    pub fn new(credential: &Credential) -> Self {
        Mcp {
            http: Http::new(TIMEOUT),
            endpoint: credential.origin().mcp_url(),
            authorization: format!("Bearer {}", credential.access_token),
            session: None,
            next_id: 1,
        }
    }

    /// Calls one T3 tool and returns its structured result. A tool failure
    /// becomes [`T3Error::Denied`] or [`T3Error::Refused`] with T3's own words.
    pub fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value> {
        let result = self.request("tools/call", json!({ "name": name, "arguments": arguments }))?;
        if result["isError"] == true {
            return Err(tool_failure(name, &result));
        }
        if let Some(structured) = result.get("structuredContent").filter(|v| !v.is_null()) {
            return Ok(structured.clone());
        }
        let text = first_text(&result);
        Ok(serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string())))
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.ensure_session()?;
        match self.send(method, params.clone()) {
            // T3 forgot the session (restart, or it timed out): start a new one, once.
            Err(SendError::SessionGone) => {
                self.session = None;
                self.ensure_session()?;
                self.send(method, params).map_err(SendError::into_error)
            }
            other => other.map_err(SendError::into_error),
        }
    }

    fn ensure_session(&mut self) -> Result<()> {
        if self.session.is_some() {
            return Ok(());
        }
        let init = json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": { "name": "likh", "version": env!("CARGO_PKG_VERSION") },
        });
        let id = self.take_id();
        let reply = self.post(&json!({ "jsonrpc": "2.0", "id": id, "method": "initialize", "params": init }))?;
        check_status(&reply).map_err(SendError::into_error)?;
        let message = response_for(&reply, id)?;
        if let Some(error) = message.get("error") {
            return Err(T3Error::Protocol(format!(
                "initialize failed: {}",
                valid::clip(error["message"].as_str().unwrap_or(""), 200)
            )));
        }
        let version = message["result"]["protocolVersion"].as_str().unwrap_or("");
        if version.is_empty() {
            return Err(T3Error::Protocol("initialize named no protocol version".into()));
        }
        self.session = reply.session.clone();
        let note = self.post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))?;
        check_status(&note).map_err(SendError::into_error)?;
        Ok(())
    }

    fn send(&mut self, method: &str, params: Value) -> std::result::Result<Value, SendError> {
        let id = self.take_id();
        let reply = self
            .post(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .map_err(SendError::Other)?;
        if reply.status == 404 && self.session.is_some() {
            return Err(SendError::SessionGone);
        }
        check_status(&reply)?;
        let message = response_for(&reply, id).map_err(SendError::Other)?;
        if let Some(error) = message.get("error") {
            let text = valid::clip(error["message"].as_str().unwrap_or(""), 300);
            // -32602 "Tool 'x' not found": T3 hides a tool the person turned off.
            return Err(SendError::Other(if text.contains("not found") {
                T3Error::Refused { code: "tool_unavailable".into(), message: text }
            } else {
                T3Error::Protocol(text)
            }));
        }
        Ok(message["result"].clone())
    }

    fn take_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn post(&self, body: &Value) -> Result<Reply> {
        let mut headers =
            vec![("authorization", self.authorization.as_str()), ("accept", "application/json, text/event-stream")];
        if let Some(session) = &self.session {
            headers.push(("mcp-session-id", session.as_str()));
            headers.push(("mcp-protocol-version", PROTOCOL));
        }
        self.http.post(&self.endpoint, &headers, "application/json", &body.to_string())
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        // Ends the MCP session on T3's side. The sign-in itself stays.
        if let Some(session) = self.session.take() {
            let _ = self.http.delete(
                &self.endpoint,
                &[
                    ("authorization", self.authorization.as_str()),
                    ("mcp-session-id", session.as_str()),
                    ("mcp-protocol-version", PROTOCOL),
                ],
            );
        }
    }
}

enum SendError {
    SessionGone,
    Other(T3Error),
}

impl SendError {
    fn into_error(self) -> T3Error {
        match self {
            SendError::SessionGone => T3Error::Protocol("T3 dropped the MCP session twice".into()),
            SendError::Other(e) => e,
        }
    }
}

fn check_status(reply: &Reply) -> std::result::Result<(), SendError> {
    match reply.status {
        200..=299 => Ok(()),
        401 => Err(SendError::Other(T3Error::Expired)),
        403 => Err(SendError::Other(T3Error::Denied("this sign-in may not use T3's MCP tools here".into()))),
        status => Err(SendError::Other(T3Error::Protocol(format!("/mcp answered HTTP {status}")))),
    }
}

/// The JSON-RPC response with `id`, from a JSON body or an SSE stream.
fn response_for(reply: &Reply, id: u64) -> Result<Value> {
    let matches = |v: &Value| v["id"].as_u64() == Some(id);
    if reply.content_type.starts_with("text/event-stream") {
        let mut data = String::new();
        for line in reply.body.lines().chain(std::iter::once("")) {
            if let Some(rest) = line.strip_prefix("data:") {
                data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
                data.push('\n');
            } else if line.is_empty() && !data.is_empty() {
                if let Ok(v) = serde_json::from_str::<Value>(&data)
                    && matches(&v)
                {
                    return Ok(v);
                }
                data.clear();
            }
        }
        return Err(T3Error::Protocol("the event stream ended without an answer".into()));
    }
    let v: Value = serde_json::from_str(&reply.body)
        .map_err(|_| T3Error::Protocol("/mcp answered something other than JSON".into()))?;
    let found = match &v {
        Value::Array(batch) => batch.iter().find(|m| matches(m)).cloned(),
        single if matches(single) => Some(single.clone()),
        _ => None,
    };
    found.ok_or_else(|| T3Error::Protocol("/mcp answered another request".into()))
}

fn first_text(result: &Value) -> &str {
    result["content"].as_array().and_then(|c| c.iter().find_map(|i| i["text"].as_str())).unwrap_or("")
}

fn tool_failure(tool: &str, result: &Value) -> T3Error {
    let text = first_text(result);
    let parsed: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let code = parsed["code"].as_str().unwrap_or("failed").to_string();
    let message =
        valid::clip(parsed["message"].as_str().unwrap_or(if text.is_empty() { "the tool failed" } else { text }), 400);
    match code.as_str() {
        "capability_denied" | "runtime_mode_escalation_denied" | "interaction_mode_escalation_denied" => {
            T3Error::Denied(message)
        }
        _ => T3Error::Refused { code, message: format!("{tool}: {message}") },
    }
}
