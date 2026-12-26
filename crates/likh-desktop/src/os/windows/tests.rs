//! Windows tests. The fixture tests act only on the test's own transparent,
//! click-through window (`fixture.rs`): no SendInput, no focus changes, no
//! picture of anything but that window. The rest read system state only.

use serde_json::json;

use super::fixture::{self, Fixture};
use super::*;
use crate::{Ask, Desktop, Guards, Note, Run, Said, Turn, Yes};

/// The fixture tests share static fixture state: one at a time.
pub(super) static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(super) fn bound_to(fixture: &Fixture) -> Desktop {
    let mut d = Desktop::new();
    // The fixture is never in front and the person may be typing while the
    // tests run: these two guards are tested on their own elsewhere. So is the
    // lock (`tests.rs`); a fixture needs no unlocked screen.
    d.guards = Guards { foreground: false, input: false };
    d.locked = || false;
    let _dpi = d.os.thread_scope();
    let window = d.os.window_for_test(fixture.hwnd).expect("fixture window");
    d.observe_window(window, false, None, false, 80).expect("observe the fixture");
    d
}

/// The fixture as a window the person asked for by name while another app is
/// in front, which is where it really is. Every guard is on.
fn behind(fixture: &Fixture) -> Desktop {
    let mut d = Desktop::new();
    d.locked = || false;
    let _dpi = d.os.thread_scope();
    let window = d.os.window_for_test(fixture.hwnd).expect("fixture window");
    let out = d.observe_window(window, true, None, false, 80).expect("observe the fixture");
    assert!(out[0]["text"].as_str().is_some_and(|t| t.contains("\nNot in front: ")), "{out:?}");
    d
}

fn plain_field(d: &Desktop) -> String {
    d.bound
        .as_ref()
        .and_then(|b| b.targets.iter().find(|t| t.snap.role == "textfield" && !t.snap.secure))
        .map(|t| t.id.clone())
        .expect("a plain field")
}

fn targets(d: &Desktop) -> Vec<(String, &'static str, String)> {
    d.bound
        .as_ref()
        .map(|b| b.targets.iter().map(|t| (t.id.clone(), t.snap.role, t.snap.name.clone())).collect())
        .unwrap_or_default()
}

pub(super) fn id_of(d: &Desktop, role: &str, name: &str) -> String {
    targets(d)
        .into_iter()
        .find(|(_, r, n)| *r == role && n == name)
        .map(|(id, _, _)| id)
        .unwrap_or_else(|| panic!("no {role} {name:?} in {:?}", targets(d)))
}

#[test]
fn observing_the_fixture_lists_its_controls_and_never_its_password() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = Desktop::new();
    d.guards = Guards { foreground: false, input: false };
    let _dpi = d.os.thread_scope();
    let window = d.os.window_for_test(fx.hwnd).expect("fixture window");
    let out = d.observe_window(window, false, None, false, 80).expect("observe");
    let text = out[0]["text"].as_str().expect("one text item").to_string();
    assert!(!text.contains("hunter2"), "a password value leaked: {text}");
    let lines: Vec<&str> = text.lines().collect();
    let button = lines.iter().find(|l| l.contains(" button \"Show details\" ")).expect("the button is listed");
    let fields: Vec<&&str> = lines.iter().filter(|l| l.split(' ').nth(1) == Some("textfield")).collect();
    assert_eq!(fields.len(), 2, "{text}");
    assert!(fields.iter().any(|f| f.contains(" = \"hello\" ") && !f.contains("password")), "{text}");
    assert!(fields.iter().any(|f| f.contains(" password ") && !f.contains(" = ")), "{text}");
    assert!(text.contains("\nUnits: ") && text.contains("\nDisplays: "), "{text}");
    assert!(lines.iter().any(|l| l.contains(" checkbox \"Remember me\" unchecked ")), "{text}");
    // Rects are logical and inside the fixture window.
    let win = d.window_rect().expect("bound window");
    let r = d.target(button.split(' ').next().unwrap_or_default()).expect("target by id").rect;
    assert!(r.x >= win.x && r.y >= win.y && r.x + r.w <= win.x + win.w + 1.0, "{r:?} in {win:?}");
    assert!(r.w > 50.0 && r.h > 10.0, "{r:?}");
}

