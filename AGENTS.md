# likh

Native dictation and Live for Windows and macOS (macOS in alpha). Hold Ctrl+Space, talk, let go, and the text pastes at the cursor, transcribed through the user's ChatGPT plan via Codex's sign-in. Tap Ctrl+Shift+Space for Live: a voice conversation that manages coding sessions, uses the app in front and draws on the screen. Users care most that it is instant, reliable, and costs nothing to leave running 24/7. Stack: Rust + iced 0.14 (software renderer, no web view) in `app/`, Live's engines in `crates/`, and a Next.js landing page in `site/`. Run with bun, deployed on Vercel.

## Words we use

- **you**: the agent reading this file.
- **me**: the developer you are working for.
- **user**: the person who uses likh. Not me.
- **pill**: the small solid capsule at the bottom of the screen during a dictation. It never takes focus.
- **dictation**: one hold (or hands-free session) from key-down to paste.
- **Codex sign-in**: `~/.codex/auth.json`, written by Codex. We only ever read it.
- **Live**: one voice call, from a tap on the Live shortcut (Ctrl+Shift+Space) to its end. The shortcut decides: the dictation shortcut only ever types, the Live shortcut only ever talks. In settings and `hotkey/` the Live shortcut is still `action_key`, the slot it took over.
- **action**: a command file from before Live (`actions/`). No shortcut reaches one now; only `likh ctl action-start` does.
- **transcriber** (or **engine**): whatever turns audio into text. The user picks one: ChatGPT through Codex's `/backend-api/transcribe` (the default), or Groq's Whisper with their own free key.

## Map

