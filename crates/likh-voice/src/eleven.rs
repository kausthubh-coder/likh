//! ElevenLabs Agents as Live's voice: their speech recognition, turn taking
//! and voice, with a Claude model ElevenLabs hosts, and likh's own tools run
//! here as client tools. The person brings an ElevenLabs API key; nothing of
//! a Claude or ChatGPT sign-in is used.
//!
//! Client tools live in the ElevenLabs workspace, not in the conversation, so
//! before a call likh makes sure its agent ("likh Live") and one workspace
//! tool per likh tool match what this session passes in. What it made is
//! remembered in a small JSON file (ids and hashes, never the key), so a call
//! with the same tools and instructions makes one request: the signed URL.

use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

const API: &str = "https://api.elevenlabs.io";
/// Workspace tools and the agent carry this, so likh only ever edits its own.
const TAG: &str = "likh-live";
const HTTP_LIMIT: Duration = Duration::from_secs(15);
/// The longest a tool call may take; likh answers or times out first (90 s).
const TOOL_TIMEOUT_SECS: u64 = 100;
pub(crate) const DEFAULT_LLM: &str = "claude-sonnet-5-5";

/// What a session needs to call ElevenLabs.
#[derive(Clone)]
pub struct ElevenLabs {
    /// An ElevenLabs API key with Agents read and write access.
    pub api_key: String,
    /// Where likh remembers its agent and tool ids, e.g. `<config>/elevenlabs.json`.
    pub state: PathBuf,
    /// An ElevenLabs `llm` id. `None` is Claude Sonnet 5.5.
    pub llm: Option<String>,
    /// An ElevenLabs voice id. `None` keeps the agent's default voice.
    pub voice_id: Option<String>,
    /// Tests only: connect here (ws://) instead of asking ElevenLabs.
    #[doc(hidden)]
    pub endpoint: Option<String>,
}

impl std::fmt::Debug for ElevenLabs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ElevenLabs").field("state", &self.state).field("llm", &self.llm).finish_non_exhaustive()
    }
}