#[test]
fn the_same_fixture_gets_the_same_ids_on_every_look() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let first = targets(&bound_to(&fx));
    let second = targets(&bound_to(&fx));
    assert!(!first.is_empty());
    assert_eq!(first, second);
}

#[test]
fn pressing_a_button_uses_invoke_and_the_fixture_sees_the_click_without_focus_moving() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = bound_to(&fx);
    assert!(!fx.activated());
    let id = id_of(&d, "button", "Show details");
    let position = d.annotation_rect(&id).expect("drawing on a live target");
    assert!(position.w > 10. && position.h > 5.);
    let args = json!({"target": id});
    // A named, semantic, harmless press runs without asking.
    assert_eq!(d.approval("desktop_click", &args), Ok(None));
    let out = d.execute("desktop_click", &args).expect("press");
    let text = out[0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("UI Automation Invoke"), "{text}");
    // The result already says what the press changed: the button renamed itself.
    assert!(text.contains("After it, in the same window:"), "{text}");
    assert!(text.contains("+ ") && text.contains("button \"Details visible\""), "{text}");
    let deadline = Instant::now() + Duration::from_secs(2);
    while !fx.clicked() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(fx.clicked(), "the fixture got WM_COMMAND");
    // Windows can report no foreground window during someone else's app
    // switch. Verify this process never took focus, even transiently.
    assert!(!fx.activated(), "the fixture became the foreground window");
    assert_ne!(win32::foreground().map(win32::raw), Some(fx.hwnd));
    // The old id is gone from the new look and fails closed.
    let err = d.execute("desktop_click", &args).unwrap_err();
    assert!(err.contains("No target"), "{err}");
    assert!(d.annotation_rect(&id).is_err(), "stale drawing target");
}

#[test]
fn replacing_a_fields_text_asks_then_sets_it_through_its_value() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = bound_to(&fx);
    let field = targets(&d).into_iter().find(|(_, r, _)| *r == "textfield").map(|(id, _, _)| id).expect("a field");
    let plain = d
        .bound
        .as_ref()
        .and_then(|b| b.targets.iter().find(|t| t.snap.role == "textfield" && !t.snap.secure))
        .map(|t| t.id.clone())
        .unwrap_or(field);
    let args = json!({"target": plain, "text": "from likh", "replace": true});
    let ask = d.approval("desktop_type", &args).expect("approval").expect("replace asks");
    assert!(ask.starts_with("Replace the text in"), "{ask}");
    d.execute("desktop_type", &args).expect("set value");
    assert_eq!(fx.text(fixture::FIELD_ID), "from likh");
    assert_eq!(fx.text(fixture::PASSWORD_ID), "hunter2", "the password field is untouched");
}

#[test]
fn typing_into_the_password_field_is_refused() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = bound_to(&fx);
    let secret = d
        .bound
        .as_ref()
        .and_then(|b| b.targets.iter().find(|t| t.snap.secure))
        .map(|t| t.id.clone())
        .expect("the password field");
    let args = json!({"target": secret, "text": "x"});
    let err = d.approval("desktop_type", &args).unwrap_err();
    assert!(err.contains("password"), "{err}");
    assert!(d.execute("desktop_type", &args).unwrap_err().contains("password"));
    assert_eq!(fx.text(fixture::PASSWORD_ID), "hunter2");
}

#[test]
fn a_picture_of_the_fixture_shows_its_pixels_with_the_password_field_blacked_out() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let d = bound_to(&fx);
    let _dpi = d.os.thread_scope();
    let bound = d.bound.as_ref().expect("bound");
    let (pixels, masked) = d.masked_capture(&bound.window, &bound.window.rect).expect("capture the fixture");
    assert_eq!(masked, 1);
    let at = |x: usize, y: usize| {
        let i = (y * pixels.w + x) * 4;
        [pixels.bgra[i], pixels.bgra[i + 1], pixels.bgra[i + 2]]
    };
    // A corner of the background, away from every control.
    let bg = at(pixels.w - 10, pixels.h - 10);
    for (got, want) in bg.iter().zip(fixture::BACKGROUND_BGR) {
        assert!(got.abs_diff(want) <= 8, "background {bg:?}");
    }
    let secret = bound.targets.iter().find(|t| t.snap.secure).expect("password field");
    let kx = pixels.w as f64 / bound.window.rect.w;
    let (cx, cy) = secret.snap.rect.center();
    let px = ((cx - bound.window.rect.x) * kx) as usize;
    let py = ((cy - bound.window.rect.y) * kx) as usize;
    assert_eq!(at(px, py), [0, 0, 0], "the password field is black");
}

