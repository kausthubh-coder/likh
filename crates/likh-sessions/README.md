# likh-sessions

Likh 2.0's tools for coding sessions: T3 Code threads, standalone Codex sessions and standalone Claude Code sessions. It's a library in the likh workspace. Live (`app/src/live/tools.rs`) is its one caller.

## API

```rust
pub struct Sessions;
impl Sessions {
    pub fn new() -> Self;                                   // Programs::detect()
    pub fn with_programs(programs: Programs) -> Self;       // tests, or a parent that knows the paths
    pub fn tools() -> Vec<serde_json::Value>;               // Codex DynamicToolSpec JSON
    pub fn approval(&self, name: &str, args: &Value) -> Result<Option<String>, String>;
    pub fn execute(&mut self, name: &str, args: &Value) -> Result<Vec<Value>, String>; // [{type:"inputText", text}]
    pub fn reset(&mut self);
    pub fn codex_running(&self) -> bool;                    // for idle-cost checks
}
pub struct Programs { pub t3, pub codex, pub claude: Option<PathBuf>, pub t3_mcp_server: Option<String> }
```

The parent calls `approval` before every `execute`:

- `Ok(None)` means the tool is a read, so run it.
- `Ok(Some(text))` is the exact card to show. It names the target (thread id and title, folder, session) and quotes the prompt. Call `execute` with the same name and the same args only after the person approves.
- `Err(text)` means the action can't happen as asked. Say the text.

`execute` refuses a write in these cases:

- it was never approved;
- the approval has already been used;
- the approval is older than 2 minutes;
- the target changed since the card was shown. Each card stores a snapshot of what it showed: the active run id, the open question count, group membership, the model in use, the background pid. `execute` re-reads that state and compares.

`Sessions` is `Send`. Keep one per Live session on one worker thread.

Tool results are compact JSON inside `inputText`, capped at 12,000 characters. Thread reads clip each message to 1,200 characters and return at most 10 messages.

## Tools

| Tool | Kind | Route |
| --- | --- | --- |
| `t3_status` | read | CLI + Codex MCP proxy discovery |
| `t3_projects` | read | MCP proxy |
| `t3_threads` (`project` or `allProjects`) | read | CLI for one project; MCP proxy for all projects |
| `t3_thread_read` | read | CLI `thread show`; MCP proxy if there's no CLI |
| `t3_thread_start` | write | CLI `thread start … -` with the prompt on stdin; MCP `t3_thread_launch` with `clientRequestId` if there's no CLI |
| `t3_thread_send` `queue` / `answer` / `steer` | write | queue: CLI when no question is open, otherwise MCP `mode:"queue"`. answer: CLI, only when exactly one question is open. steer: MCP `mode:"steer"` |
| `t3_thread_configure` | write | CLI `thread configure`; MCP proxy if there's no CLI |
| `t3_thread_group` | write | MCP `t3_thread_group`, once per thread with a shared id. A thread in another group needs `move:true`. Every member is read back, and the previous groups come back for undo |
| `t3_thread_interrupt` | write | MCP `t3_thread_interrupt` with the approved `runId` |
| `t3_thread_organize` | write | MCP `t3_thread_organize` |
| `codex_threads`, `codex_thread_read` | read | app-server `thread/list`, `thread/read`, `thread/turns/list` |
| `codex_start` | write | app-server `thread/start` (`workspace-write`, `approvalPolicy:"never"`) + `turn/start` |
| `codex_send` `start` / `steer`, `codex_interrupt` | write | `turn/start`, `turn/steer` with `expectedTurnId`, `turn/interrupt`. Only on threads this `Sessions` started |
| `claude_sessions` | read | `claude agents --json [--all] [--cwd=…]` |
| `claude_start`, `claude_resume`, `claude_stop` | write | `claude --bg [--name=…] [--resume <id>] -- <prompt>`, `claude stop <id>` |

## How each backend is reached

**T3, CLI route.** This is the installed `t3`. It mints its own short-lived MCP client session for the running server, so Likh needs no sign-in and never touches T3's database, auth files or tokens. The CLI is found in this order:

1. `LIKH_T3_CLI`
2. `t3` on PATH (`t3.exe` on Windows, never `t3.cmd`)
3. `<T3CODE_HOME or ~/.t3>/runtime/versions/<newest complete>/t3[.exe]`. This is the layout T3's own installer uses on both systems.

**T3, MCP route through Codex.** Group, steer, interrupt, organize and listing across projects exist only as T3 MCP tools. The CLI's scoped bearer is not MCP authorization. So Likh calls them through the Codex app-server's `mcpServer/tool/call`, on a T3 MCP server the user connected in Codex. Codex runs T3's OAuth and keeps the credential in its own store. One-time setup by the user:

```sh
t3 mcp url                       # prints this machine's T3 MCP URL
codex mcp add t3 --url <url>
codex mcp login t3               # T3's own OAuth in the browser
```

