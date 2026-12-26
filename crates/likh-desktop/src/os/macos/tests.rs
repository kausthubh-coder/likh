//! Real macOS calls that read, never act: displays, the permission gates,
//! the app folders, the input clock. Nothing here captures the screen,
//! posts an event or opens an app.

use super::*;

#[test]
fn displays_are_real_and_report_points_and_scale() {
    let displays = Os::new().displays().expect("macOS lists displays");
    assert!(!displays.is_empty());
    assert_eq!(displays.iter().filter(|d| d.primary).count(), 1, "exactly one main display");
    for d in &displays {
        assert!(d.native.w >= 320.0 && d.native.h >= 200.0, "{d:?}");
        assert!((1.0..=4.0).contains(&d.scale), "{d:?}");
        assert_eq!(d.native_per_logical, 1.0, "points are already logical");
    }
    let main = displays.iter().find(|d| d.primary).expect("main display");
    assert_eq!((main.native.x, main.native.y), (0.0, 0.0), "the main display holds the origin");
}

#[test]
fn reading_apps_without_the_accessibility_permission_fails_closed() {
    let os = Os::new();
    match os.foreground() {
        Err(e) if !ffi::ax_trusted() => assert_eq!(e, PERMISSION),
        // With the permission (a dev Mac), the read either works or names why not.
        Ok(w) => assert!(w.pid > 0 && !w.rect.is_empty()),
        Err(e) => assert!(!e.is_empty()),
    }
    if !ffi::ax_trusted() {
        assert_eq!(os.focused().err().as_deref(), Some(PERMISSION));
        assert_eq!(os.type_text("x").err().as_deref(), Some(PERMISSION), "no typing without the permission");
        assert_eq!(os.click(1.0, 1.0, Button::Left, 1, &[]).err().as_deref(), Some(PERMISSION), "no clicks without it");
    }
}

#[test]
fn a_picture_without_screen_recording_fails_closed() {
    if ffi::screen_capture_allowed() {
        return; // A Mac with the permission would capture for real; this test only checks the refusal.
    }
    let window = own_window(Rect::new(0.0, 0.0, 10.0, 10.0));
    assert_eq!(Os::new().capture(&window, &window.rect).err().as_deref(), Some(CAPTURE_PERMISSION));
}

#[test]
fn installed_apps_resolve_by_name_in_the_app_folders_only() {
    let os = Os::new();
    let calc = os.find_installed("calculator").expect("lookup runs").expect("Calculator ships with macOS");
    assert_eq!(calc.label, "Calculator");
    assert_eq!(calc.path, "/System/Applications/Calculator.app");
    assert!(os.find_installed("No Such App 7f3a").expect("lookup runs").is_none());
    let err = os.find_installed("terminal").err().expect("Terminal is refused");
    assert!(err.contains("runs commands"), "{err}");
}

#[test]
fn app_lookup_matches_whole_bundle_names_case_insensitively() {
    let dirs = vec!["/A".to_string(), "/B".to_string()];
    let list = |dir: &str| match dir {
        "/A" => vec!["Notes Helper.app".to_string(), "readme.txt".to_string()],
        _ => vec!["notes.app".to_string()],
    };
    let hit = find_app_bundle("Notes", &dirs, list).expect("found in /B");
    assert_eq!((hit.label.as_str(), hit.path.as_str()), ("notes", "/B/notes.app"));
    assert!(find_app_bundle("readme.txt", &dirs, list).is_none());
}

#[test]
fn the_input_clock_and_secure_input_are_readable() {
    let os = Os::new();
    assert!(os.since_last_input().is_some());
    // Reading these never changes them.
    let _ = os.secure_input_on();
    let _ = os.modifiers_down();
}

#[test]
fn likh_never_counts_its_own_windows_as_a_hit() {
    // This test process has no windows; whatever is at the origin isn't ours.
    if let Some(pid) = Os::new().pid_at(1.0, 1.0) {
        assert_ne!(pid, std::process::id());
    }
}