#[test]
fn displays_are_physical_with_a_scale_and_one_primary() {
    let os = Os::new();
    let _dpi = os.thread_scope();
    let displays = os.displays().expect("displays");
    assert_eq!(displays.iter().filter(|d| d.primary).count(), 1);
    for d in &displays {
        assert!(d.native.w >= 320.0 && (1.0..=5.0).contains(&d.scale), "{d:?}");
        assert_eq!(d.native_per_logical, d.scale);
    }
}

#[test]
fn shells_in_the_start_menu_are_refused_and_lookups_only_read() {
    let os = Os::new();
    for name in ["Command Prompt", "Windows PowerShell"] {
        if let Err(e) = os.find_installed(name) {
            assert!(e.contains("runs commands"), "{name}: {e}");
        }
    }
    assert!(os.find_installed("No Such App 7f3a").expect("lookup runs").is_none());
    assert!(os.running_app("No Such App 7f3a").expect("lookup runs").is_none());
}

#[test]
fn the_input_clock_reads() {
    assert!(Os::new().since_last_input().is_some());
}

#[test]
fn crop_takes_the_region_from_a_printwindow_bitmap_and_refuses_black() {
    let mut bgra = vec![0u8; 10 * 10 * 4];
    for p in bgra.as_chunks_mut::<4>().0 {
        p.copy_from_slice(&[1, 2, 3, 0]);
    }
    let full = Pixels::new(10, 10, bgra).expect("pixels");
    let outer = Rect::new(100.0, 100.0, 10.0, 10.0);
    let part = crop(&full, &outer, &Rect::new(102.0, 103.0, 4.0, 5.0), 1.0).expect("crop");
    assert_eq!((part.w, part.h), (4, 5));
    assert_eq!(&part.bgra[..4], &[1, 2, 3, 255]);
    // A DPI-unaware window draws at half size on a 200% display.
    let half = crop(&full, &outer, &Rect::new(100.0, 100.0, 10.0, 10.0), 0.5).expect("crop");
    assert_eq!((half.w, half.h), (5, 5));
    assert!(crop(&full, &outer, &Rect::new(200.0, 200.0, 4.0, 4.0), 1.0).is_err());
    let black = Pixels::new(4, 4, vec![0; 64]).expect("pixels");
    assert!(crop(&black, &Rect::new(0.0, 0.0, 4.0, 4.0), &Rect::new(0.0, 0.0, 4.0, 4.0), 1.0).is_err());
}

#[test]
fn every_key_likh_can_parse_has_a_windows_key_code() {
    for name in [
        "a",
        "z",
        "0",
        "9",
        "-",
        "=",
        "[",
        "]",
        "\\",
        ";",
        "'",
        ",",
        ".",
        "/",
        "`",
        "enter",
        "tab",
        "esc",
        "space",
        "backspace",
        "delete",
        "insert",
        "home",
        "end",
        "pageup",
        "pagedown",
        "up",
        "down",
        "left",
        "right",
        "f1",
        "f24",
    ] {
        let combo = crate::policy::parse_combo(name).expect(name);
        assert!(vk(combo.key).is_some(), "{name}");
    }
    assert_eq!(vk(Key::Char('s')), Some((0x53, false)));
    assert_eq!(vk(Key::Left), Some((0x25, true)));
}

#[test]
fn file_stems_ignore_folders_and_exe() {
    assert_eq!(file_stem("C:\\Program Files\\Microsoft Office\\WINWORD.EXE"), "winword");
    assert_eq!(file_stem("{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\notepad.exe"), "notepad");
    assert_eq!(
        file_stem("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
        "microsoft.windowscalculator_8wekyb3d8bbwe!app"
    );
}

#[test]
fn stop_between_approval_and_execution_prevents_the_actual_native_write() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut d = bound_to(&fx).with_cancellation(flag.clone());
    let field = d
        .bound
        .as_ref()
        .expect("bound")
        .targets
        .iter()
        .find(|t| t.snap.role == "textfield" && !t.snap.secure)
        .expect("field");
    let args = json!({"target":field.id,"text":"must never appear","replace":true});
    assert!(d.approval("desktop_type", &args).expect("plan").is_some());
    flag.store(true, std::sync::atomic::Ordering::Release);
    assert!(d.execute("desktop_type", &args).unwrap_err().contains("stopped"));
    let d = bound_to(&fx);
    let field = d
        .bound
        .as_ref()
        .expect("bound")
        .targets
        .iter()
        .find(|t| t.snap.role == "textfield" && !t.snap.secure)
        .expect("field");
    assert_eq!(d.os.value(&field.element).as_deref(), Some("hello"));
}

