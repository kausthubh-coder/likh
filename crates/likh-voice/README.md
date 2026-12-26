# likh-voice

Live's voice engine for likh 2.0. It runs a spoken conversation through the user's own Codex sign-in, with no API key, web view or Python. A standalone crate for now; the parent moves it into likh's workspace.

```rust
let (commands, events) = likh_voice::start(tools, instructions)?; // returns at once
// events: Ready, Level(f32), Hearing(String), Transcript { role, text }, Tool { id, name, arguments }, Error(String), Closed
// commands: Stop, Mute(bool), Text(String), ToolResult { id, success, items }
```

## What one session does

1. It finds `codex` from `LIKH_CODEX`, then PATH, then the usual install folders. On Windows it prefers the `codex.exe` inside npm's package over the `.cmd` shim.
2. It runs `codex features list` (once per launch and Codex binary) and then `codex app-server --listen stdio://` in an empty temp folder. On Windows they start with `CREATE_NO_WINDOW`. API-key variables are removed from their environment. Every MCP server in `config.toml` is switched off, along with every feature that reaches beyond the supplied tools (shell, apps, plugins, browser, web search and others), AGENTS.md and web search. stderr is read and discarded.
3. `initialize`, then `account/read`. Only a `chatgpt` account goes on; an API key is refused.
4. `thread/start`: ephemeral, `environments: []`, read-only sandbox, approvals `never`, `dynamicTools` = the supplied tools only.
5. `thread/realtime/start` v3 over WebRTC. str0m uses platform crypto: Apple's on macOS and Windows' own (`wincrypto`) on Windows. Linux gets pure-Rust crypto for CI, which hasn't been compiled yet. Audio is Opus at 48 kHz mono.
6. The picked mic (or the default) opens through cpal at the start, so nothing said while connecting is lost: up to 12 s is kept in memory and sent once the call is up, skipping only silence until it has caught up (`audio::Pace`). Muting or stopping drops it. The speaker opens when the call connects. Both close the moment Stop begins.
7. `item/tool/call` becomes `Event::Tool` with an id of our own (`tool-1`, ...). The JSON-RPC id, whatever its type, stays inside. Any other Codex request (command, file, permission or user-input approval) is refused.

It ends on Stop, a dropped command sender, a dropped event receiver, 30 s without getting to Ready, 2 minutes of quiet (no voice, text, tool or reply), a 30-minute call, or any failure. A tool left unanswered for 90 s is reported to the model as failed. After Stop, Codex has 1.2 s to confirm, then 0.6 s to exit before it is killed. `Closed` is always the last event, and after it no thread, child, socket or device is left.

One thread (`likh-voice`) drives the whole session in a sans-IO loop that sleeps on the UDP socket for at most 20 ms. Two more threads read Codex's stdout and stderr and end when it exits. cpal runs its own device callbacks.

## Test without devices

`LIKH_LIVE_AUDIO=<file.wav>` replaces the mic with that recording, which starts 440 ms after Ready, and plays nothing aloud. `likh_voice::qa::counts()` returns frame counts, server event names, Codex method names and the app-server pid. It holds counts only, never audio or text.

```sh
cargo test                 # unit tests + tests/session.rs: whole sessions against a fake Codex (offline)
cargo clippy --all-targets -- -D warnings
say -o q.wav --data-format=LEI16@24000 "What is the test number? Please check with the tool."
LIKH_LIVE_AUDIO=$PWD/q.wav cargo run --example live_roundtrip               # one real call, uses plan allowance
LIKH_LIVE_AUDIO=$PWD/q.wav cargo run --example live_roundtrip -- --typed-stop
```

## Known gaps

- `Command::Text` reaches Codex (`thread/realtime/appendText`, then the server's `session.context.appended` and `delegation.created`), but in the one live check no reply or tool call followed within 45 s. Typed input is unproven.
- Codex 0.178 sends no speech-started event, so local playback is cut on `input_transcript.added`, `turn.created` and any `*cancel*` or `*interrupt*` event. Over WebRTC the server also stops its own audio.
- Speech recorded while connecting is proven on made-up audio only, not yet on a real mic and call. How soon `Hearing` follows the voice hasn't been measured on a real call either.
- Opus builds from source with CMake (`opusic-sys`), so Windows CI needs CMake.
- The realtime protocol is experimental and pinned to what Codex 0.178.0 accepts.
