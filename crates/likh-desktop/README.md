# likh-desktop

Computer use for likh Live on Windows and macOS. It reads the window in front through the OS accessibility layer (UI Automation, macOS Accessibility), presses controls with their own actions, and falls back to synthetic input only inside the window it confirmed, after the person approves. It can also read and use a named window behind the others, through that window's own controls only.

No WebView, no shell, no scripts, no hooks, no screen recording. Nothing runs between calls.

## API

```rust
let mut desktop = likh_desktop::Desktop::new(); // cheap, no OS calls
let specs: Vec<serde_json::Value> = likh_desktop::Desktop::tools();

// For every tool call the model makes:
match desktop.approval(name, &args) {
    Err(e) => reply_to_model(Err(e)),                       // refused: don't ask, don't run
    Ok(Some(question)) => if person_says_yes(&question) {
        reply_to_model(desktop.execute(name, &args))
    } else { reply_to_model(Err("The person said no.".into())) },
    Ok(None) => reply_to_model(desktop.execute(name, &args)),
}

desktop.reset(); // Live ended, Esc, or Dictate started
```

| Item | What it does |
|---|---|
| `Desktop::new() -> Desktop` | No OS calls until the first `approval` or `execute`. |
| `Desktop::tools() -> Vec<Value>` | Three Codex dynamic tools (observe, screenshot, do), `{type: "function", name, description, inputSchema}`. |
| `approval(&self, name, args) -> Result<Option<String>, String>` | Read-only. `Some(text)`: show it and run only on a yes. `Err`: never run, return the error to the model. |
| `execute(&mut self, name, args) -> Result<Vec<Value>, String>` | Result items are `{type: "inputText", text}` and `{type: "inputImage", imageUrl: "data:image/jpeg;base64,..."}`. |
| `Run::parse(args)`, `advance(&mut self, run, allowed, tell) -> Turn` | `desktop_do`: every step in turn, each through `approval` and `execute`'s checks. `Turn::Ask(Ask)` when a step needs the person: call `advance` again with `Some(Yes::Tap)` or `Some(Yes::Words)`. `Ask::said` marks a question the person's own words can answer (`Said::heard`, one sentence at a time), with an optional countdown (`Said::hold`). `Run::until` sets a time after which no new step starts. `tell` hears where each step acts, and when likh waits for the person. |
| `unseen(&mut self)` | The model wasn't given the last report, so the next one is a whole look. |
| `reset(&mut self)` | Forgets the confirmed window, its targets, any pending approval and which apps it may take pictures of. |
| `target(&self, id) -> Option<TargetInfo>` | For the overlay: `id`, `role`, `name`, `rect` (logical), `scale` of its display. |
| `aim(&self, name, args) -> Option<Aim>` | Where a call is about to act, in native units, for the pointer Live draws. None when it has no place or another window covers it. |
| `window_rect(&self) -> Option<Rect>` | The confirmed window, logical. |
| `COORDINATES` | The convention string the tools report. |

Threading: create `Desktop` on the dedicated tool thread and call everything there. It holds COM (Windows) and Core Foundation (macOS) handles, so it isn't `Send`. On Windows it initialises COM (MTA) on that thread once, and makes the thread per-monitor DPI aware only for the length of each call (restored after).

Approval is enforced, not advisory: `execute` refuses a call that needs approval unless `approval` returned exactly that question for exactly that call just before. If the control was renamed, the window in front changed or the app quit in between, the question changes and `execute` refuses.

## Coordinates

Every rect is `[x, y, w, h]` in **logical pixels, origin at the primary display's top-left, y down**.

- macOS: global points, the same numbers AppKit/Quartz use with a top-left origin. An `NSWindow` overlay flips y against the primary screen's height.
- Windows: each display's physical pixels divided by that display's scale (DIPs). A rect on a 150% display at physical (3000, 300) is logical (2000, 200). With mixed scales the displays' logical rects can leave gaps or overlap; map a rect through the display it's on (`observe` lists `displays` with `rect` and `scale`). A per-monitor-aware overlay multiplies by `scale` to get physical pixels.

Overlay rules this crate relies on: the overlay must be click-through (Windows: `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE`; macOS: `ignoresMouseEvents`). A window that catches clicks over a target makes coordinate clicks fail closed. Captures use the target window's own pixels (`PrintWindow`, `CGWindowListCreateImage` with only that window), so the overlay never shows up in a picture.

## Tools