#[test]
fn ticking_a_checkbox_reports_it_checked_and_keeps_its_id() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = bound_to(&fx);
    let id = id_of(&d, "checkbox", "Remember me");
    let args = json!({"target": id});
    assert_eq!(d.approval("desktop_click", &args), Ok(None));
    let out = d.execute("desktop_click", &args).expect("tick");
    let text = out[0]["text"].as_str().unwrap_or_default();
    assert!(text.contains(&format!("+ {id} checkbox \"Remember me\" checked ")), "{text}");
    assert!(!fx.activated(), "the fixture became the foreground window");
    // Same id after the change, so it can be pressed again straight away.
    let out = d.execute("desktop_click", &args).expect("untick");
    let text = out[0]["text"].as_str().unwrap_or_default();
    assert!(text.contains(&format!("+ {id} checkbox \"Remember me\" unchecked ")), "{text}");
}

#[test]
fn a_slider_is_set_to_a_number_inside_its_range() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = bound_to(&fx);
    let id = targets(&d).into_iter().find(|(_, r, _)| *r == "slider").map(|(id, _, _)| id).expect("a slider");
    let args = json!({"target": id, "value": 40});
    assert_eq!(d.approval("desktop_set", &args), Ok(None));
    let out = d.execute("desktop_set", &args).expect("set");
    let text = out[0]["text"].as_str().unwrap_or_default();
    assert!(
        text.starts_with("Set the unnamed control to 40 in ") && text.contains("UI Automation RangeValue"),
        "{text}"
    );
    assert_eq!(fx.slider(), "40");
    let err = d.execute("desktop_set", &json!({"target": id, "value": 500})).unwrap_err();
    assert!(err.contains("0 to 100"), "{err}");
    assert_eq!(fx.slider(), "40");
    // A number never goes into a text field this way.
    let field = targets(&d).into_iter().find(|(_, r, _)| *r == "textfield").map(|(id, _, _)| id).expect("a field");
    let err = d.approval("desktop_set", &json!({"target": field, "value": 3})).unwrap_err();
    assert!(err.contains("only sliders and spinners"), "{err}");
    assert!(!fx.activated(), "the fixture became the foreground window");
}

#[test]
fn a_tree_folder_opens_and_closes_and_the_result_says_so() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = bound_to(&fx);
    let id = id_of(&d, "treeitem", "Inbox");
    assert!(d.bound.as_ref().is_some_and(|b| b.lines.iter().any(|l| l.id == id && l.text.contains(" collapsed "))));
    let open = d.execute("desktop_set", &json!({"target": id, "expanded": true})).expect("expand");
    let text = open[0]["text"].as_str().unwrap_or_default();
    assert!(text.contains(&format!("+ {id} treeitem \"Inbox\" expanded ")), "{text}");
    assert!(text.contains("treeitem \"Drafts\""), "the folder's child shows up: {text}");
    let shut = d.execute("desktop_set", &json!({"target": id, "expanded": false})).expect("collapse");
    let text = shut[0]["text"].as_str().unwrap_or_default();
    assert!(text.contains(&format!("+ {id} treeitem \"Inbox\" collapsed ")), "{text}");
    // A leaf has nothing to open.
    let open = d.execute("desktop_set", &json!({"target": id, "expanded": true})).expect("expand again");
    assert!(open[0]["text"].as_str().is_some_and(|t| t.contains("Drafts")));
    let leaf = id_of(&d, "treeitem", "Drafts");
    let err = d.execute("desktop_set", &json!({"target": leaf, "expanded": true})).unwrap_err();
    assert!(err.contains("nothing inside"), "{err}");
    assert!(!fx.activated(), "the fixture became the foreground window");
}

