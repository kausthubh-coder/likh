# Live: using the computer

How Live uses apps for the person talking to it: what it's for, how a sentence
becomes a click, what it can do, when it asks, what it costs, and how to test it.
The code is in `crates/likh-desktop/` (the hands), `crates/likh-voice/` (the call)
and `app/src/live/` (what joins them).

## Purpose

Say what you want while you look at an app, and it happens in that app: a browser,
an editor, a music app, a 3D editor, a game. Three things decide whether that feels
good, and the design follows from them:

1. **It acts as you speak.** A question on every step makes voice slower than the
   mouse. Live asks only before what can't be taken back.
2. **It goes deep.** Clicking buttons isn't using an app. Menus, shortcuts, held
   keys, sliders, hovering, modifier clicks and drags are.
3. **It stays cheap.** It runs on the person's own ChatGPT plan, so text comes before
   pictures, several steps go in one call, and nothing runs between calls.

## From a sentence to a click

```
mic -> GPT Live (voice, over WebRTC) -> hands the job to the Codex thread
    -> the thread's model (Terra or Luna) calls desktop_do with 1 to 12 steps
    -> likh plans each step (may it run? must it ask?), does it, reads the screen
    -> what changed goes back to the model, and GPT Live says it
```

- Voice and hands are two models on one `codex app-server` thread. The voice model
  can't click; it delegates.
- Short commands ("scroll down", "go back", "open Notes") skip the model:
  `app/src/live/instant.rs` runs them as they're heard.
- During a call likh keeps the front app's controls ready (`Work::Warm`, at most once
  a second), since a browser only builds that list when asked. It stops with the call.
- One tool call runs at a time. If the person takes the mouse or keyboard, it stops.

## What it can do

Three tools, declared in `crates/likh-desktop/src/tools.rs`:

| Tool | For |
|---|---|
| `desktop_observe` | the window's controls by name, as text. Also reads a named app behind the others |
| `desktop_screenshot` | one picture of the window, when the controls don't answer it |
| `desktop_do` | 1 to 12 steps in one call; returns what changed |

The steps of `desktop_do`:

| Step | Does |
|---|---|
| `click` | a named control or a point; left, right or middle; 1 to 3 clicks; with keys held ("shift") |
| `move` | puts the pointer there, for menus that open on hover |
| `type` | text into a field, line breaks included. Long text is pasted and the clipboard put back |
| `key` | any shortcut; `repeat`; `seconds` holds it down, up to 10 s ("w" to walk) |
| `menu` | a menu bar path, "File > Export" (macOS). A wrong name returns the real ones |
| `scroll` | on a control, a point or the window |
| `set` | opens or closes a menu or tree node; moves a slider to a value |
| `drag` | between controls or points, any button, with keys held |
| `open` | an app, or a link |
| `wait` | until a control is there, up to 10 s |

**Windows with no named controls.** Games, 3D editors and canvases tell Accessibility
almost nothing. When a look finds fewer than 8 named controls, likh attaches a picture,
and the model clicks in it with `picture: true` and pixel coordinates. It must say what
is at that point, because the words decide whether likh asks.

## When it asks

Rules are in `crates/likh-desktop/src/policy.rs`: pure functions, tested without an OS.
They replaced "only what's easy to undo runs by itself". The owner's reason: the point
is to take actions in real time, so why ask?

| Runs by itself | Asks for a tap on Allow | Never |
|---|---|---|
| clicks, typing, menus, shortcuts, sliders, drags, opening apps | a control whose name says it sends, deletes, buys, posts, installs, signs out, quits... | typing in a password field |
| Enter in a search field; undo, save, tabs | Enter where it sends a message or answers a dialog with such a button | locking the computer, logging out, Force Quit |
| "Run" and "Reset" inside an editor, engine or DAW | anything but moving around in a terminal | the Windows Run box and power menu |
| pictures of a window | deleting or dragging files in a file manager; Cmd+Q, Alt+F4 | |
| | a picture of a password manager; steps in a window behind the others; a link the person didn't name | |

A message to one person the user named still goes after a 5 second countdown that can
be cancelled.

