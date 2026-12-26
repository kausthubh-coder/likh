//! The Desktop contract as the parent uses it: parse, approval, refusal.
//! Nothing here clicks, types, captures or opens anything.

use serde_json::json;

use super::*;

/// These tests are about the contract, whatever state this computer is in.
fn unlocked() -> Desktop {
    let mut d = Desktop::new();
    d.locked = || false;
    d
}

#[test]
fn a_locked_screen_refuses_every_tool_at_approval_and_execute() {
    let mut d = Desktop::new();
    d.locked = || true;
    for (name, args) in [
        ("desktop_observe", json!({})),
        ("desktop_screenshot", json!({})),
        ("desktop_click", json!({"target": "b12345"})),
        ("desktop_type", json!({"text": "hi"})),
        ("desktop_key", json!({"keys": "tab"})),
        ("desktop_scroll", json!({"direction": "down"})),
        ("desktop_set", json!({"target": "i12345", "expanded": true})),
        ("desktop_drag", json!({"target": "b12345", "to_x": 10, "to_y": 10})),
        ("desktop_open", json!({"url": "https://example.com/a"})),
    ] {
        assert_eq!(d.approval(name, &args), Err(LOCKED.into()), "{name}");
        assert_eq!(d.execute(name, &args), Err(LOCKED.into()), "{name}");
    }
    // An approval given before the lock doesn't run behind it.
    let link = json!({"url": "https://example.com/a"});
    d.locked = || false;
    assert!(d.approval("desktop_open", &link).is_ok_and(|ask| ask.is_some()));
    d.locked = || true;
    assert_eq!(d.execute("desktop_open", &link), Err(LOCKED.into()));
    // Bad arguments are still named: the model can't mistake them for the lock.
    assert_eq!(d.execute("desktop_shell", &json!({})), Err("no tool named desktop_shell".into()));
}

/// What this computer says right now. Run it both ways by hand:
/// `LIKH_EXPECT_LOCKED=1` with the lock screen up, `=0` at the desktop.
#[test]
#[ignore = "set LIKH_EXPECT_LOCKED to 1 or 0 to say which state the screen is in"]
fn the_real_lock_screen_is_read() {
    let expected = match std::env::var("LIKH_EXPECT_LOCKED").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => panic!("set LIKH_EXPECT_LOCKED to 1 or 0"),
    };
    assert_eq!(screen_locked(), expected);
    let mut d = Desktop::new();
    let looked = d.execute("desktop_observe", &json!({}));
    assert_eq!(looked == Err(LOCKED.into()), expected, "{looked:?}");
}

#[test]
fn every_tool_rejects_unknown_names_and_arguments() {
    let mut d = unlocked();
    assert_eq!(d.execute("desktop_shell", &json!({})), Err("no tool named desktop_shell".into()));
    let err = d.execute("desktop_observe", &json!({"bogus": 1})).unwrap_err();
    assert!(err.starts_with("unknown argument \"bogus\""), "{err}");
    assert!(d.execute("desktop_observe", &json!("text")).is_err());
}

#[test]
fn arguments_are_checked_before_anything_touches_the_os() {
    let d = unlocked();
    let cases = [
        ("desktop_click", json!({})),
        ("desktop_click", json!({"target": "b1", "x": 1, "y": 2})),
        ("desktop_click", json!({"x": 1})),
        ("desktop_click", json!({"target": "b1", "button": "back"})),
        ("desktop_click", json!({"target": "b1", "clicks": 4})),
        ("desktop_set", json!({"expanded": true})),
        ("desktop_set", json!({"target": "s1"})),
        ("desktop_set", json!({"target": "s1", "expanded": true, "value": 3})),
        ("desktop_set", json!({"target": "s1", "expanded": "yes"})),
        ("desktop_set", json!({"target": "s1", "value": "loud"})),
        ("desktop_drag", json!({"target": "b1"})),
        ("desktop_drag", json!({"x": 1, "y": 2, "to_x": 3})),
        ("desktop_drag", json!({"target": "b1", "x": 1, "y": 2, "to_target": "b2"})),
        ("desktop_type", json!({"target": "t1"})),
        ("desktop_type", json!({"text": ""})),
        ("desktop_type", json!({"text": "a\u{1b}[2J"})),
        ("desktop_key", json!({"keys": "ctrl+nope"})),
        ("desktop_key", json!({"keys": "tab", "repeat": 21})),
        ("desktop_scroll", json!({"direction": "sideways"})),
        ("desktop_scroll", json!({"direction": "up", "amount": 0})),
        ("desktop_scroll", json!({"direction": "up", "x": 4})),
        ("desktop_scroll", json!({"direction": "up", "target": "l1", "x": 4, "y": 5})),
        ("desktop_open", json!({})),
        ("desktop_open", json!({"app": "Notes", "url": "https://a.b"})),
        ("desktop_open", json!({"app": "C:\\Windows\\System32\\cmd.exe"})),
        ("desktop_open", json!({"url": "file:///etc/passwd"})),
        ("desktop_observe", json!({"max_targets": 500})),
        ("desktop_observe", json!({"app": "C:\\Windows\\notepad.exe"})),
    ];
    for (name, args) in cases {
        assert!(d.approval(name, &args).is_err(), "{name} {args}");
    }
}