#[test]
fn a_window_behind_is_used_through_its_own_controls_after_asking() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = behind(&fx);
    let id = id_of(&d, "button", "Show details");
    let args = json!({"target": id});
    // The same press runs without asking when the person can see the window.
    let ask = d.approval("desktop_click", &args).expect("plan").expect("a press out of sight asks");
    assert!(ask.starts_with("Click “Show details” in ") && ask.ends_with(", behind your other windows?"), "{ask}");
    let out = d.execute("desktop_click", &args).expect("press");
    let text = out[0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("UI Automation Invoke") && text.contains("button \"Details visible\""), "{text}");
    assert!(text.contains("After it, in the same window:"), "{text}");
    assert!(fx.clicked());

    // Without that answer it doesn't run.
    let slider = targets(&d).into_iter().find(|(_, r, _)| *r == "slider").map(|(id, _, _)| id).expect("a slider");
    let args = json!({"target": slider, "value": 40});
    assert!(d.execute("desktop_set", &args).unwrap_err().starts_with("This needs the person's approval first"));
    assert_eq!(fx.slider(), "0");
    assert!(d.approval("desktop_set", &args).is_ok_and(|ask| ask.is_some()));
    d.execute("desktop_set", &args).expect("set");
    assert_eq!(fx.slider(), "40");
    assert!(!fx.activated(), "the fixture became the foreground window");
}

#[test]
fn text_goes_into_a_field_behind_only_by_replacing_it_or_when_its_empty() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = behind(&fx);
    let field = plain_field(&d);
    let err = d.approval("desktop_type", &json!({"target": field, "text": "more"})).unwrap_err();
    assert!(err.contains("isn't empty"), "{err}");
    assert_eq!(fx.text(fixture::FIELD_ID), "hello");

    for (args, want) in [
        (json!({"target": field, "text": "from likh", "replace": true}), "from likh"),
        (json!({"target": field, "text": "", "replace": true}), ""),
    ] {
        // An empty text is refused by the tool itself, so clear it directly.
        if want.is_empty() {
            let bound = d.bound.as_ref().expect("bound");
            let target = bound.targets.iter().find(|t| t.id == field).expect("field");
            assert_eq!(d.os.set_value(&target.element, ""), Ok(true));
            continue;
        }
        assert!(d.approval("desktop_type", &args).expect("plan").is_some());
        d.execute("desktop_type", &args).expect("replace");
        assert_eq!(fx.text(fixture::FIELD_ID), want);
    }
    let args = json!({"target": field, "text": "first words"});
    let ask = d.approval("desktop_type", &args).expect("plan").expect("asks");
    assert!(ask.starts_with("Type into ") && ask.contains("behind your other windows"), "{ask}");
    d.execute("desktop_type", &args).expect("fill the empty field");
    assert_eq!(fx.text(fixture::FIELD_ID), "first words");
    assert_eq!(fx.text(fixture::PASSWORD_ID), "hunter2");
    assert!(!fx.activated(), "the fixture became the foreground window");
}

#[test]
fn the_mouse_and_keyboard_never_go_to_a_window_behind() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = behind(&fx);
    let button = id_of(&d, "button", "Show details");
    let at = d.target(&button).expect("target").rect;
    let (x, y) = at.center();
    for (name, args) in [
        ("desktop_click", json!({"x": x, "y": y})),
        ("desktop_click", json!({"target": button, "button": "right"})),
        ("desktop_click", json!({"target": button, "clicks": 2})),
        ("desktop_click", json!({"target": plain_field(&d)})),
        ("desktop_type", json!({"text": "hi"})),
        ("desktop_key", json!({"keys": "tab"})),
        ("desktop_key", json!({"keys": "tab", "target": button})),
        ("desktop_scroll", json!({"direction": "down"})),
        ("desktop_scroll", json!({"direction": "down", "x": x, "y": y})),
        ("desktop_scroll", json!({"direction": "down", "target": button})),
        ("desktop_drag", json!({"target": button, "to_x": x, "to_y": y})),
    ] {
        let err = d.execute(name, &args).unwrap_err();
        assert!(err.contains("isn't in front"), "{name} {args}: {err}");
    }
    assert!(!fx.clicked());
    assert_eq!(fx.text(fixture::FIELD_ID), "hello");
    // Nothing is drawn over the app that covers it.
    assert!(d.annotation_rect(&button).unwrap_err().contains("under another window"));
    assert_eq!(d.aim("desktop_click", &json!({"target": button})), None);
}

#[test]
fn a_window_behind_that_closed_is_not_acted_on() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = behind(&fx);
    let args = json!({"target": id_of(&d, "button", "Show details")});
    drop(fx);
    let err = d.execute("desktop_click", &args).unwrap_err();
    assert!(err.contains("closed or minimized"), "{err}");
}