**What this doesn't catch.** The rules read names. An icon button with no name, or one
labelled "OK" that deletes something, runs. The picture case trusts the model's own
description of the point. Undo and Esc are the way back.

## Models and usage

Settings, Live, Model picks who does the work. Both run on Fast (`serviceTier:
"priority"`) at low effort. If the plan doesn't offer the picked one, Codex's default
is used.

| Model | Codex id | Credits per 1M tokens: input / cached / output |
|---|---|---|
| Terra (default) | `gpt-6.1-terra` | 25 / 1.25 / 125 |
| Luna | `gpt-6-luna` | 2.5 / 0.25 / 12.5 |

Fast costs 2.5 times those numbers. They come from
[OpenAI's pricing page](https://learn.chatgpt.com/docs/pricing), read in December 2026.

Both, on the same five typed commands (clicks, typing, a slider and a menu, replacing
text, held keys), with likh's real instructions and tools against a simulated window.
One run each, so read it as a hint, not a benchmark:

| | Right | First step | Done | Tokens in (cached) / out | Credits a command, on Fast |
|---|---|---|---|---|---|
| Terra | 5 of 5 | 1.3 s | 2.3 s | 102,447 (92,782) / 395 | about 0.20 |
| Luna | 4 of 5 | 1.6 s | 3.1 s | 102,117 (92,479) / 425 | about 0.03 |

Luna's miss: it named the window as the control to press keys in. That's why Terra is the
default, and Luna the pick for stretching a plan. Voice minutes and likh's own time to
click and read the screen come on top.

What keeps a step small: likh's own short instructions in place of Codex's coding
prompt; the person's MCP servers, plugins, shell and web search switched off for this
one process; controls as text, pictures only when there's nothing to read.

Codex still adds about 6,000 tokens of its own to every step (7,384 for "Say ok.",
against 1,459 on an isolated thread, Codex 0.180.0). **`isolatedDynamicTools` would
remove them, but don't switch it on:** Codex refuses to start a voice call on such a
thread ("unavailable with explicit isolation", `prepare_realtime_start` in
`codex-rs/core/src/realtime_conversation.rs`).

## macOS

- **Accessibility** is required: it reads controls, clicks and types.
- **Screen Recording** is only for pictures, so for games and 3D editors. Without it
  everything with named controls still works. Live's settings have a row that asks for
  it; macOS applies it after likh restarts.
- **Chrome, Brave and Edge** build a page's controls only after `AXEnhancedUserInterface`
  is set, and take about 2 seconds the first time. likh sets it when a call reaches the
  browser, waits up to 3.5 s for the page, and puts it back after the call. Electron
  apps use `AXManualAccessibility`.
- **What's under a point** comes from Accessibility's hit test, not the window list: the
  Dock keeps an invisible full-screen window above everything.
- **Modifiers** are pressed and released as real keys. Setting only a flag on the event
  left macOS thinking Cmd was still down.
- **Esc** ends a Live call, so likh marks the Esc it sends itself and ignores that one.

## Windows

The same steps go through UI Automation, except `menu`, which is macOS only (menus there
are ordinary controls). Known gap: Esc is a registered hotkey during a call, so an Esc
likh sends to an app is swallowed.

## When something feels off

The Diagnostics tab and `likh ctl diagnostics` show where the time went. Never what was
said or typed.

| Span | From, to |
|---|---|
| `live.connect` | tap to a connected call |
| `live.first_step` | the last loud sound to the first tool call |
| `live.tool` | one tool call, with its step count and a fixed kind of failure |

## Testing a change

- `cargo test -p likh-desktop -p likh-voice`: the asking rules, planning, step parsing,
  and a whole call against a fake Codex. No screen, no account.
- `cargo test -p likh live`: queue, approvals, countdown.
- `python scripts/e2e-live.py <likh> <peer>`: the real app against an offline call.
- By hand, use a window made for it. **Say its name in every command.** "In the notes"
  is enough to make the model open the real Notes app, which happened while testing this.
- A signed-in call spends the person's plan. Ask first.

## Not built

- Acting on a guess before the person finishes the sentence. Fast, but a wrong guess
  has already clicked.
- A stream of screenshots. The biggest cost there is, for apps that already say what's
  on screen.
