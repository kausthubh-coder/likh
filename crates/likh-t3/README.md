# likh-t3

A native Rust connection from Likh to the T3 Code server on the same computer. It signs in the way T3 documents for apps it didn't start (MCP over HTTP at `/mcp`, with T3's own OAuth), then gives typed thread operations. These include the ones the `t3 thread` CLI doesn't have: listing across projects, grouping, organizing, steer and interrupt.

It is a crate in the likh workspace, used by `likh-sessions`. Every dependency (`serde_json`, `ureq` 3, `ring`, `base64` 0.23, `keyring` 3) is one likh's app already uses at the same major version. No JavaScript runtime, no Codex in the middle.

## Why this route

T3's docs name one supported way for an outside app to work with threads: `docs/user/outside-agents.md` and `docs/internals/environment-auth.md` in T3's source. An app registers as a public OAuth client, the person approves it in T3's own page, and the app gets a bearer for `/mcp` only.

- The `t3 thread` CLI works by reading the server's secret store in-process and minting a full-access session as the machine's owner. A desktop app can't do that without reading T3's private secrets, which is off the table.
- Pairing tokens (`t3 pair`) and bearer sessions are for T3's own clients and its WebSocket RPC. The docs say an MCP sign-in is rejected everywhere except `/mcp`, and the RPC surface is T3's internal protocol.
- The earlier lab (`likh-sessions-lab`) reached the same MCP tools through Codex's `mcpServer/tool/call`. That needs Codex installed, configured and signed in to T3. This crate makes Likh the MCP client itself, with the same consent step.

## How the sign-in works

1. `locate::local_origin(&t3_home)` reads `origin` from `<T3CODE_HOME or ~/.t3>/userdata/server-runtime.json`, the file the server writes at startup and `t3 thread` reads. It accepts loopback only. On this Mac it gives `http://127.0.0.1:3773`. (`t3 mcp url` here prints the T3 Connect relay address instead, which would send the traffic through the internet.) `locate::origin_from_cli(&t3)` runs `t3 mcp url` when a parent wants that, with `CREATE_NO_WINDOW` on Windows.
2. `SignIn::start(&origin, "Likh")` reads `/.well-known/oauth-authorization-server`. It checks that the issuer is that origin and that every endpoint stays on it. Then it registers Likh (T3 registration is stateless and needs no secret), binds `127.0.0.1:0`, and builds the authorize URL with PKCE S256, a random state, and `resource=<origin>/mcp`.
3. The parent opens `authorize_url()` in the browser. T3 shows its approval page, which names Likh as a self-declared app. The person approves with a pairing code from T3's Settings → Connections (or `t3 auth pairing create`), or in one click from a browser already signed in to T3. The person also picks the access: read only, or a permission-mode ceiling.
4. `finish(timeout)` waits on the loopback port. It ignores wrong paths and stale states, refuses a different `iss` (RFC 9207), and trades the code plus verifier for the token. T3 issues a 30-day bearer with no refresh token.
5. The parent keeps the `Credential` in a `TokenStore`. `KeyringStore` is the OS credential store, the same crate and features likh uses for the Groq key, one entry per origin. It is never a file.
6. `disconnect` revokes the sign-in at T3's `/oauth/mcp/revoke` (this T3 version has it; the October public source doesn't) and forgets it. The person can also revoke Likh in T3's Settings → Connections. Either way the next call gets `T3Error::Expired`, and `connect_saved` then forgets the stored copy.

The token never reaches argv, a URL, a log or an error. `Credential`'s `Debug` prints `<redacted>`, and `ureq` follows no redirects, so a redirect can't carry the bearer to another host.

## API