#[test]
fn the_pointer_aims_at_the_control_a_call_will_use() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let d = bound_to(&fx);
    let button = id_of(&d, "button", "Show details");
    let at = d.annotation_rect(&button).expect("rect");
    let aim = d.aim("desktop_click", &json!({"target": button})).expect("a place");
    assert_eq!((aim.from, aim.to), (None, at.center()));
    assert!((1.0..=5.0).contains(&aim.unit), "{aim:?}");
    let drag = d.aim("desktop_drag", &json!({"target": button, "to_target": plain_field(&d)})).expect("two places");
    assert_eq!(drag.from, Some(at.center()));
    assert_ne!(drag.from, Some(drag.to));
    for (name, args) in [
        ("desktop_observe", json!({})),
        ("desktop_key", json!({"keys": "tab"})),
        ("desktop_click", json!({"target": "b00000"})),
    ] {
        assert_eq!(d.aim(name, &args), None, "{name}");
    }
}

/// Run these steps to the end or to the first question.
fn run(d: &mut Desktop, steps: serde_json::Value) -> (Run, Turn, Vec<Note>) {
    let mut run = Run::parse(&json!({"steps": steps})).expect("steps");
    let mut notes = Vec::new();
    let turn = d.advance(&mut run, None, &mut |n| notes.push(n));
    (run, turn, notes)
}

fn answer(turn: Turn) -> Result<String, String> {
    match turn {
        Turn::Ask(ask) => panic!("it asked: {ask:?}"),
        Turn::Done(out) => out.map(|items| items[0]["text"].as_str().unwrap_or_default().to_owned()),
    }
}

fn asked(turn: Turn) -> Ask {
    match turn {
        Turn::Ask(ask) => ask,
        Turn::Done(out) => panic!("it didn't ask: {out:?}"),
    }
}

#[test]
fn several_steps_run_in_one_call_by_name_and_wait_for_what_is_not_there_yet() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = bound_to(&fx);
    fx.answer_after("500");
    let slider = targets(&d).into_iter().find(|(_, r, _)| *r == "slider").map(|(id, _, _)| id).expect("a slider");
    let (_, turn, notes) = run(
        &mut d,
        json!([
            {"do": "click", "target": "Show details"},
            // Not on screen until half a second after the first step.
            {"do": "wait", "target": "Details visible"},
            {"do": "click", "target": "remember me"},
            {"do": "set", "target": slider, "value": 40},
        ]),
    );
    let text = answer(turn).expect("every step runs");
    assert_eq!((fx.clicked(), fx.slider().as_str()), (true, "40"), "{text}");
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with("Pressed “Show details” in "), "{text}");
    assert_eq!(lines[1], "“Details visible” is there.");
    assert!(lines[2].starts_with("Pressed “Remember me” in "), "{text}");
    assert!(lines[3].starts_with("Set the unnamed control to 40 in "), "{text}");
    // What changed is measured from the look the model had, not the last step.
    assert!(text.contains("+ ") && text.contains("button \"Details visible\""), "{text}");
    assert!(text.contains("checkbox \"Remember me\" checked"), "{text}");
    assert_eq!(notes.iter().filter(|n| matches!(n, Note::Aim(_))).count(), 3, "{notes:?}");
    assert!(!fx.activated(), "the fixture became the foreground window");
}

#[test]
fn a_run_stops_at_the_first_step_that_cannot_run_and_says_where() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = bound_to(&fx);
    let secret = d.bound.as_ref().and_then(|b| b.targets.iter().find(|t| t.snap.secure)).map(|t| t.id.clone());
    let (_, turn, _) = run(
        &mut d,
        json!([
            {"do": "click", "target": "Remember me"},
            {"do": "type", "target": secret, "text": "x"},
            {"do": "click", "target": "Show details"},
        ]),
    );
    let why = answer(turn).expect_err("the password step stops it");
    assert!(why.starts_with("Stopped at step 2 of 3 (type “"), "{why}");
    assert!(why.contains("never types passwords") && why.contains("Not done: click “Show details”."), "{why}");
    assert!(why.contains("Done before it, don't repeat: Pressed “Remember me”"), "{why}");
    // The screen as it is now goes along, so the model needn't ask.
    assert!(why.contains("checkbox \"Remember me\" checked"), "{why}");
    assert!(!fx.clicked() && fx.text(fixture::PASSWORD_ID) == "hunter2");
}