| Where | What lives there |
|---|---|
| `app/src/<feature>/` | one feature: `mod.rs` with its logic and UI, `tests.rs` beside it |
| `app/src/live/` | one Live call: `mod.rs` starts and ends it and keeps one tool call at a time (queue, approval on the pill, a choice card's answer, the lock screen ending it); `instant.rs` is what runs the moment it's said, without the model; `tools.rs` is the worker thread that owns the OS handles and routes each tool to `likh-sessions` or `likh-desktop`, and the rules the voice model is given |
| `app/src/pill/live/` | what Live draws: the pill's states (`badge.rs`), marks, cards and charts (`board.rs`, `paint.rs`), the pointer that glides to each control Live uses (`pointer.rs`), 3D models (`model.rs`, `mesh.rs`). Typed objects only; nothing the model sends runs as code |
| `crates/likh-voice/` | the call itself: `codex app-server` over stdio on the user's sign-in, WebRTC (str0m, Opus), the mic and speaker (cpal). `LIKH_LIVE_AUDIO=<wav>` stands in for both devices; `LIKH_CODEX=<path>` picks the Codex binary |
| `crates/likh-echo/` | takes the speaker's reply out of the mic so a call through speakers stays two-way. std only; its README has the design, the numbers and what real devices haven't proven |
| `crates/likh-sessions/`, `crates/likh-t3/` | Live's tools for T3 Code, standalone Codex and Claude Code sessions, each write gated by an approval for that exact call; `likh-t3` is the signed-in connection to the local T3 server (MCP over HTTP, the token in the OS credential store) |
| `crates/likh-desktop/` | Live's tools for apps: read the window in front, or a named app behind it, through UI Automation or Accessibility, act on named controls, several steps in one call (`run.rs`), fall back to synthetic input only inside that window, or to a picture when a window names almost nothing (games, 3D editors). Policy in `policy.rs`, each OS in `os/`. How it all works: `docs/live-computer-use.md` |
| `crates/likh-cli/` | finds the `t3`, `codex` and `claude` programs when a GUI launch has a short PATH |
| `app/src/dictation/` | one dictation, key-down to paste: the decision table and the thread that runs it. It also owns the Live call (`Input::Live`), so the two can't hold the mic at once. Up to 30 minutes: past 3, the audio goes up in pieces while you talk (cut in a pause by `microphone`) and the text is joined |
| `app/src/hotkey/` | the shortcut (Ctrl+Space by default), the Live shortcut (Ctrl+Shift+Space; `action_key` in code), paste last (Alt+Shift+Z by default; it waits for its keys to come up before pasting), a mouse button for each recording key (a low-level hook, installed only while one is picked), Caps Lock as the shortcut (Windows only: a low-level keyboard hook, installed only while it's picked) and Esc: system hotkeys on Windows (`windows.rs`, which also reads the window in front; `LIKH_WINDOW=<program>|<title>` fakes it), one handy-keys event tap on macOS (every key and Esc, matched in `mod.rs` so nothing polls; it needs the Accessibility permission, and starts by itself when that comes on), picking a new one (`capture.rs`) |
| `app/src/actions/` | the commands from before Live (actions in code), reached only by `likh ctl action-start` now. One TOML file per action in `LIKH_HOME/actions/` (format, starters and the README agents read in `starters/`), exact phrase matching (`matcher.rs`), ChatGPT picking one when nothing matched or a longer phrase stalled on a list name, with the user's dictionary since action presses skip cleanup (`router.rs`), the steps (`steps.rs`: paste, keys, open, wait, ask, run), approval of anything that runs a program (`trust.rs`), one at a time (`runner.rs`). `likh actions check` and `likh actions test "<phrase>"` work without the app. `LIKH_ASK=<text>` fakes `ask`, `LIKH_ROUTER=<file stem>` fakes the router |
| `app/src/settings/` | what the user chose (shortcut, paste last, mouse button, action key and its mouse button, mode, silence stop, microphone, engine, language, sounds, pause media, commands, dictionary, history, start with Windows), one JSON file. `LIKH_HOME` moves the whole folder |
| `app/src/history/` | past dictations, one JSON line each, on this computer only. The newest is what paste last pastes after a restart. The History tab sums them up: words, words a minute, days in a row, time saved over typing |
| `app/src/commands/` | spoken commands in four groups: lines ("new line", "new bullet"), keys ("press enter", "press tab"), scratch ("scratch that"), punctuation by name (off by default) |
| `app/src/dictionary/` | the user's own words (project names, people): Groq hears them as its prompt, and `cleanup/` puts misheard ones right |
| `app/src/cleanup/` | one quick ChatGPT pass after any engine, through Codex's sign-in (`gpt-6-luna` on `/backend-api/codex/responses`): puts misheard dictionary words right, and with Clean up on (Transcription, off by default) drops "um"s, keeps the speaker's corrections and makes spoken lists into lists. Spoken commands must come through word for word, or likh pastes what it heard; so does a failure or a slow answer (4 s, more for long text) |
| `app/src/allowance/` | ChatGPT's allowance for model calls (Clean up, names, the action router, `ask`). On Free it runs out for the month: likh reads the reset from ChatGPT's 429, stops asking until then (`allowance.json` in likh's folder), pastes what it heard, and says when cleanup is back. `LIKH_ALLOWANCE_OUT=<unix seconds>` fakes ChatGPT's answer |
| `app/src/editing/` | voice editing: select text, hold the shortcut, say "make it shorter", "more formal" or "in Hindi". A short sentence that starts like an edit (`instruction`) makes likh read the selection (Ctrl+C, never in a terminal) and paste ChatGPT's rewrite over it; with nothing selected the words are typed as said. One capped ChatGPT call (`allowance/`). `LIKH_ASK=<text>` fakes ChatGPT, `LIKH_SELECTION` the selection |
| `app/src/styles/` | styles per app: with Clean up on "By app", the app in front at key-down (its program, or a browser tab's title) gives the cleanup pass a tone: email, chat, notes or code |
| `app/src/media/` | pauses music and videos while you talk and plays them again (Windows media controls; nothing on macOS) |
| `app/src/sounds/` | the start, stop and error cues, synthesized |
| `app/src/autostart/` | start with Windows (the Run key); open at login on macOS (a LaunchAgent) |
| `app/src/diagnostics/` | what likh did and how long it took: each dictation step (microphone, transcribe, cleanup, paste, the whole dictation) and update checks as spans, plus every warning and error, one JSON line each in `<likh folder>/logs/trace.ndjson` (rolls at 1 MB, keeps 3 old files; never what was said). Summed up in the Diagnostics tab and `likh ctl diagnostics`. Log with `diagnostics::warn`/`error`/`info`, not `eprintln!`: the installed likh has no console |
| `app/src/panel/` | the likh window from the tray: Shortcuts (every key and mouse button), Dictation (hold, tap, stopping by itself, the mic), Transcription, Commands (two halves: phrases while dictating, and the command key's commands in `actions.rs`), Dictionary, History, App, Diagnostics; the shortcut's key caps and keyboard (`shortcut.rs`); its drawn icons (`icons.rs`) |
| `app/src/tray/` | the tray icon and the main thread's iced daemon that owns the windows |
| `app/src/microphone/` | levels and recordings from the picked mic (saved by Windows' id; Windows' default when none is picked or it's unplugged), the list of inputs, and whether Windows' privacy settings block the mic; `LIKH_AUDIO=file.wav` replays a file instead. `cargo test -p likh mic_pick_live -- --ignored` opens this machine's real inputs |
| `app/src/silence/` | silence stop: is someone talking? A small voice detector (earshot) hears a voice, not loudness; `eval.rs` scores it in quiet and noisy rooms |
| `app/src/transcriber/` | audio to text: Codex (`mod.rs`), Groq (`groq.rs`, key in the OS credential store), each engine's glyph (`glyph.rs`), the languages a user can pin (`language.rs`; auto-detect by default); `LIKH_TRANSCRIBER=echo:<text>` fakes all of them, `flaky:<text>` fails the first one as offline (for Retry) |
| `app/src/paste/` | clipboard, Ctrl+V, clipboard back; an action's keys, links and the selection it reads (Ctrl+C); `LIKH_PASTE=<file>` logs pastes, key presses and opened links there instead (the selection is then `LIKH_SELECTION`) |
| `app/src/pill/` | the overlay: animation and drawing (`mod.rs`), the Win32 window (`windows.rs`) |
| `app/src/ctl/` | `likh ctl`: drive the running app over a local pipe |
| `app/src/update/` | updates from GitHub Releases: check at launch and after dictations (once a day), download, verify the Ed25519 signature, run the installer silently on "Restart to update" (the foot of the settings sidebar, or the tray's update line). `LIKH_UPDATE_FEED=<url>` points it at a fake release list |
| `installer/windows.iss`, `.github/workflows/release.yml` | the per-user Inno Setup installer, and the workflow that builds, signs and publishes it when a `v*` tag is pushed, then adds the macOS DMG |
| `installer/macos/`, `scripts/build-mac-app.sh` | likh.app's Info.plist (menu bar only, the mic prompt's words) and the script that builds the universal app, its icon (`likh icon`), signs it (Developer ID with `MAC_SIGNING_IDENTITY`, ad hoc without) and packs the DMG |
| `app/src/codex_auth/` | is Codex installed and signed in; reading credentials safely |
| `app/src/onboarding/` | the first-run window and its flock |
| `app/src/shared/` | `theme.rs` (brand tokens), `spring.rs` (motion). Only code two features use |
| `app/assets/` | bundled fonts (Geist, OFL) |
| `site/` | the landing page (Next.js). Read `site/AGENTS.md` before touching it |
| `docs/brand/` | `BRAND.md` (the rules), `brand.html` (the rules moving), `logo/` (icon, mark, bars) |
| `docs/plan.md` | decisions, phases, test strategy, spikes |
| `docs/codex.md` | how Codex transcription works, its limits and risks |
| `docs/live-computer-use.md` | how Live uses apps: every step, what asks and why, models and cost, macOS quirks, testing |

Each feature lives in one folder with its UI, logic and tests. Adding a feature means adding a folder; deleting it means deleting the folder.

## Commands

- Every task in a new worktree starts with the `worktree-likh` skill. Ship only with `ship-likh`, when I say so.
- Install / fresh worktree: `bun run setup` (site deps, `cargo fetch`, this checkout's own `LIKH_HOME` and site port). Safe to rerun
- Doctor: `bun run doctor`. Run it first when anything looks off.
- Run the app: `bun run dev` (onboarding opens the first time). Agents: `bun run likh run --skip-onboarding`, then `bun run likh ctl status|start|stop|live|live-stop|live-mute|action-start|action-stop|cancel|paste-last|retry|copy-last|diagnostics|quit`. Both use this checkout's `LIKH_HOME` from `.env.local`: its own settings, history and `likh ctl` pipe, never my installed likh's
- One dictation end to end, with fakes: `scripts/tts-wav.ps1` makes the audio, `scripts/e2e-dictate.ps1` checks what got pasted. On Linux and macOS: `scripts/e2e-dictate.sh <likh> <wav> "<text>"` (CI runs it on macOS). Prefer `LIKH_PASTE=<file>` with `-PasteFile <file>`: the paste goes to a log, so I can keep working while you test. Without it, the script clicks into a throwaway box and moves my cursor
- Groq for real: `GROQ_API_KEY=... LIKH_TEST_WAV=<absolute path> LIKH_TEST_TEXT=... cargo test -p likh groq_live -- --ignored --nocapture`. The key stays in the environment, never in a file
- Idle cost of a running build: `scripts/measure-idle.ps1 -ProcessId <pid>`
- What a build costs idle, recording and after: `scripts/benchmark.ps1 [-Label <text>]` on a release build. It runs its own likh and keeps every run in `.agents/qa/bench/results.jsonl`
- Silence stop scored on recordings (quiet mic, fans, music, typing): `scripts/silence-eval.ps1`, report in `.agents/qa/silence/report.md`. Run it when you touch `silence/` or the recorder
- Site: `bun run dev:site` (this checkout's `PORT` from the root `.env.local`)
- Live against a disposable T3 server (macOS, Linux): `sh scripts/verify-live-t3.sh`. The whole app against an offline call: `python scripts/e2e-live.py <likh> <peer>` (`verify-likh`, Live, has both)
- A side-by-side copy to try next to the installed likh: `cargo build -p likh --release --features live-preview` (its own folder and pipe, Ctrl+Alt+D and Ctrl+Alt+L)
- Test one module: `cargo test -p likh codex_auth`
- Lint the Rust you changed: `cargo clippy -p likh --all-targets -- -D warnings`
- Full check (CI runs this; run it only when asked): `bun run check`
- Release (only with my go): bump `version` in `app/Cargo.toml` and `RELEASE` in `site/app/page.tsx`, then push the tag `v<version>`. `release.yml` builds the installer, signs it with the `LIKH_UPDATE_SIGNING_KEY` secret (`scripts/sign-release.mjs`) and publishes a prerelease; installed copies find it within a day. A local installer: `scripts/build-installer.ps1` (Inno Setup 6)

## Cloud sessions

A cloud session (Claude Code on the web, Codex Cloud) is a Linux VM with a fresh clone, not my Windows machine. `scripts/cloud.mjs` gets it ready: the SessionStart hook in `.claude/settings.json` runs it (Codex Cloud: `CLOUD=1 node scripts/cloud.mjs` as the setup script). It fetches my global skills and rules, apt-installs the libraries the crate links on Linux (GTK, appindicator, ALSA, libxdo, xkbcommon-x11) and the tools `verify-likh` uses there (espeak-ng, sox, xdotool, imagemagick), then runs `bun run setup`. It does nothing on my machine. No env vars or secrets needed.

Works here:
- `bun run setup`, `bun run doctor`, and all of `bun run check`: fmt, clippy, `cargo check`, every unit and view test (iced_test renders without a window), the site's lint, typecheck and build. Linux needs iced's X11 backend to compile, hence the Linux-only `iced` line in `app/Cargo.toml`; Windows and macOS builds don't see it.
- The CLI without the app: `likh status`, `likh actions check`, `likh actions test "<phrase>"`.
- The app itself, on an X display (`DISPLAY=:1` on my cloud machine): `likh run` has no tray icon on Linux and its hotkeys don't register (no `/dev/uinput`), but `likh ctl` drives every dictation with `LIKH_AUDIO`, `LIKH_TRANSCRIBER` and `LIKH_PASTE`, and onboarding and the settings window open for real. `verify-likh`, On Linux, has the recipes. It proves the dictation thread, `likh ctl`, onboarding and the panel; never the Win32 or macOS parts below.
- The site: `bun run dev:site`, checked with headless Playwright (pass the Chromium under `$PLAYWRIGHT_BROWSERS_PATH` as `executablePath`).
- Shipping tooling, docs and site changes: `ship-likh` has the cloud way to open and merge the PR.

Needs my Windows machine:
- The mic, the hotkeys and mouse buttons, the pill, paste into real apps, media pause, start with Windows, the credential store (Groq key), idle cost and benchmarks: all Win32, and every `scripts/*.ps1`.
- Releases: the installer build for `RELEASE` in `site/app/page.tsx`, the tag and watching `release.yml`. A cloud agent can land app code, then says first thing in its report that the release is still owed (`ship-likh`).

## Proving a change works

- Done means you saw it work, not that it compiles. Run the app and look at it.
- Use the `verify-likh` skill to launch, drive and capture evidence.
- UI changes: compare against `docs/brand/brand.html` and `docs/brand/BRAND.md` (tokens, springs, copy). Say so if you shipped something different.
- Test with real-shaped input: real WAV recordings and a real-looking `auth.json` built in a temp dir, never the user's own.
- A test calls the code the way its users do and asserts the exact result. Delete tests that would pass if every function returned a default.
- Never edit or delete a test to make it pass. If the test is wrong, say so and explain why.
- A skipped check is not a pass. Report what you ran, what you saw, and what you did not check.
- Idle cost is a feature. If you touch rendering, audio or polling, measure idle CPU and RAM before and after.

## Working with me

- A question gets an answer, not an action.
- When I ask for a plan, plan. Don't start building until I say go.
- Extend what exists. Propose a rewrite only in a plan, and wait.
- Edit files with your edit tool, not shell one-liners (Windows quoting breaks them).

## How we write code

- Boring and explicit over clever. No hidden wiring or magic strings.
- One way to do each thing. Finish migrations and delete the old way in the same change.
- A wrapper with one caller is just another file to open. Inline it.
- Names you can grep.
- Comments say why, never what.
- Smallest change that solves the real problem.
- Views use `shared::theme` tokens and `shared::spring` specs only. No raw colors, sizes or durations in feature code.
- Nothing animates or polls while idle: request frames only while something moves.

## Rules and what enforces them

| Rule | Enforced by |
|---|---|
| No `unwrap()`, `todo!()`, `dbg!()`, `unsafe` | workspace lints in `Cargo.toml` |
| `unsafe` only at the OS boundary, each with a `SAFETY:` comment: `pill/windows.rs` and `hotkey/windows.rs` in the app, `os/windows/{win32,uia,fixture}.rs` and `os/macos/ffi.rs` in `likh-desktop` | the lint above; those files opt out at the top, nothing else may |
| A Live step in an app runs by itself unless it can't be taken back: sending, deleting, buying, installing, quitting, running a terminal command or opening a link I didn't name needs a tap on Allow for that exact step (`docs/live-computer-use.md` has the list). A message to one person I named goes after a 5 s countdown I can cancel. Writes to coding sessions keep their own approval | `live/tests.rs`, `likh-sessions/tests/sessions.rs`, `likh-desktop/src/tests.rs` |
| Nothing of Live runs while idle or after a call ends (no thread, mic, child process) | `likh-voice/tests/session.rs`, `scripts/e2e-live.py` |
| The pill and the shortcut cost nothing while idle (no timers, no polling) | `pill` and `onboarding` tests assert frames stop; `scripts/measure-idle.ps1` before and after |
| Formatting | `cargo fmt --check` in `bun run check` |
| Token values never appear in output | tests in `codex_auth/tests.rs` |
| Every Codex sign-in state shows its fix | tests in `onboarding/tests.rs` |
| Brand tokens match the board | `shared/theme.rs` tests (accent vs Chromium) |
| View tests hold `shared::test_ui::lock()` while using an iced_test simulator (parallel simulators crash) | nothing yet: copy the pattern in `onboarding/tests.rs` |
| A UI test never pastes into a real app | `scripts/e2e-dictate.ps1` only starts a dictation once its own box has focus, and cancels if focus leaves |

When I correct you for the same thing twice, add the rule here and make something enforce it.

## Safety

- Never write to, copy out of, or print `~/.codex/auth.json` or any token. Tests build their own fake `auth.json` in a temp dir.
- Never save a Groq key from a test or a run of yours: it would land in my credential store. Tests take the paths that don't save (a refused or rejected key).
- Live tests use a synthetic WAV, a private canvas, a fixture window and a disposable T3 server: never my mic, speaker, desktop or threads. A signed-in voice test spends my ChatGPT allowance: run one only when I ask.
- Never approve an action's script for me, and never write to `LIKH_HOME/approved/` by hand: approval is the person's own check on what runs. Test actions run in this checkout's `LIKH_HOME` with `LIKH_PASTE`, so a `keys` or `open` step is logged, not done.
- Don't switch on a mouse button in a running likh unless I ask: the hook blocks that button's normal click system-wide.
- Never touch my nightly Studi profile or other apps' data.
- Releases, tags and Vercel production deploys need my explicit go. A published release reaches every installed likh through the updater.
- The update signing key's private half is the `LIKH_UPDATE_SIGNING_KEY` secret, with my backup in `~/.likh-release/`. Never print it, copy it into the repo, or sign anything with it except a release. Changing `PUBLIC_KEY` in `update/` cuts off every installed likh from updates.
- Stop only processes you started, by the PID you captured. Never kill by name.
- No secrets in code, logs, screenshots or commits.
- Git: open a PR and wait for CI and my review. Never push to `main` directly.