```rust
// find, sign in, keep
let home = likh_t3::locate::t3_home().ok_or(likh_t3::T3Error::NotSignedIn)?; // no HOME: nothing to find
let origin = likh_t3::locate::local_origin(&home)?;
let sign_in = likh_t3::SignIn::start(&origin, "Likh")?;
open_in_browser(sign_in.authorize_url());              // the parent's own link opener
let credential = sign_in.finish(Duration::from_secs(300))?;
let store = likh_t3::KeyringStore::new("likh-t3");
store.save(&credential)?;
credential.can_operate();                              // false for a read-only grant

// use
let mut t3 = likh_t3::connect_saved(&store, &origin)?; // Err(Expired) forgets it
t3.environment()?;                                      // id, label, version
t3.projects()?;                                         // Vec<Project>
t3.threads(&ThreadQuery::new(ThreadScope::AllProjects))?; // or Project(id); statuses, title filter, limit <= 500
t3.thread(&thread_id, 10)?;                             // ThreadDetail + last 10 messages, oldest first
t3.create_thread(&NewThread::new(project_id, "Title")?)?; // idle: no message, no run
t3.set_group(&thread_id, Some(&group), expected_current_group)?; // or None to ungroup; GroupChange.previous for undo
t3.organize(&thread_id, &Organize::Pin)?;               // Pin, Snooze{until}, Settle, Archive, MarkUnread...; returns the read-back
t3.steer(&thread_id, &expected_run, "message")?;        // SteerOutcome.delivery
t3.interrupt(&thread_id, &expected_run, Some("reason"))?;
likh_t3::disconnect(&store, &origin)?;
```

`T3Client` is blocking and `Send`. Keep one on Likh's worker thread. Dropping it ends the MCP session (`DELETE /mcp`); the sign-in stays.

### Inputs are checked before anything is sent

- Thread, project, run and group ids match `[A-Za-z0-9][A-Za-z0-9_:.-]{0,127}`.
- Titles and group names are one line, at most 120 and 40 characters.
- A message is at most 20,000 characters, with no control characters other than newline and tab.
- Providers, models, option keys, branches and icon names are slugs with no `..` and no leading `-`.
- Colors come from T3's list (`GROUP_COLORS`), and statuses from `STATUSES`.
- A snooze time is RFC 3339.

There is no public raw tool call, so the parent can only ask for these operations.

### Writes re-read the thread first

The parent shows the person an approval card, then calls with what the card showed. If T3's state no longer matches, the call returns `T3Error::Changed` and sends nothing.

- `steer` and `interrupt` take the run id the card named. Another run, or no run, stops them. `interrupt` also passes that run id to T3, so T3 never interrupts a newer run.
- `set_group` takes the group id the card showed (`None` for "in no group"). It takes a thread out of another group first, as T3 requires, then reads the thread back and reports `previous` and `now`.
- `create_thread` sends a `clientRequestId` (`NewThread::request_id`). A retry with the same value returns the same thread; the live test checks this.

### Errors