#[test]
fn a_name_that_fits_two_controls_is_never_guessed() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    fx.rename(fixture::CHECKBOX_ID, "Show details");
    let mut d = bound_to(&fx);
    let (_, turn, _) = run(&mut d, json!([{"do": "click", "target": "Show details"}]));
    let why = answer(turn).expect_err("two fit");
    assert!(why.starts_with("2 controls are called “Show details”. Use the id"), "{why}");
    assert!(why.contains("button \"Show details\"") && why.contains("checkbox \"Show details\""), "{why}");
    assert!(!fx.clicked());
}

#[test]
fn replacing_text_stops_the_run_until_the_person_says_yes_to_that_step() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = bound_to(&fx);
    let field = plain_field(&d);
    let steps = json!([
        {"do": "click", "target": "Remember me"},
        {"do": "type", "target": field, "text": "new words", "replace": true},
        {"do": "click", "target": "Show details"},
    ]);
    let (mut going, turn, _) = run(&mut d, steps);
    let ask = asked(turn);
    assert!(ask.text.starts_with("Replace the text in ") && ask.said.is_none(), "{ask:?}");
    assert_eq!(fx.text(fixture::FIELD_ID), "hello");
    assert!(!fx.clicked());
    // Yes: this step runs, and the ones after it.
    let text = answer(d.advance(&mut going, Some(Yes::Tap), &mut |_| {})).expect("the rest runs");
    assert_eq!(fx.text(fixture::FIELD_ID), "new words", "{text}");
    assert!(fx.clicked() && text.starts_with("Pressed “Remember me” in "), "{text}");
}

#[test]
fn a_draft_in_an_empty_field_needs_no_tap() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    fx.rename(fixture::FIELD_ID, "");
    let mut d = bound_to(&fx);
    let field = plain_field(&d);
    let (_, turn, _) = run(&mut d, json!([{"do": "type", "target": field, "text": "a draft", "replace": true}]));
    answer(turn).expect("it runs");
    assert_eq!(fx.text(fixture::FIELD_ID), "a draft");
}

/// The fixture as a chat with one person, with a message likh just wrote.
fn chat(title: &str) -> (Fixture, Desktop) {
    let fx = Fixture::start();
    fx.rename(fixture::FIELD_ID, "");
    fx.rename(0, title);
    fx.rename(fixture::BUTTON_ID, "Send (Ctrl+Enter)");
    let mut d = bound_to(&fx);
    let field = plain_field(&d);
    let (_, turn, _) = run(&mut d, json!([{"do": "type", "target": field, "text": "see you at 5", "replace": true}]));
    answer(turn).expect("the draft");
    (fx, d)
}

#[test]
fn a_message_to_one_named_person_counts_down_and_shows_what_goes() {
    let _serial = SERIAL.lock();
    let (fx, mut d) = chat("Sam Carter - Chat");
    let send = |to: &str| json!([{"do": "click", "target": "Send", "to": to}]);
    let (mut going, turn, _) = run(&mut d, send("Sam"));
    let ask = asked(turn);
    assert!(ask.text.starts_with("Sending to Sam in ") && ask.text.ends_with(": “see you at 5”"), "{ask:?}");
    assert_eq!(ask.said, Some(Said::Person { name: "Sam".into(), chat: "Sam Carter Chat".into() }));
    assert!(!fx.clicked(), "nothing goes before the countdown ends");
    answer(d.advance(&mut going, Some(Yes::Words), &mut |_| {})).expect("sent");
    assert!(fx.clicked());
}

/// The person has 5 seconds, and may use them.
#[test]
fn a_message_that_changed_during_the_countdown_isnt_sent() {
    let _serial = SERIAL.lock();
    for change in ["another chat", "another message"] {
        for yes in [Yes::Words, Yes::Tap] {
            let (fx, mut d) = chat("Sam Carter - Chat");
            let (mut going, turn, _) = run(&mut d, json!([{"do": "click", "target": "Send", "to": "Sam"}]));
            asked(turn);
            match change {
                "another chat" => fx.rename(0, "Priya Patel - Chat"),
                _ => fx.rename(fixture::FIELD_ID, "see you at 5, and bring my money"),
            }
            let why = answer(d.advance(&mut going, Some(yes), &mut |_| {})).expect_err("it went");
            assert!(why.contains("changed"), "{change}: {why}");
            assert!(!fx.clicked(), "{change}");
        }
    }
}

