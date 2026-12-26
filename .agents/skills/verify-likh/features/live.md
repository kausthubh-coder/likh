# Live

Tap the Live shortcut and talk: a voice conversation through the person's Codex sign-in that can read and manage T3, Codex and Claude Code sessions, read and act in the app in front, and draw on the screen. One pill is its only persistent UI. Tap the shortcut again, press Esc, say "stop", or hold the dictation shortcut to end it. The code is `app/src/live/` (the call and its tool queue), `app/src/pill/live/` (what is drawn) and five crates: `likh-voice` (Codex app-server, WebRTC, audio), `likh-echo` (speaker echo out of the mic), `likh-sessions` and `likh-t3` (coding sessions), `likh-desktop` (apps).

## Sub-features

- `live-call` one call at a time. Phases in `likh ctl status` under `live.phase`: `idle`, `connecting`, `listening`, `working`, `review`, `muted`. Nothing of Live runs while idle: no thread, mic, child process or timer.
- `live-end` every end closes the mic and the `codex app-server` child within about 2 s. Holding the dictation shortcut ends Live first, then dictates; what is dictated never reaches the conversation. Locking the screen ends it with the note "Live ended when the screen locked."; a coding job Live started keeps running.
- `live-early` the mic is on from the tap: the pill says "Go ahead" while it connects, and what's said then is sent once the call is up.
- `live-instant` a few whole sentences run the moment they're said, without the model (`app/src/live/instant.rs`): scroll, page, top and bottom, back, forward, tabs, undo, zoom, open an app. "Open Chrome and ..." opens it while the rest is spoken. The model's own request for the same step, within 8 s, isn't run twice.
- `live-approve` a change that isn't easy to undo shows "Allow this once?" on the pill with the exact change; a tap on Allow runs it, once, within 60 s. A link to a site the person asked to open runs without the tap. A message to one person they asked to write to shows "Going in 5" and goes unless they tap Cancel; talking holds it, "no" or "wait" turns it back into the question, and it isn't sent if the chat or the text changed meanwhile. Paying, deleting, posting, mail, groups and guessed people always need the tap (`crates/likh-desktop/src/consent.rs`). A choice card's answer never counts as approval.
- `live-draw` the `show` tool: marks (arrow, circle, stroke, text) bound to a control from the last look, cards with choices or bars, and 3D models with turn buttons. Art is click-through; only its buttons take the mouse, and none takes focus.
- `live-pointer` a peach arrow glides to each control as Live uses it, rings when it lands, rests 1.2 s and fades. The person's own mouse stays put, clicks go through it, and it never delays the step. A refused step fades it out without the ring. With animations off it only fades in and out in place.
- `live-sessions` 19 tools over T3 (list, read, start, send as queue or steer, configure, group, interrupt, organize), standalone Codex and Claude Code. T3 writes go through `likh-t3` after the person connects T3 on the Live tab; reads fall back to the `t3` CLI.
- `live-desktop` 3 `desktop_*` tools through UI Automation (Windows) and Accessibility (macOS): observe, screenshot, and do, which takes up to 12 steps at once (click, type, key, scroll, set, drag, open, wait). A named app behind the others can be read and used through its own controls, always after asking; the mouse and keyboard only reach the window in front. Each acts only on the window last observed, waits while the person uses the keyboard or mouse ("Waiting for you") and carries on 0.75 s after they stop, gives up after 20 s, never reads or types a password field, and refuses while the screen is locked.
- `live-echo` with speakers, the reply is removed from the mic before it is sent, so the reply doesn't interrupt itself and the person can talk over it.
- `live-settings` the Live tab: three switches (apps, coding sessions, drawing), the T3 connection, the Live shortcut and its mouse button. The switches are read when a call starts.
- `live-preview` `--features live-preview` builds a side-by-side copy: its own folder (`likh-live-preview`), pipe, Ctrl+Alt+D to dictate and Ctrl+Alt+L for Live, no autostart and no updates.

## How to get to it (user POV)

- Tap Ctrl+Shift+Space (the Live shortcut), or tray, "Start or stop Live".
- Tray, Open likh, Live.

## Driving it with scripts

Pick the quietest one that proves the change. None of these uses the mic, the speaker, the person's desktop or their threads.

- **The whole app, offline.** `cargo test -p likh-voice --test session --no-run` prints the `session-*` peer binary; then `python scripts/e2e-live.py target/debug/likh[.exe] <peer>`. It starts Live against the peer, checks the 3D model result, mute, the switch to dictation (one paste, into a log) and cancel. Passed on Windows and macOS 2026-12-20. It needs an unlocked screen.
- **The call's rules.** `cargo test -p likh live::` (approvals, choices, the lock) and `cargo test -p likh pill::live` (drawing).
- **Coding sessions against the real T3 server.** `sh scripts/verify-live-t3.sh` (macOS or Linux): a disposable `t3 serve` whose only provider is the synthetic Codex in `crates/likh-sessions/fake/codex-app-server.py`. It signs in, starts, groups, pins, then steers, queues behind and interrupts a running turn. Passed on macOS against T3 0.1.18-nightly.20261220 on 2026-12-20.
- **Apps.** `cargo test -p likh-desktop`. On Windows the `os::windows` tests act on their own hidden fixture window; only `a_picture_of_the_fixture…` needs an unlocked screen. `LIKH_EXPECT_LOCKED=1 cargo test -p likh-desktop the_real_lock_screen_is_read -- --ignored` with the lock screen up (`=0` at the desktop) checks the real lock read.
- **Speed.** `cargo test --release -p likh-desktop speed -- --ignored --nocapture`, alone, on Windows: about 45 s on the fixture window. Each row is a median of 5 and how often likh saw the right result. It leaves out the model's own time.
- **Is the tool clear to a model?** `LIKH_TOOLS=<file> cargo test -p likh-desktop a_models_calls -- --ignored` writes the tool specs; give a fresh model that file and some requests, and put its calls through the parser with `LIKH_CALLS=<file>`. 2026-12-26: a small model wrote 11 calls from the specs alone and all 11 were taken.
- **Echo.** `cargo test -p likh-echo --release` (13 simulated calls, no allocation) and `cargo test -p likh-voice the_reply_from_the_speaker`.
- **Real voice, signed in.** Spends the person's ChatGPT allowance, so run it only when asked: `LIKH_LIVE_AUDIO=<absolute wav of a spoken question> cargo test -p likh --release signed_in_voice_shows_a_model -- --ignored --nocapture`. The WAV stands in for the mic and nothing is played aloud.

## Gotchas

- The person's ChatGPT allowance is shared with Codex. When it is used up the call ends with "ChatGPT's allowance is used up. Live is back <when>." and the signed-in test fails the same way; that is the account, not a regression.
- macOS: apps and screenshots need the Accessibility and Screen Recording permissions for the binary that runs. A fresh build has neither, so only refusals and pure logic are proven there until the person grants them.
- Simulations prove the echo canceller, real devices haven't yet: it needs about 2 s of the reply to lock on, so the first reply of a call can still cut itself off through speakers.
- A debug build runs the canceller at `opt-level = 2` (`Cargo.toml`); without it the mic path costs 15 times more.
- The installed Skydive also wants Ctrl+Shift+Space on Windows. When another app owns it, the Live tab says so and the tray item still works.