A Codex config can also list another machine's T3 (the laptop's), and a write there would hit the wrong thread. So a candidate server has to prove it is this machine: its `t3_environment_read` label must equal what the local `t3 environment name` prints. Without a local CLI, the user names the server in `LIKH_T3_MCP_SERVER`. Discovery (`mcpServerStatus/list`) needs no Codex thread. A tool call runs on one ephemeral, read-only, turn-less Codex thread, made the first time a T3 MCP tool is called.

**Codex.** Likh starts `codex app-server` on demand with fixed argv (`app-server`); everything else goes over stdin as JSON-RPC. That's why an npm `codex.cmd` shim is acceptable here as a last resort. Lookup order:

1. `LIKH_CODEX_CLI`
2. PATH
3. `%LOCALAPPDATA%\Programs\OpenAI\Codex\bin\codex.exe`
4. Homebrew, `/Applications/Codex.app`, `~/.local/bin`

Initialize opts out of streaming deltas. One reader thread blocks on stdout, so nothing polls while idle. Codex's server-to-client requests (approvals, questions) get a JSON-RPC refusal, because nobody is there to answer them.

**Claude Code.** Lookup order:

1. `LIKH_CLAUDE_CLI`
2. PATH
3. `~/.local/bin/claude[.exe]`

User text reaches its argv, so batch shims are refused.

## Safety properties (each has a test)

- No shell, ever. Every command is `Command::new(<resolved exe>)` with separate args and `CREATE_NO_WINDOW` on Windows. `.cmd` and `.bat` files never get user text (`proc::run` refuses them).
- Unknown argument keys are rejected. Ids match `[A-Za-z0-9][A-Za-z0-9_:.-]{0,127}`, so an id can't be a flag or a path. Projects are ids or existing absolute paths. Model options are `word=word`.
- Prompts never reach argv for T3 (stdin `-`). For Claude they follow `--`. Titles ride in `--title=<value>`.
- `queue` never silently becomes an answer. If a question arrives after approval, the send is refused.
- Codex writes only touch threads this `Sessions` started. Another process may own any other thread.
- `claude_stop` only stops `kind: background` sessions. `claude_resume` refuses a session that is running.

## Proof

All three test runs used `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0` and `-j 2`.

- `cargo test`: 13 unit tests (argument safety, argv shapes, locator) and 16 end-to-end tests against `fake/`. The fake is one binary that plays `t3`, `codex app-server` and `claude`, depending on its file name. It shares a disposable `state.json` and logs every argv, stdin and JSON-RPC message.
- Mutation check: with the snapshot comparison in `execute` disabled, `a_change_the_caller_did_not_name_still_voids_the_approval` fails.
- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` are clean.
- `LIKH_LIVE_T3_PROJECT=<folder> cargo test --test live -- --ignored --nocapture` runs reads only against the installed programs and prints counts and field names. On the Mac mini (t3 0.1.17-nightly.20261217.6347, codex-cli 0.178.0, Claude Code 2.1.351):
  - all three programs found;
  - t3 listed 4 threads in one project;
  - Codex `thread/list` returned 3 rows;
  - `claude agents --json` listed 6 interactive sessions;
  - `t3_status` correctly reported that no T3 MCP server is connected in Codex.

## Limits

- Group, steer, interrupt, organize and listing across projects need the one-time `codex mcp add` / `codex mcp login`. This Mac's Codex has no T3 server configured, so the MCP route was proven against the fake only, never against real T3. No real thread was started, sent to, grouped, steered or interrupted.
- T3 on Windows: if only the desktop app is installed (no `~/.t3/runtime` CLI), the CLI route is unavailable. Everything then goes through the MCP route with `LIKH_T3_MCP_SERVER` set. Running the desktop app's bundled server JS through Electron-as-node was not attempted.
- Linked environments (the other machine's threads) aren't exposed. The MCP tools take an `environmentId`, but this crate only targets this machine's T3 on purpose.
- A T3 steer has no expected-run precondition on T3's side. Likh checks the run just before sending, which narrows the race but can't close it. Codex `turn/steer` does carry `expectedTurnId`.
- Codex: a thread another process has open can't be written to. Use resume or fork in Codex. Ownership lasts while the app-server lives. `reset()` keeps the app-server while an owned turn runs, and dropping `Sessions` ends it (and that turn).
- Claude Code: interactive terminal sessions are read-only. `claude stop` was called with the full `sessionId` from `agents --json`; its help mentions the short id, and the full id is untested (no background session existed to try it on). `--` before the prompt is standard commander behaviour but wasn't exercised live, because that would have launched a session.
- Live message reads (`t3_thread_read`, `codex_thread_read`) were proven against the fake only. Live checks stayed metadata-only. `thread/turns/list` params come from the installed Codex's generated schema.
- Windows: the code paths compile only on Windows (`CREATE_NO_WINDOW`, `.exe` names, `LOCALAPPDATA`), and the lab that wrote this crate ran on macOS only. Its unit tests pass on Windows; the real-T3 tests run on the Mac (`scripts/verify-live-t3.sh`).