#[test]
fn quartz_pixels_in_either_byte_order_become_bgra() {
    let little = ffi::Bitmap {
        w: 1,
        h: 2,
        row: 8,
        bits: 32,
        info: 0x2000 | 2,
        bytes: vec![1, 2, 3, 255, 0, 0, 0, 0, 4, 5, 6, 255, 0, 0, 0, 0],
    };
    assert_eq!(to_bgra(&little).expect("bgra").bgra, vec![1, 2, 3, 255, 4, 5, 6, 255]);
    let rgba = ffi::Bitmap { w: 1, h: 1, row: 4, bits: 32, info: 1, bytes: vec![10, 20, 30, 255] };
    assert_eq!(to_bgra(&rgba).expect("rgba").bgra, vec![30, 20, 10, 255]);
    let argb = ffi::Bitmap { w: 1, h: 1, row: 4, bits: 32, info: 2, bytes: vec![255, 10, 20, 30] };
    assert_eq!(to_bgra(&argb).expect("argb").bgra, vec![30, 20, 10, 255]);
    let sixteen = ffi::Bitmap { w: 1, h: 1, row: 2, bits: 16, info: 0, bytes: vec![0, 0] };
    assert!(to_bgra(&sixteen).is_err());
}

#[test]
fn every_key_likh_can_parse_has_a_mac_key_code() {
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
        "home",
        "end",
        "pageup",
        "pagedown",
        "up",
        "down",
        "left",
        "right",
        "f1",
        "f12",
        "f20",
    ] {
        let combo = crate::policy::parse_combo(name).expect(name);
        assert!(mac_key(combo.key).is_some(), "{name}");
    }
}

#[test]
fn roles_map_to_the_shared_vocabulary_and_password_fields_are_secure() {
    assert_eq!(role_of("AXTextField", "AXSecureTextField"), "textfield");
    assert!(is_secure("AXTextField", "AXSecureTextField"));
    assert!(!is_secure("AXTextField", "AXSearchField"));
    assert_eq!(role_of("AXCheckBox", "AXSwitch"), "switch");
    assert_eq!(role_of("AXRadioButton", "AXTabButton"), "tab");
    assert_eq!(role_of("AXMenuButton", ""), "button");
    assert_eq!(role_of("AXGroup", ""), "other");
}

fn own_window(rect: Rect) -> Window {
    Window {
        pid: std::process::id(),
        app: "test".into(),
        title: String::new(),
        rect,
        ax: Ax::application(std::process::id() as i32).expect("own app element"),
        number: Some(1),
        bare: false,
    }
}

#[test]
fn a_pixel_in_a_picture_is_the_same_spot_after_the_window_moved_but_not_after_it_was_resized() {
    // A 1600x900 window at (100, 50), shown to the model at 800x450.
    let area = Rect::new(100.0, 50.0, 1600.0, 900.0);
    let shot = crate::Shot { window: own_window(area), area, per_px: 2.0 };
    assert_eq!(shot.on_screen(&area, 1.0, 400.0, 225.0), Ok((900.0, 500.0)));
    let moved = Rect::new(130.0, 40.0, 1600.0, 900.0);
    assert_eq!(shot.on_screen(&moved, 1.0, 400.0, 225.0), Ok((930.0, 490.0)));
    assert!(shot.on_screen(&Rect::new(100.0, 50.0, 1200.0, 900.0), 1.0, 1.0, 1.0).is_err(), "resized");
    assert!(shot.on_screen(&area, 1.0, 801.0, 10.0).is_err(), "off the picture");
}

#[test]
fn a_browser_and_an_electron_app_are_told_apart_by_where_their_renderer_sits() {
    let dir = std::env::temp_dir().join(format!("likh-web-app-{}", std::process::id()));
    let make = |path: &str| std::fs::create_dir_all(dir.join(path)).expect("folders");
    make(
        "Browser.app/Contents/Frameworks/Browser Framework.framework/Versions/1.2/Helpers/Browser Helper (Renderer).app",
    );
    make("Editor.app/Contents/Frameworks/Editor Helper (Renderer).app");
    make("Notes.app/Contents/Frameworks/Sparkle.framework/Versions/B");
    let kind = |app: &str| web_app(&dir.join(format!("{app}.app/Contents/MacOS/{app}")).to_string_lossy());
    assert_eq!(kind("Browser"), Some(Web::Browser));
    assert_eq!(kind("Editor"), Some(Web::Electron));
    assert_eq!(kind("Notes"), None);
    let _ = std::fs::remove_dir_all(&dir);
}
