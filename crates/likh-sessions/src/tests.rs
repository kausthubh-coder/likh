//! Argument safety: what reaches a command line, exactly.

use crate::{claude, locate, t3, util};
use serde_json::{Value, json};

fn map(v: Value) -> serde_json::Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[test]
fn ids_never_look_like_flags_or_paths() {
    for good in ["abc", "019b-12:ff", "t3:4f1e2d3c-0000-4000-8000-000000000000", "a.b_c"] {
        assert!(util::is_id(good), "{good}");
    }
    for bad in ["", "-rf", "--model=x", "a b", "a/b", "..", "a\\b", "a;b", "a\nb", "$(x)"] {
        assert!(!util::is_id(bad), "{bad:?}");
    }
    assert_eq!(
        util::id(&map(json!({ "threadId": "--help" })), "threadId"),
        Err("'threadId' is not a valid id.".to_string())
    );
}

#[test]
fn unknown_arguments_are_refused() {
    assert_eq!(
        util::obj(&json!({ "threadId": "a", "shell": "rm" }), &["threadId"]).err(),
        Some("Unknown argument 'shell'.".to_string())
    );
    assert_eq!(util::obj(&json!("x"), &[]).err(), Some("Arguments must be a JSON object.".to_string()));
}

#[test]
fn projects_are_ids_or_absolute_existing_paths() {
    let tmp = std::env::temp_dir();
    assert_eq!(util::project(&map(json!({ "project": tmp })), "project"), Ok(Some(tmp.display().to_string())));
    assert_eq!(util::project(&map(json!({ "project": "proj-1" })), "project"), Ok(Some("proj-1".to_string())));
    for bad in ["../elsewhere", "-x", "relative/dir", "/definitely/not/here/likh"] {
        assert!(util::project(&map(json!({ "project": bad })), "project").is_err(), "{bad}");
    }
}

#[test]
fn model_options_cannot_smuggle_flags() {
    assert_eq!(
        util::options(&map(json!({ "o": { "reasoningEffort": "high", "fast": true } })), "o"),
        Ok(vec![("fast".to_string(), "true".to_string()), ("reasoningEffort".to_string(), "high".to_string())])
    );
    for bad in [
        json!({ "a": "x --model=evil" }),
        json!({ "a=b": "c" }),
        json!({ "-a": "c" }),
        json!({ "a": "-c" }),
        json!({ "a": { "nested": 1 } }),
    ] {
        assert!(util::options(&map(json!({ "o": bad })), "o").is_err(), "{bad}");
    }
}

#[test]
fn titles_become_one_clean_line() {
    assert_eq!(
        util::line(&map(json!({ "t": "  Fix\nthe\u{7}  build \t" })), "t", 120),
        Ok(Some("Fix the build".to_string()))
    );
    assert!(util::line(&map(json!({ "t": "x".repeat(121) })), "t", 120).is_err());
}

#[test]
fn prompts_keep_their_text_but_have_limits() {
    let prompt = "line one\n--model=evil $(rm -rf ~) `x` \"q\" 'q' %PATH% ^& |";
    assert_eq!(util::text(&map(json!({ "p": prompt })), "p", 100), Ok(prompt.to_string()));
    assert!(util::text(&map(json!({ "p": "a\0b" })), "p", 100).is_err());
    assert!(util::text(&map(json!({ "p": "   " })), "p", 100).is_err());
    assert!(util::text(&map(json!({ "p": "x".repeat(101) })), "p", 100).is_err());
}

#[test]
fn t3_start_argv_puts_user_values_in_flag_equals_form_and_prompt_on_stdin() {
    let resolved = json!({
        "project": "/work/app", "prompt": "--provider=evil\nrm -rf /", "title": "--provider=evil",
        "provider": "codex", "model": "gpt-6", "options": [["reasoningEffort", "high"]],
        "worktreeBase": "origin/main", "branch": "likh/fix"
    });
    assert_eq!(
        t3::start_argv(&resolved),
        vec![
            "thread",
            "start",
            "--json",
            "--title=--provider=evil",
            "--provider=codex",
            "--model=gpt-6",
            "--option=reasoningEffort=high",
            "--worktree=origin/main",
            "--branch=likh/fix",
            "/work/app",
            "-"
        ]
    );
    let joined = t3::start_argv(&resolved).join(" ");
    assert!(!joined.contains("rm -rf"), "the prompt never reaches argv");
}

#[test]
fn t3_configure_argv_is_fixed_shape() {
    let resolved =
        json!({ "threadId": "th-1", "provider": "claudeAgent", "model": "opus", "options": [["effort", "high"]] });
    assert_eq!(
        t3::configure_argv(&resolved),
        vec!["thread", "configure", "th-1", "--provider=claudeAgent", "--model=opus", "--option=effort=high", "--json"]
    );
}

#[test]
fn claude_argv_ends_options_before_the_prompt() {
    assert_eq!(
        claude::bg_argv(Some("Fix build"), None, "-p --dangerously-skip-permissions"),
        vec!["--bg", "--name=Fix build", "--", "-p --dangerously-skip-permissions"]
    );
    assert_eq!(claude::bg_argv(None, Some("0b6e"), "go on"), vec!["--bg", "--resume", "0b6e", "--", "go on"]);
}

#[test]
fn environment_label_drops_the_default_suffix() {
    assert_eq!(t3::environment_label("Sam’s Mac mini (the machine name)\n"), "Sam’s Mac mini");
    assert_eq!(t3::environment_label("Studio\n"), "Studio");
}

#[test]
fn newest_t3_runtime_wins_and_unfinished_installs_are_skipped() {
    assert!(locate::version_key("0.1.17-nightly.20261217.6347") > locate::version_key("0.1.17"));
    assert!(locate::version_key("0.1.18") > locate::version_key("0.1.17-nightly.20261217.6347"));
    let root = std::env::temp_dir().join(format!("likh-sessions-runtime-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let file = if cfg!(windows) { "t3.exe" } else { "t3" };
    for (version, complete) in [("0.1.16", true), ("0.1.17", true), ("0.1.99", false)] {
        let dir = root.join(version);
        std::fs::create_dir_all(&dir).ok();
        std::fs::write(dir.join(file), b"").ok();
        if complete {
            std::fs::write(dir.join(".install-complete"), b"").ok();
        }
    }
    assert_eq!(locate::newest_runtime(&root, file), Some(root.join("0.1.17").join(file)));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn batch_files_never_get_user_text() {
    assert!(crate::proc::is_batch(std::path::Path::new("C:/x/t3.cmd")));
    assert!(crate::proc::is_batch(std::path::Path::new("C:/x/CLAUDE.BAT")));
    assert!(!crate::proc::is_batch(std::path::Path::new("C:/x/t3.exe")));
    let err = crate::proc::run(
        std::path::Path::new("C:/x/t3.cmd"),
        &["thread".into()],
        None,
        None,
        std::time::Duration::from_secs(1),
    )
    .err();
    assert_eq!(err, Some("Refusing to pass arguments through the batch file C:/x/t3.cmd.".to_string()));
}

#[test]
fn uuids_are_v4_shaped_and_distinct() {
    let a = util::uuid();
    let b = util::uuid();
    assert_ne!(a, b);
    assert_eq!(a.len(), 36);
    assert_eq!(&a[14..15], "4");
    assert!(util::is_id(&a));
}
