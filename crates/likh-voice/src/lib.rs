//! likh Live's voice engine: a spoken conversation through the user's own
//! Codex sign-in, with no API key and no web view.
//!
//! [`start`] returns at once. One `likh-voice` thread then runs the whole
//! session: it starts the installed `codex app-server` over stdio, checks the
//! account is a ChatGPT sign-in, opens an ephemeral thread whose only tools are
//! the ones passed here, and carries the audio over WebRTC (str0m, Opus) between
//! the default mic and speaker (cpal). Every session ends with exactly one
//! [`Event::Closed`], after which nothing of it is left running: no mic, no
//! child process, no thread.
//!
//! `LIKH_LIVE_AUDIO=<file.wav>` swaps the devices for that recording, played
//! once the session is ready; nothing is played aloud.
//! `LIKH_CODEX=<path>` picks the Codex binary (otherwise PATH and the usual
//! install folders).

mod audio;
mod codex;
mod eleven;
mod eleven_session;
mod media;
pub mod qa;
mod session;
mod ws;

pub use eleven::ElevenLabs;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::mpsc::{self, Receiver, Sender};

/// What the app tells a running session.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// End the call. Answers with [`Event::Closed`] within about two seconds,
    /// even when the network or Codex stalls.
    Stop,
    /// Send silence instead of the mic while true. The call stays open.
    Mute(bool),
    /// A typed message from the user, as if spoken.
    Text(String),
    /// The answer to an [`Event::Tool`] with the same `id`. `items` are Codex's
    /// content items, e.g. `{"type":"inputText","text":"..."}`.
    ToolResult { id: String, success: bool, items: Vec<Value> },
}

/// What a session tells the app. [`Event::Closed`] is always the last one.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The call is connected and listening.
    Ready,
    /// The mic's loudness, 0.0 (silent or muted) to 1.0, about 25 times a second.
    Level(f32),
    /// More of what the user is saying, while they say it. The finished line
    /// follows as a [`Event::Transcript`].
    Hearing(String),
    /// A finished line of the conversation; `role` is `user` or `assistant`.
    Transcript { role: String, text: String },
    /// The model asks the app to run one of its tools. Answer with
    /// [`Command::ToolResult`] and the same `id`; after 90 seconds the model is
    /// told the tool failed.
    Tool { id: String, name: String, arguments: Value },
    /// Something went wrong, in words a person can read. Never holds a token.
    Error(String),
    /// The session is over and everything it opened is closed.
    Closed,
}

/// Most tools one session takes, to keep the model's choices narrow.
const MAX_TOOLS: usize = 32;

/// Starts a Live session and returns at once; progress arrives as [`Event`]s.
///
/// `tools` are Codex dynamic tool specs:
/// `{"type":"function","name":"...","description":"...","inputSchema":{...}}`.
/// They are the only tools the session's Codex thread has. `instructions` tell
/// the voice model what it is for.
pub fn start(tools: Vec<Value>, instructions: String) -> Result<(Sender<Command>, Receiver<Event>), String> {
    start_with_mic(tools, instructions, None, None)
}

/// Use the same input selected for dictation. Never silently switch to another mic.
/// `model` does the call's work (the voice is always GPT Live); None is the one
/// picked in Codex, and so is a model this sign-in doesn't have.
pub fn start_with_mic(
    tools: Vec<Value>,
    instructions: String,
    microphone: Option<String>,
    model: Option<&'static str>,
) -> Result<(Sender<Command>, Receiver<Event>), String> {
    let names = check_tools(&tools)?;
    // Before the thread starts, so a caller never reads the last session's counts.
    qa::publish(&qa::Counts::default());
    let (command_tx, command_rx) = mpsc::channel();
    let (event_tx, event_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("likh-voice".into())
        .spawn(move || {
            session::run(session::Setup { tools, names, instructions, microphone, model }, command_rx, event_tx)
        })
        .map_err(|error| format!("Live couldn't start a thread: {error}"))?;
    Ok((command_tx, event_rx))
}

/// Starts a Live session through ElevenLabs Agents instead of Codex: the
/// same commands, events and tools, with ElevenLabs' voice and a Claude model
/// it hosts. Pictures in tool results can't reach that model; it is told so.
pub fn start_elevenlabs(
    tools: Vec<Value>,
    instructions: String,
    microphone: Option<String>,
    elevenlabs: ElevenLabs,
) -> Result<(Sender<Command>, Receiver<Event>), String> {
    let names = check_tools(&tools)?;
    qa::publish(&qa::Counts::default());
    let (command_tx, command_rx) = mpsc::channel();
    let (event_tx, event_rx) = mpsc::channel();
    let setup = eleven_session::Setup { tools, names, instructions, microphone, eleven: elevenlabs, recording: None };
    std::thread::Builder::new()
        .name("likh-voice".into())
        .spawn(move || eleven_session::run(setup, command_rx, event_tx))
        .map_err(|error| format!("Live couldn't start a thread: {error}"))?;
    Ok((command_tx, event_rx))
}

/// Refuses anything but plain function tools with usable names, so a bad spec
/// fails here instead of deep inside Codex.
fn check_tools(tools: &[Value]) -> Result<HashSet<String>, String> {
    if tools.len() > MAX_TOOLS {
        return Err(format!("Live takes at most {MAX_TOOLS} tools, not {}.", tools.len()));
    }
    let mut names = HashSet::new();
    for tool in tools {
        let name = tool["name"].as_str().unwrap_or("");
        if tool["type"] != "function" {
            return Err(format!("Tool \"{name}\" must have \"type\": \"function\"."));
        }
        let usable =
            (1..=64).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !usable {
            return Err(format!("Tool name \"{name}\" must be 1 to 64 letters, digits, _ or -."));
        }
        if !tool["description"].is_string() {
            return Err(format!("Tool \"{name}\" needs a description."));
        }
        if !tool["inputSchema"].is_object() {
            return Err(format!("Tool \"{name}\" needs an inputSchema object."));
        }
        if !names.insert(name.to_owned()) {
            return Err(format!("Tool \"{name}\" is listed twice."));
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests;