#[test]
fn terminals_and_script_hosts_never_open() {
    let d = unlocked();
    for app in ["Terminal", "powershell", "cmd", "iTerm2", "wt"] {
        let err = d.approval("desktop_open", &json!({"app": app})).unwrap_err();
        assert!(err.contains("runs commands"), "{app}: {err}");
        // Nor is one read or used from behind.
        let err = d.approval("desktop_observe", &json!({"app": app})).unwrap_err();
        assert!(err.contains("runs commands"), "{app}: {err}");
    }
}

#[test]
fn a_link_asks_and_execute_refuses_it_without_that_exact_approval() {
    let mut d = unlocked();
    let a = json!({"url": "https://example.com/a"});
    let b = json!({"url": "https://example.com/b"});
    // No approval asked: refused, nothing opened.
    let err = d.execute("desktop_open", &a).unwrap_err();
    assert_eq!(err, "This needs the person's approval first: Open https://example.com/a in your browser?");
    // Approval asked for a, execute called with b: refused.
    assert_eq!(d.approval("desktop_open", &a), Ok(Some("Open https://example.com/a in your browser?".into())));
    assert!(d.execute("desktop_open", &b).unwrap_err().starts_with("This needs the person's approval first"));
    // The approval was spent by that refused call.
    assert!(d.execute("desktop_open", &a).unwrap_err().starts_with("This needs the person's approval first"));
    // reset drops a pending approval.
    assert!(d.approval("desktop_open", &a).is_ok_and(|ask| ask.is_some()));
    d.reset();
    assert!(d.execute("desktop_open", &a).unwrap_err().starts_with("This needs the person's approval first"));
}

#[test]
fn lock_logout_and_run_shortcuts_are_refused_at_approval_and_execute() {
    let mut d = unlocked();
    let keys = if Platform::host() == Platform::Macos { "cmd+ctrl+q" } else { "win+r" };
    let args = json!({"keys": keys});
    let ask = d.approval("desktop_key", &args).unwrap_err();
    assert!(ask.starts_with("likh never presses"), "{ask}");
    assert_eq!(d.execute("desktop_key", &args).unwrap_err(), ask);
}

#[test]
fn acting_before_looking_is_refused() {
    let mut d = unlocked();
    for (name, args) in [
        ("desktop_click", json!({"target": "b12345"})),
        ("desktop_type", json!({"target": "t12345", "text": "hi"})),
        ("desktop_key", json!({"keys": "tab"})),
        ("desktop_scroll", json!({"direction": "down"})),
        ("desktop_set", json!({"target": "i12345", "expanded": false})),
        ("desktop_drag", json!({"x": 1, "y": 2, "to_x": 3, "to_y": 4})),
    ] {
        assert_eq!(d.approval(name, &args), Err("Look first: call desktop_observe.".into()), "{name}");
        assert_eq!(d.execute(name, &args), Err("Look first: call desktop_observe.".into()), "{name}");
    }
    assert_eq!(d.target("b12345"), None);
    assert_eq!(d.window_rect(), None);
}

#[test]
fn tools_lists_the_three_desktop_tools() {
    let names: Vec<String> = Desktop::tools().iter().filter_map(|t| t["name"].as_str().map(String::from)).collect();
    assert_eq!(names.len(), 3);
    assert!(names.iter().all(|n| n.starts_with("desktop_")));
}

#[test]
fn long_text_is_cancellable_without_breaking_utf8() {
    let data = "Aग🙂é".repeat(467);
    let chunks = super::text_chunks(&data).collect::<Vec<_>>();
    assert!(chunks.len() > 16);
    assert!(chunks.iter().all(|c| c.chars().count() <= 96));
    assert_eq!(chunks.join(""), data);
    assert_eq!(super::text_chunks(&data).next().map(str::chars).map(Iterator::count), Some(96));
    assert_eq!(super::text_chunks("").count(), 0);
}

#[test]
fn only_an_escape_likh_pressed_is_its_own() {
    note_escape(&policy::parse_combo("enter").expect("enter"));
    assert!(!escape_was_ours());
    note_escape(&policy::parse_combo("esc").expect("esc"));
    assert!(escape_was_ours());
    std::thread::sleep(ESCAPE_ECHO + Duration::from_millis(20));
    assert!(!escape_was_ours(), "a later one is the person's");
}
