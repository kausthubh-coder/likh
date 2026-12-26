use crate::oauth::Credential;
use crate::valid::{self, Origin};
use crate::*;

#[test]
fn ids_cannot_be_flags_paths_or_urls() {
    for good in ["mcp:launch:2a07acd8", "8f4a2c4e-1111-4222-8333-944455556666", "run_1.2"] {
        assert_eq!(ThreadId::parse(good).map(|t| t.to_string()), Ok(good.into()));
    }
    for bad in ["", "-rf", "../etc", "a/b", "http://x", "a b", "a\nb", &"x".repeat(129)] {
        assert!(ThreadId::parse(bad).is_err(), "{bad:?} passed");
    }
}

#[test]
fn origins_are_normalized_and_plain_http_is_loopback_only() {
    let o = |s: &str| Origin::parse(s).map(|o| o.to_string());
    assert_eq!(o("http://127.0.0.1:3773"), Ok("http://127.0.0.1:3773".into()));
    assert_eq!(o("http://127.0.0.1:3773/mcp"), Ok("http://127.0.0.1:3773".into()));
    assert_eq!(o("HTTP://LocalHost:9/"), Ok("http://localhost:9".into()));
    assert_eq!(o("http://[::1]:3773"), Ok("http://[::1]:3773".into()));
    assert_eq!(o("https://t3.example.ts.net/mcp"), Ok("https://t3.example.ts.net".into()));
    assert!(o("http://100.64.0.1:3773").is_err(), "LAN http must not sign in");
    assert!(o("http://127.0.0.1.evil.com").is_err());
    assert!(o("https://user@host").is_err());
    assert!(o("https://host/other/path").is_err());
    assert!(o("file:///etc/passwd").is_err());
    assert!(Origin::parse("http://127.0.0.1:1").is_ok_and(|o| o.is_loopback()));
}

#[test]
fn a_credential_never_prints_its_token() {
    let c = Credential {
        origin: Origin::parse("http://127.0.0.1:3773").expect("origin"),
        client_id: "client".into(),
        access_token: "SECRET-TOKEN-VALUE".into(),
        expires_at: 4_000_000_000,
        scope: "orchestration:read orchestration:operate".into(),
    };
    let shown = format!("{c:?}");
    assert!(!shown.contains("SECRET-TOKEN-VALUE"), "{shown}");
    assert!(shown.contains("<redacted>"));
    assert!(c.can_operate());
    assert!(!c.is_expired());
    assert_eq!(Credential::from_json(&c.to_json()), Ok(c));
    assert!(Credential::from_json("{\"v\":2}").is_err());
}

#[test]
fn a_read_only_grant_is_not_an_operator() {
    let c = Credential {
        origin: Origin::parse("http://127.0.0.1:3773").expect("origin"),
        client_id: "c".into(),
        access_token: "t".into(),
        expires_at: 1,
        scope: "orchestration:read".into(),
    };
    assert!(!c.can_operate());
    assert!(c.is_expired());
    assert!(matches!(T3Client::connect(&c), Err(T3Error::Expired)));
}

#[test]
fn memory_store_round_trips_and_forgets() {
    let store = MemoryStore::default();
    let origin = Origin::parse("http://127.0.0.1:3773").expect("origin");
    assert_eq!(store.load(&origin), Ok(None));
    assert!(matches!(connect_saved(&store, &origin), Err(T3Error::NotSignedIn)));
    let c = Credential {
        origin: origin.clone(),
        client_id: "c".into(),
        access_token: "t".into(),
        expires_at: 1,
        scope: String::new(),
    };
    store.save(&c).expect("save");
    assert_eq!(store.load(&origin), Ok(Some(c)));
    store.forget(&origin).expect("forget");
    assert_eq!(store.load(&origin), Ok(None));
}

#[test]
fn groups_take_only_t3s_colors_and_short_names() {
    let id = GroupId::parse("8f4a2c4e-1111-4222-8333-944455556666").expect("id");
    let ok = Group::new(
        id.clone(),
        "  Likh  ",
        Some(GroupIcon::Lucide { name: "flask-conical".into(), color: "teal".into() }),
    )
    .expect("group");
    assert_eq!(ok.name, "Likh");
    assert!(
        Group::new(id.clone(), "x", Some(GroupIcon::Lucide { name: "a".into(), color: "#ff0000".into() })).is_err()
    );
    assert!(Group::new(id.clone(), "", None).is_err());
    assert!(Group::new(id.clone(), &"n".repeat(41), None).is_err());
    assert!(Group::new(id, "two\nlines", None).is_err());
    let fresh = GroupId::new_random().expect("uuid");
    assert_eq!(fresh.as_str().len(), 36);
    assert_eq!(fresh.as_str().as_bytes()[14], b'4');
}

#[test]
fn titles_messages_and_times_are_checked() {
    let project = ProjectId::parse("p1").expect("project");
    assert!(NewThread::new(project.clone(), "Fix the tests").is_ok());
    assert!(NewThread::new(project.clone(), " ").is_err());
    assert!(NewThread::new(project, "a\u{7}b").is_err());
    assert!(valid::text("message", "line one\nline two\ttab", 100).is_ok());
    assert!(valid::text("message", "bell\u{7}", 100).is_err());
    assert!(valid::text("message", &"x".repeat(101), 100).is_err());
    assert!(valid::timestamp("2026-12-21T09:00:00Z").is_ok());
    assert!(valid::timestamp("2026-12-21T09:00:00.123+05:30").is_ok());
    assert!(valid::timestamp("tomorrow").is_err());
    assert!(valid::timestamp("2026-12-21T09:00:00").is_err());
    assert!(valid::slug("base branch", "origin/main").is_ok());
    assert!(valid::slug("base branch", "--upload-pack=x").is_err());
    assert!(valid::slug("base branch", "a/../b").is_err());
}

#[test]
fn query_encoding_round_trips() {
    let raw = "http://127.0.0.1:5/callback?x=1&y=ä b";
    let encoded = valid::url_encode(raw);
    assert!(!encoded.contains([':', '/', '?', '&', '=', ' ']));
    assert_eq!(valid::url_decode(&encoded).as_deref(), Some(raw));
    assert_eq!(
        valid::query_pairs("code=a%2Bb&state=s+t&iss=http%3A%2F%2Fh"),
        vec![
            ("code".to_string(), "a+b".to_string()),
            ("state".to_string(), "s t".to_string()),
            ("iss".to_string(), "http://h".to_string()),
        ]
    );
    assert_eq!(valid::url_decode("%zz"), None);
}

#[test]
fn local_origin_reads_only_a_loopback_origin() {
    let dir = std::env::temp_dir().join(format!("likh-t3-locate-{}", std::process::id()));
    let userdata = dir.join("userdata");
    std::fs::create_dir_all(&userdata).expect("dir");
    let file = userdata.join("server-runtime.json");
    assert!(matches!(locate::local_origin(&dir.join("missing")), Err(T3Error::NotRunning(_))));
    std::fs::write(&file, r#"{"origin":"http://127.0.0.1:3773","port":3773}"#).expect("write");
    assert_eq!(locate::local_origin(&dir).map(|o| o.to_string()), Ok("http://127.0.0.1:3773".into()));
    std::fs::write(&file, r#"{"origin":"https://t3.example.ts.net"}"#).expect("write");
    assert!(matches!(locate::local_origin(&dir), Err(T3Error::NotRunning(_))));
    let _ = std::fs::remove_dir_all(&dir);
}