/// FNV-1a, so a hash written today still matches after a Rust update.
fn hash(text: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// One JSON schema node, cut down to what ElevenLabs accepts: type,
/// description, properties, required, items and string enums. Every node gets
/// a description, because ElevenLabs reads it as "the model fills this in".
pub(crate) fn schema(node: &Value, name: &str) -> Value {
    let kind = node["type"]
        .as_str()
        .filter(|kind| matches!(*kind, "object" | "array" | "string" | "number" | "integer" | "boolean"))
        .unwrap_or("string");
    let mut out = Map::new();
    out.insert("type".into(), json!(kind));
    let description = node["description"].as_str().map(str::trim).filter(|d| !d.is_empty()).unwrap_or(name);
    out.insert("description".into(), json!(description));
    match kind {
        "object" => {
            let mut properties = Map::new();
            if let Some(map) = node["properties"].as_object() {
                for (key, value) in map {
                    properties.insert(key.clone(), schema(value, key));
                }
            }
            let required: Vec<Value> = node["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|r| r.as_str().is_some_and(|r| properties.contains_key(r)))
                .cloned()
                .collect();
            out.insert("properties".into(), Value::Object(properties));
            out.insert("required".into(), Value::Array(required));
        }
        "array" => {
            let items = if node["items"].is_object() {
                schema(&node["items"], "item")
            } else {
                json!({"type": "string", "description": "item"})
            };
            out.insert("items".into(), items);
        }
        "string" => {
            let options: Vec<Value> =
                node["enum"].as_array().into_iter().flatten().filter(|v| v.is_string()).cloned().collect();
            if !options.is_empty() {
                out.insert("enum".into(), Value::Array(options));
            }
        }
        _ => {}
    }
    Value::Object(out)
}

/// A likh tool spec (`{type, name, description, inputSchema}`) as an
/// ElevenLabs client tool that waits for likh's answer.
pub(crate) fn client_tool(spec: &Value) -> Value {
    let name = spec["name"].as_str().unwrap_or_default();
    let mut parameters = schema(&spec["inputSchema"], name);
    // The top level is the tool itself; its description is the tool's.
    if let Some(map) = parameters.as_object_mut() {
        map.remove("description");
    }
    json!({
        "type": "client",
        "name": name,
        "description": spec["description"],
        "parameters": parameters,
        "expects_response": true,
        "response_timeout_secs": TOOL_TIMEOUT_SECS,
    })
}

/// The agent: Claude through ElevenLabs, the prompt, the tools, 16 kHz PCM
/// both ways, and only the events the session reads.
pub(crate) fn agent_config(instructions: &str, llm: &str, tool_ids: &[String], voice_id: Option<&str>) -> Value {
    let mut tts = json!({ "agent_output_audio_format": "pcm_16000" });
    if let Some(voice) = voice_id {
        tts["voice_id"] = json!(voice);
    }
    json!({
        "name": "likh Live",
        "tags": [TAG],
        "conversation_config": {
            "agent": {
                "first_message": "",
                "language": "en",
                "prompt": { "prompt": instructions, "llm": llm, "tool_ids": tool_ids, "temperature": 0 },
            },
            "tts": tts,
            "asr": { "user_input_audio_format": "pcm_16000" },
            "turn": { "turn_eagerness": "normal" },
            "conversation": {
                "max_duration_seconds": 1800,
                "client_events": [
                    "conversation_initiation_metadata", "audio", "interruption", "user_transcript",
                    "agent_response", "agent_response_correction", "client_tool_call", "ping", "vad_score"
                ],
            },
        },
        "platform_settings": { "auth": { "enable_auth": true } },
    })
}

/// Ids and hashes from earlier calls. Never the key.
#[derive(Default)]
struct Remembered(Value);

impl Remembered {
    fn load(path: &Path) -> Remembered {
        let value = std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok());
        Remembered(value.filter(Value::is_object).unwrap_or_else(|| json!({})))
    }
    fn save(&self, path: &Path) {
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let _ = std::fs::write(path, self.0.to_string());
    }
}

struct Api {
    agent: ureq::Agent,
    key: String,
}

/// An HTTP failure in words, without the key or the response body.
fn failed(what: &str, error: &ureq::Error) -> String {
    match error {
        ureq::Error::StatusCode(401) => "ElevenLabs didn't accept the API key. Check it in Live settings.".into(),
        ureq::Error::StatusCode(403) => {
            format!("The ElevenLabs key isn't allowed to {what}. Give it Agents read and write access.")
        }
        ureq::Error::StatusCode(429) => "ElevenLabs is busy or the plan's limit is reached. Try again shortly.".into(),
        ureq::Error::StatusCode(code) => format!("ElevenLabs couldn't {what} (HTTP {code})."),
        _ => format!("Couldn't reach ElevenLabs to {what}. Check your connection."),
    }
}

impl Api {
    fn new(key: &str) -> Api {
        let agent = ureq::Agent::config_builder().timeout_global(Some(HTTP_LIMIT)).build().into();
        Api { agent, key: key.trim().to_owned() }
    }
    fn send(&self, method: &str, path: &str, body: Option<&Value>, what: &str) -> Result<Value, ureq::Error> {
        let url = format!("{API}{path}");
        let mut response = match (method, body) {
            ("GET", _) => self.agent.get(&url).header("xi-api-key", &self.key).call()?,
            ("PATCH", Some(body)) => self.agent.patch(&url).header("xi-api-key", &self.key).send_json(body)?,
            (_, Some(body)) => self.agent.post(&url).header("xi-api-key", &self.key).send_json(body)?,
            _ => return Err(ureq::Error::BadUri(what.into())),
        };
        Ok(response.body_mut().read_json::<Value>().unwrap_or(Value::Null))
    }
}

/// Makes the workspace match `tools` and `instructions`, then returns a signed
/// WebSocket URL for one conversation (valid 15 minutes, used at once).
/// `cancelled` is checked between requests so Stop is heard during setup.
pub(crate) fn prepare(
    eleven: &ElevenLabs,
    tools: &[Value],
    instructions: &str,
    cancelled: &mut dyn FnMut() -> bool,
) -> Result<String, String> {
    if let Some(endpoint) = &eleven.endpoint {
        return Ok(endpoint.clone());
    }
    if eleven.api_key.trim().is_empty() {
        return Err("Live needs an ElevenLabs API key. Add one in Live settings.".into());
    }
    let api = Api::new(&eleven.api_key);
    let mut memory = Remembered::load(&eleven.state);
    // A different key may be a different workspace: start over.
    let key_hash = hash(eleven.api_key.trim());
    if memory.0["key"] != json!(key_hash) {
        memory = Remembered(json!({ "key": key_hash }));
    }

    let mut tool_ids = Vec::new();
    for spec in tools {
        if cancelled() {
            return Err(String::new());
        }
        let name = spec["name"].as_str().unwrap_or_default();
        let config = client_tool(spec);
        let wanted = hash(&config.to_string());
        let known = &memory.0["tools"][name];
        let id = match known["id"].as_str() {
            Some(id) if known["hash"] == json!(wanted) => id.to_owned(),
            Some(id) => {
                let body = json!({ "tool_config": config });
                match api.send("PATCH", &format!("/v1/convai/tools/{id}"), Some(&body), "update a tool") {
                    Ok(_) => id.to_owned(),
                    Err(ureq::Error::StatusCode(404)) => create_tool(&api, &config)?,
                    Err(error) => return Err(failed("update a tool", &error)),
                }
            }
            None => create_tool(&api, &config)?,
        };
        memory.0["tools"][name] = json!({ "id": id, "hash": wanted });
        memory.save(&eleven.state);
        tool_ids.push(id);
    }

    if cancelled() {
        return Err(String::new());
    }
    let llm = eleven.llm.as_deref().filter(|l| !l.trim().is_empty()).unwrap_or(DEFAULT_LLM);
    let config = agent_config(instructions, llm, &tool_ids, eleven.voice_id.as_deref());
    let wanted = hash(&config.to_string());
    let agent_id = match memory.0["agent"]["id"].as_str() {
        Some(id) if memory.0["agent"]["hash"] == json!(wanted) => id.to_owned(),
        Some(id) => match api.send("PATCH", &format!("/v1/convai/agents/{id}"), Some(&config), "update the agent") {
            Ok(_) => id.to_owned(),
            Err(ureq::Error::StatusCode(404)) => create_agent(&api, &config)?,
            Err(error) => return Err(failed("update the agent", &error)),
        },
        None => create_agent(&api, &config)?,
    };
    memory.0["agent"] = json!({ "id": agent_id, "hash": wanted });
    memory.save(&eleven.state);

    if cancelled() {
        return Err(String::new());
    }
    let signed = api
        .send("GET", &format!("/v1/convai/conversation/get-signed-url?agent_id={agent_id}"), None, "start a call")
        .map_err(|error| failed("start a call", &error))?;
    let url = signed["signed_url"].as_str().ok_or("ElevenLabs didn't return a call address.")?;
    if !url.starts_with("wss://") {
        return Err("ElevenLabs returned a call address Live won't use.".into());
    }
    Ok(url.to_owned())
}

fn create_tool(api: &Api, config: &Value) -> Result<String, String> {
    let made = api
        .send("POST", "/v1/convai/tools", Some(&json!({ "tool_config": config })), "add a tool")
        .map_err(|error| failed("add a tool", &error))?;
    made["id"].as_str().map(str::to_owned).ok_or_else(|| "ElevenLabs made a tool without an id.".into())
}

fn create_agent(api: &Api, config: &Value) -> Result<String, String> {
    let made = api
        .send("POST", "/v1/convai/agents/create", Some(config), "make the likh Live agent")
        .map_err(|error| failed("make the likh Live agent", &error))?;
    made["agent_id"].as_str().map(str::to_owned).ok_or_else(|| "ElevenLabs made an agent without an id.".into())
}

/// likh's content items as the one string ElevenLabs takes. Pictures can't go
/// through a client tool result, so the model is told one was taken.
pub(crate) fn result_text(items: &[Value]) -> String {
    let mut parts = Vec::new();
    for item in items {
        match item["type"].as_str() {
            Some("inputText") => parts.push(item["text"].as_str().unwrap_or_default().to_owned()),
            Some("inputImage") => parts.push(
                "(A picture was taken, but this voice can't see pictures. Use desktop_observe to read the window.)"
                    .to_owned(),
            ),
            _ => {}
        }
    }
    let text = parts.join("\n");
    if text.trim().is_empty() { "Done.".into() } else { text }
}

/// `pcm_16000` and the like: the sample rate, or None for a format Live can't play.
pub(crate) fn pcm_rate(format: &str) -> Option<u32> {
    format.strip_prefix("pcm_")?.parse().ok().filter(|rate| (8_000..=48_000).contains(rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_spec_becomes_a_client_tool_with_a_description_on_every_field() {
        let spec = json!({
            "type": "function", "name": "show", "description": "Draw.",
            "inputSchema": {
                "type": "object", "additionalProperties": false, "required": ["action", "gone"],
                "properties": {
                    "action": {"type": "string", "enum": ["draw", "clear"]},
                    "x": {"type": "number", "minimum": 0},
                    "points": {"type": "array", "maxItems": 3, "items": {"type": "array", "items": {"type": "number"}}},
                    "marks": {"type": "array", "items": {"type": "object", "properties": {"kind": {"type": "string", "description": "What."}}, "required": ["kind"]}},
                    "any": {"anyOf": [{"type": "string"}, {"type": "number"}]}
                }
            }
        });
        let tool = client_tool(&spec);
        assert_eq!(tool["type"], "client");
        assert_eq!(tool["expects_response"], true);
        let p = &tool["parameters"];
        assert_eq!(p["type"], "object");
        assert!(p.get("description").is_none());
        assert!(p.get("additionalProperties").is_none());
        assert_eq!(p["required"], json!(["action"]));
        assert_eq!(p["properties"]["action"]["enum"], json!(["draw", "clear"]));
        assert_eq!(p["properties"]["action"]["description"], "action");
        assert!(p["properties"]["x"].get("minimum").is_none());
        assert_eq!(p["properties"]["points"]["items"]["items"]["type"], "number");
        assert_eq!(p["properties"]["points"]["items"]["items"]["description"], "item");
        assert_eq!(p["properties"]["marks"]["items"]["properties"]["kind"]["description"], "What.");
        assert_eq!(p["properties"]["any"]["type"], "string");
    }

    #[test]
    fn every_live_shaped_schema_node_has_type_and_description() {
        fn check(node: &Value) {
            assert!(node["type"].is_string() && node["description"].is_string(), "{node}");
            if let Some(map) = node["properties"].as_object() {
                map.values().for_each(check);
            }
            if node["items"].is_object() {
                check(&node["items"]);
            }
        }
        let spec = json!({"type": "object", "properties": {"a": {"type": "object", "properties": {"b": {}}}}});
        check(&schema(&spec, "root"));
    }

    #[test]
    fn results_are_one_string_and_pictures_are_named_not_sent() {
        let items = vec![
            json!({"type": "inputText", "text": "Pressed Send."}),
            json!({"type": "inputImage", "imageUrl": "data:image/jpeg;base64,AAAA"}),
        ];
        let text = result_text(&items);
        assert!(text.starts_with("Pressed Send.\n"));
        assert!(!text.contains("base64"));
        assert_eq!(result_text(&[]), "Done.");
    }

    #[test]
    fn audio_formats_and_hashes() {
        assert_eq!(pcm_rate("pcm_16000"), Some(16_000));
        assert_eq!(pcm_rate("pcm_44100"), Some(44_100));
        assert_eq!(pcm_rate("ulaw_8000"), None);
        assert_eq!(hash("a"), hash("a"));
        assert_ne!(hash("a"), hash("b"));
        assert_eq!(hash(""), "cbf29ce484222325");
    }

    #[test]
    fn the_agent_uses_claude_and_16k_pcm_and_only_its_tools() {
        let config = agent_config("Be brief.", DEFAULT_LLM, &["t1".into()], None);
        let c = &config["conversation_config"];
        assert_eq!(c["agent"]["prompt"]["llm"], "claude-sonnet-5-5");
        assert_eq!(c["agent"]["prompt"]["tool_ids"], json!(["t1"]));
        assert_eq!(c["tts"]["agent_output_audio_format"], "pcm_16000");
        assert_eq!(c["asr"]["user_input_audio_format"], "pcm_16000");
        assert!(c["tts"].get("voice_id").is_none());
        assert_eq!(config["platform_settings"]["auth"]["enable_auth"], true);
    }
}