#[test]
fn typing_over_what_likh_selected_asks_and_so_does_a_tab_out_of_the_field() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = bound_to(&fx);
    let field = plain_field(&d);
    d.selected = true;
    let (_, turn, _) = run(&mut d, json!([{"do": "type", "target": field, "text": "gone"}]));
    assert!(asked(turn).text.starts_with("Replace the text in "));
    d.selected = false;
    let (_, turn, _) = run(&mut d, json!([{"do": "type", "target": field, "text": "name\tsecret"}]));
    assert!(asked(turn).text.starts_with("Type into "));
    assert_eq!(fx.text(fixture::FIELD_ID), "hello");
}

#[test]
fn a_point_on_a_control_that_moved_asks_again() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let d = bound_to(&fx);
    let _dpi = d.os.thread_scope();
    let bound = d.bound.as_ref().expect("a look");
    let (x, y) = bound.targets.iter().find(|t| t.snap.name == "Show details").expect("the button").snap.rect.center();
    let there = |d: &Desktop| d.is_harmless(bound, Desktop::under(bound, x, y).expect("a control"), 1);
    assert!(there(&d));
    fx.rename(fixture::BUTTON_ID, "Hide details");
    assert!(!there(&d), "it isn't the control likh saw");
}

#[test]
fn a_run_past_its_deadline_starts_no_new_step() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = bound_to(&fx);
    let mut late = Run::parse(&json!({"steps": [{"do": "click", "target": "Show details"}]})).expect("steps");
    late = late.until(Instant::now() - Duration::from_millis(1));
    assert!(answer(d.advance(&mut late, None, &mut |_| {})).is_err());
    assert!(!fx.clicked());
}

#[test]
fn every_other_send_still_needs_a_tap() {
    let _serial = SERIAL.lock();
    for (title, to, why) in [
        ("Sam Carter - Chat", None, "nobody was named"),
        ("Priya Patel - Chat", Some("Sam"), "the open chat is someone else's"),
        ("Sam, Priya and 3 others - Chat", Some("Sam"), "a group"),
        ("Sam Carter - Chat", Some("everyone"), "not one person"),
        ("Sam Carter - PayPal", Some("Sam"), "it could be money"),
        ("Note for Sam - Outlook", Some("Sam"), "a mail's title isn't whom it goes to"),
    ] {
        let (fx, mut d) = chat(title);
        let (_, turn, _) = run(&mut d, json!([{"do": "click", "target": "Send", "to": to}]));
        let ask = asked(turn);
        assert!(ask.said.is_none() && ask.text.starts_with("Click “Send (Ctrl+Enter)” in "), "{why}: {ask:?}");
        assert!(!fx.clicked(), "{why}");
    }
}

#[test]
fn likh_waits_while_the_person_uses_the_mouse_and_then_carries_on() {
    let _serial = SERIAL.lock();
    let fx = Fixture::start();
    let mut d = bound_to(&fx);
    d.guards.input = true;
    // The person moves the mouse for 300 ms, then lets go.
    static BUSY: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    *BUSY.lock().expect("clock") = Some(Instant::now() + Duration::from_millis(300));
    d.last_input = |_| {
        let until = (*BUSY.lock().ok()?)?;
        Some(Instant::now().checked_duration_since(until).unwrap_or_default())
    };
    let at = Instant::now();
    let (_, turn, notes) = run(&mut d, json!([{"do": "click", "target": "Show details"}]));
    answer(turn).expect("it carries on");
    assert!(at.elapsed() >= Duration::from_millis(1050), "750 ms after the last input: {:?}", at.elapsed());
    assert!(fx.clicked());
    assert_eq!(notes[..2], [Note::Paused, Note::Resumed]);
    // Stop is heard while it waits.
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut d = d.with_cancellation(flag.clone());
    *BUSY.lock().expect("clock") = Some(Instant::now() + Duration::from_secs(60));
    let mut going = Run::parse(&json!({"steps": [{"do": "click", "target": "Remember me"}]})).expect("steps");
    let turn = d.advance(&mut going, None, &mut |_| flag.store(true, std::sync::atomic::Ordering::Release));
    assert_eq!(answer(turn), Err("Live stopped.".into()));
}