`T3Error` has one variant per thing the person or parent can act on: `NotRunning`, `NotSignedIn`, `Expired` (connect again), `SignIn`, `Denied`, `Refused { code, message }` (T3's own failure code and words), `Changed`, `Invalid`, `Protocol` and `Store`. `Denied` covers a read-only grant, a mode above the approved ceiling, and Thread groups being off. Every message is safe to show and to log.

## Mapping from likh-sessions-lab

| likh-sessions tool | here |
| --- | --- |
| `t3_projects` | `projects()` |
| `t3_threads` with `allProjects` | `threads(ThreadScope::AllProjects)` |
| `t3_thread_read` | `thread(id, n)` |
| `t3_thread_start` | `create_thread` makes it idle. Sending its first message stays on the CLI route (`t3 thread send`), or add a typed `send` here later |
| `t3_thread_group` | `set_group` |
| `t3_thread_send` with `steer` | `steer` |
| `t3_thread_interrupt` | `interrupt` |
| `t3_thread_organize` | `organize` |

With this crate, the "MCP through Codex" route and its `codex mcp add` / `codex mcp login` setup can go.

## Proof

All runs used `CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0` on the Mac mini with T3 0.1.17-nightly.20261217.6347, the version the installed `t3` launcher runs.

- `cargo test`: 9 unit tests and 8 fixture tests pass. `tests/fixture.rs` is a fake T3 that speaks the same endpoints and JSON. It covers what a disposable server can't show without starting a provider turn: steer and interrupt on a running thread, event-stream answers, a dropped MCP session (reopened once), a revoked token (forgotten), groups turned off, a wrong code or issuer, and `t3 mcp url` output.
- `cargo test --test live_iso -- --ignored`: 1 end-to-end test passes in about 1 s against the real server binary. It runs a disposable instance from `scripts/iso-server.sh`: its own data folder and HOME under `.iso/`, `127.0.0.1:47831`, no browser, `PATH=/usr/bin:/bin` so no provider is found, telemetry off. The test plays the person on T3's approval page (a pairing code minted on that server, then T3's decision endpoint). It checks a declined sign-in and an approved one (scope `orchestration:read orchestration:operate`, about 30 days). Then an idle thread with no run, an idempotent retry, listing across projects and in one project, group, a stale-snapshot refusal, a move between groups, and ungroup. Then pin, unpin, snooze, unsnooze, archive and unarchive, each read back. Steer and interrupt on a run that isn't active are refused, and the thread still has no messages. An unknown thread is T3's refusal. A read-only grant can read but T3 denies `create_thread`. After `disconnect`, both tokens get `Expired`.
- Mutation checks. Turning each guard off makes a test fail: the run check in steer and interrupt, the state check on the loopback, the issuer check, and the group snapshot check (live).
- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` are clean.
- `docs/t3-tools-0.1.17.json` holds the descriptions and input schemas of the nine tools used, from `tools/list` on the disposable server.

## Limits

- **Thread groups is a T3 Labs setting.** `t3_thread_group` doesn't exist for any client while Settings → Labs → Thread groups is off, and `group` fields are missing from listings. The disposable server only had it because the script seeded `{"threadGroupsEnabled":true}` into its own settings. Against a T3 with it off, `set_group` returns `Denied` and names the setting.
- **The person picks the access, not Likh.** OAuth here has no scopes to request. The approval page offers read only, or a ceiling (`approval-required`, `auto-accept-edits`, `auto`, `full-access`). Threads Likh creates inherit the project's modes, capped at that ceiling. Check `credential.can_operate()` and say so when a read-only grant can't write.
- **The first sign-in needs the person.** They need a browser and either a pairing code or a signed-in T3 page. That consent is T3's design. Likh can't skip it, and this crate never automates it; only the live test does, on its own disposable server.
- **30 days, no refresh.** After that, or after a revoke, calls return `Expired` and the person connects again.
- **Steer can race.** T3's `t3_thread_send` takes no expected run. If the run ends between the check and the send, T3 delivers the message as a queued turn. `SteerOutcome::delivery` says which happened. Interrupt has no such race, because it carries the run id.
- **Steer, queue and interrupt on a running turn are proven on a real T3 server with a fake Codex.** `scripts/verify-live-t3.sh` starts a disposable T3 whose Codex is `crates/likh-sessions/fake/codex-app-server.py`, holds a turn open, and steers, queues and interrupts it (`crates/likh-sessions/tests/run_control.rs`). No real provider turn runs.
- **`https` origins are untested.** The local server is plain http on loopback. likh's `ureq` has rustls on, so Tailscale and T3 Connect origins should work, but nothing here tests them.
- **On Windows only the fixture tests ran.** They pass there. The real-T3 test runs on the Mac only, so `CREATE_NO_WINDOW` in `locate.rs`, `%USERPROFILE%\.t3` and the keyring Windows backend have not met a real T3 on Windows.
- **`KeyringStore` was not run here.** On a headless Mac, a keychain write from a test could raise a prompt nobody can click, so the tests use `MemoryStore`. It is the same `keyring` 3 calls likh's Groq key already uses.
- **One machine only.** The MCP tools also take an `environmentId` for linked machines. This crate targets the local server on purpose and never sends one.

## Layout

| File | What it holds |
| --- | --- |
| `src/oauth.rs` | `SignIn`, `Credential`, `revoke` |
| `src/mcp.rs` | MCP Streamable HTTP: initialize, session id, JSON or event-stream answers, tool failures. Crate-private |
| `src/client.rs` | `T3Client` and its typed inputs and results |
| `src/store.rs` | `TokenStore`, `KeyringStore`, `MemoryStore` |
| `src/locate.rs` | `t3_home`, `local_origin`, `origin_from_cli` |
| `src/valid.rs` | ids, `Origin`, text checks, URL encoding, randomness |
| `src/http.rs` | the `ureq` agent |
| `tests/fixture.rs` | the fake T3 |
| `tests/live_iso.rs` | the disposable-server test (`--ignored`) |
| `scripts/iso-server.sh` | starts the disposable server |