| Tool | Args |
|---|---|
| `desktop_observe` | `app?` (an open app that isn't in front), `query?`, `include_text?`, `max_targets?` (80, max 200). Never asks. |
| `desktop_screenshot` | `target?`. Asks once per app until `reset`. |
| `desktop_do` | `steps`: 1 to 12 of the steps below, in order |

A model's round trip takes seconds and a step takes a fraction of one, so the model sends every step it can foresee. A control goes by its id or by the name on screen; a named one is waited for (3 s, or 10 s in a `wait` step), so steps can cross pages and dialogs. Two controls that fit equally are an error, never a guess. The run stops at the first step that can't run, or when another app comes to the front by itself, and says what was done, what wasn't, and what's on screen now.

| Step (`do`) | Args | Asks first when |
|---|---|---|
| `click` | `target` or `x`,`y`; `button?` (left, right, middle), `clicks?` (1 to 3) | the control's name sends, deletes, buys, signs out (`policy::RISKY`); it has no name; a point with no named control, or one that changed since the look; a double-click in a file manager |
| `type` | `text` (≤2000), `target?`, `replace?` | it would replace text that's there, also by typing over what likh selected; the text has a newline or a tab; nothing to type into has focus; risky name |
| `key` | `keys` ("tab", "ctrl+s"), `target?`, `repeat?` | anything but moving, selecting, copy, find, undo, tabs, back and forward, zoom, and Enter in a search field |
| `scroll` | `direction`, `amount?` (1 to 15 steps), `target?` or `x`,`y` | never |
| `set` | `target`; `expanded` (bool) or `value` (number, sliders and spinners only) | risky name |
| `drag` | `target` or `x`,`y`; `to_target` or `to_x`,`to_y` | always |
| `open` | `app` or `url` | any link (an app opens straight away) |
| `wait` | `target` | never |

In a terminal every step but scrolling and moving asks.

Two questions can be answered without a tap, by what the person said themselves (`Ask::said`; the app compares it with their transcript, never with the model's words or the screen's):

- **A link** to a site they asked to open: "open YouTube", "search Amazon for". Only a plain .com (or .edu, .gov, a short list of known sites, or an address said in full), so youtube.xyz and something.github.io need a tap. So does a link over 300 characters or with another address inside it.
- **A message to one person they asked to write to** ("tell Sam I'm late", not "what did Sam say?"), after a 5 s countdown that shows whom, where and what. The step says whom in `to`. Only when the button is a plain Send (or it's Enter in the field with the draft), likh wrote the draft in this window, the window's title or its message field carries that one name, and nothing on screen is about money. Before it goes likh looks again, and doesn't send if the chat or the text changed. A group, a channel, a mail, "him", or a chat that's open on someone else needs a tap. One wish sends one message.

Only what comes before a "no", "not" or "don't" in the sentence counts, and a sentence that starts or ends with one takes back what was asked before it.

## A window behind the others

`desktop_observe` with `app` reads that app's window where it is and makes it the window the next calls act on, until a look without `app`. It never moves to the front.

| Works there | Refused there, with "isn't in front" |
|---|---|
| pressing a control that has its own action, `desktop_set`, `replace` in a text field, typing into an empty one, scrolling a control that scrolls itself (Windows) | the mouse (points, drags, double, triple or right clicks, the wheel) and the keyboard (keys, typing at the caret), which would land on whatever is in front |

Every press, set and type there asks first, whatever the control is called, and the question ends "in Notes, behind your other windows?": the person may not be able to see it. Terminals and script hosts are refused by name. A minimized or closed window is an error, not a restore.

The person can keep working in the window in front meanwhile: their typing there doesn't count as taking over, unless the window being used comes to the front.

Never run, approved or not: Win+R, Win+L, Win+X, Ctrl+Alt+Del, Cmd+Ctrl+Q, Cmd+Shift+Q, Cmd+Option+Esc, Cmd+Ctrl+F (and the same with extra modifiers); typing into a password field; opening terminals, shells, script hosts, Python/Node consoles or WSL distros; links that aren't plain http(s), or carry a user name or password.

`observe` returns one text item, one line per control (`src/look.rs`):

```text
Mail “Inbox”, window 0,25 1440x875
Units: logical pixels, origin at the primary display's top-left, y down
Displays: 1 0,0 1440x900 scale 2 primary
Focused: t3k9qa
Other open apps (desktop_open takes these names): Notes, Safari
Controls (id role "name" = "value" states x,y wxh):
b7k2qx button "Send" 1210,60 64x28
t3k9qa textfield "To" = "sam@" focused 90,110 600x22
tq01mz textfield "Password" password 90,140 600x22
(12 more; use query to find one)
```

Text, not JSON: Codex's computer use sends an indented text tree too, and JSON keys on every control cost about twice the tokens, which a spoken answer waits for.

Each line also carries the control's state, as Codex's tree does: `expanded`/`collapsed` (tree nodes, menus, combo boxes), `checked`/`unchecked` (checkboxes, switches, toggle buttons), `selected` (tabs, rows). State isn't part of a target's identity, so ticking a box keeps its id.

`desktop_set` changes a control without the mouse: UIA ExpandCollapse and RangeValue on Windows; `AXExpanded`/`AXDisclosing`, `AXShowMenu` and a numeric `AXValue` within `AXMinValue`..`AXMaxValue` on macOS. `desktop_drag` presses the left button, glides in 12 steps and releases; the button always comes up, even when a move fails.

After a step likh looks every 25 ms until what changed has held still for 90 ms, then returns the action plus what changed. A press that shows nothing yet gets 700 ms (a page may be asking its server), typing, scrolling and settings 250 ms, and a control that says "Loading" up to 4 s. Measured on the fixture window by `speed` (Windows release build, 2026-12-26, 10 presses per case): a median of 150 ms (146 to 166) for a press that shows at once, against 368 ms with the two fixed 150 ms waits before. A result that shows after 600 ms was missed 9 times out of 9 before and is reported 10 times out of 10 now.

```text
Pressed “Show details” in Fixture (UI Automation Invoke).
After it, in the same window: 1 changed, 2 unchanged:
+ b8x4es button "Details visible" 60,60 140x28
- b9v9tl button "Show details" 60,60 140x28
```

The change is measured from the last look the model was given, over every control, listed or not. When more than half changed, or a different window came to the front, the full look is returned instead.

The other open apps line lists up to 12 other apps that have a window, front to back, by the name `desktop_open` takes. Terminals and script hosts are left out.

Ids are the role's initial, four base-36 digits and a digit, from a hash of app, role, name, developer id and position among identical controls. The same control keeps its id across looks, so the overlay can keep pointing at it.

## Safety checks on every action

1. Something was observed less than 5 minutes ago (`Look first`).
2. The window in front is still the observed one: same handle, pid and process start time on Windows; same pid and `CFEqual` AX window on macOS. A window behind the others must still exist and not be minimized.
3. The person isn't driving: no keyboard or mouse input in the last 750 ms that wasn't likh's (GetLastInputInfo, CGEventSourceSecondsSinceLastEventType; no hooks). `advance` waits up to 20 s for them to finish and then carries on; `execute` alone refuses. Input just before an approved call counts as the approval itself.
4. The target is re-read live and must match: same pid, role, name, rect within 3 px, still not a password field, on screen, enabled.
5. Synthetic input only: the point is inside the confirmed window, on a display, and the window there belongs to the same app; no modifier key is held (so held Ctrl can't turn typing into shortcuts); on macOS, Secure Input is off.
6. Screenshots: refused while a password field has focus or Secure Input is on; every password field in the window is read fresh and painted black, and if that read fails there's no picture; ≤1280 px, JPEG q72; an all-black PrintWindow result is refused rather than sent.

## Source and tests

| File | What |
|---|---|
| `src/lib.rs` | `Desktop`: parsing, approval, guards, each step |
| `src/consent.rs` | what the person's own words can say yes to: sites, one person, taking it back |
| `src/run.rs` | `desktop_do`: several steps, names, waiting, who can say yes |
| `src/tools.rs` | Tool specs |
| `src/policy.rs` | Keys, risky names, links, app names, shells |
| `src/targets.rs` | Snapshot, stable ids, staleness, reading order |
| `src/geometry.rs` | Rects, displays, logical/native conversion |
| `src/image.rs` | Masking, shrinking, JPEG data URL |
| `src/takeover.rs` | The last-input check |
| `src/os/macos/ffi.rs` | Every macOS C call (`unsafe` only here), with `SAFETY` notes |
| `src/os/macos/mod.rs` | AX walk, AXPress/AXFocused/AXValue, Quartz events, capture, Launch Services |
| `src/look.rs` | The text a look returns, and the diff after an action |
| `src/os/windows/{uia,win32}.rs` | Every Windows call (`unsafe` only here and in the test fixture) |
| `src/os/windows/mod.rs` | UIA walk and patterns, SendInput, PrintWindow, Start menu apps |
| `src/os/unsupported.rs` | Linux: builds, every call fails with one message |

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test -j 2
cargo clippy --all-targets -- -D warnings
```

On Windows the tests include a fixture: the test process makes its own window (alpha 1/255, click-through, never activated, not on the taskbar) with a button, a checkbox, a field, a password field, a slider and a tree, then observes it, presses the button through Invoke (checks `WM_COMMAND` arrived, the foreground window didn't change, and the result lists the renamed button), ticks the checkbox and reads `checked` back under the same id, sets the slider through RangeValue (the slider itself reports the new position; out of range is refused), opens and closes the tree folder through ExpandCollapse (its child appears in the result), sets the field through ValuePattern, is refused typing into the password field, and captures the window to check its colour and that the password field is black. The same fixture, bound as a window behind the others with every guard on, is pressed, set and filled only after approval, and refuses every mouse and keyboard route. The fixture tests run behind the lock screen; `tests.rs` covers the lock itself, and only the picture test needs an unlocked screen (Windows draws nothing for it otherwise). No test sends keyboard or mouse input, moves focus, or captures anything but that window.
