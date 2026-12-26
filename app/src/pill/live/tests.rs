use super::*;
use serde_json::json;

#[test]
fn only_the_current_pill_can_approve_an_action() {
    let normal = badge(&Badge::Listening, &[0.5; 7], false).expect("live");
    assert_eq!(normal.hits.len(), 2);
    assert!(!normal.hits.iter().any(|h| matches!(h.tap, Tap::Allow(_))));
    let prompt = badge(
        &Badge::Confirm {
            serial: 31,
            request: "Start one new thread for the accessibility pass?".into(),
            goes_in: None,
        },
        &[0.; 7],
        false,
    )
    .expect("approval");
    let allow = prompt.hits.iter().find(|h| h.tap == Tap::Allow(31)).expect("allow once");
    assert!(allow.contains(allow.bounds[0] + 6., allow.bounds[1] + 3.));
    assert!(!allow.contains(0., 0.));
    assert!(
        badge(&Badge::Confirm { serial: 32, request: "hidden".repeat(400), goes_in: None }, &[0.; 7], false).is_err()
    );
}

#[test]
fn screen_markups_do_not_accept_input_and_support_negative_desktop_coordinates() {
    let mut b = Board::default();
    let frames = b
        .update(json!({"action":"draw","marks":[
            {"kind":"arrow","x":30,"y":150,"w":-153,"h":-80},
            {"kind":"circle","x":-238,"y":40,"w":168,"h":68},
            {"kind":"text","x":-294,"y":5,"text":"This thread is waiting for you."},
            {"kind":"pen","points":[[4,15],[25,60],[61,20]]}
        ]}))
        .expect("draw");
    assert_eq!(frames.len(), 4);
    assert!(frames.iter().all(|f| f.hits.is_empty()));
    assert!(matches!(frames[0].anchor,Anchor::At(x,y) if x < -123. && y<70.));
    assert!(frames.iter().all(|f| f.pixels.pixels().iter().any(|c| c.alpha() != 0)));
    assert_eq!(Anchor::Top.locate([-1440., -540., 1440., 900.], [100., 42.], 1.), [-770., -532.]);
}

#[test]
fn damaged_or_oversized_scenes_do_not_replace_a_good_card() {
    let mut board = Board::default();
    let frames = board
        .update(json!({"action":"card","title":"How should it fit?","choices":["Assembled","Separated"]}))
        .expect("card");
    let choice = frames[0]
        .hits
        .iter()
        .find_map(|h| if let Tap::Choice { revision, index: 0 } = h.tap { Some(revision) } else { None })
        .expect("choice");
    for args in [
        json!({"action":"draw","marks":[{"kind":"box","x":0,"y":0,"w":50000,"h":20000}]}),
        json!({"action":"draw","marks":[{"kind":"text","x":0,"y":0,"text":"label","color":"#GG1400"}]}),
        json!({"action":"card","title":"bad","onclick":"shell"}),
        json!({"action":"model","parts":[{"shape":"box","size":[-2,2,2]}]}),
        json!({"action":"rotate","yaw":90}),
    ] {
        assert!(board.update(args).is_err());
    }
    assert_eq!(board.choose(choice, 0), Some("Assembled"));
    assert!(board.update(json!({"action":"clear"})).expect("clear").is_empty());
    assert_eq!(board.choose(choice, 0), None);
    assert!(!board.visible());
}

fn molecule() -> serde_json::Value {
    json!({"action":"model","title":"Water molecule","model":"custom","parts":[
        {"shape":"cylinder","axis":"x","size":[0.23,2.5,0.23],"at":[0,0.1,0],"color":"#9BA5B5","metal":0.82},
        {"shape":"sphere","size":[2,2,2],"at":[0,0.6,0],"color":"#FF6047"},
        {"shape":"sphere","size":[1.35,1.35,1.35],"at":[-1.34,-0.41,0],"color":"white"},
        {"shape":"sphere","size":[1.35,1.35,1.35],"at":[1.34,-0.41,0],"color":"white"}
    ]})
}

#[test]
fn camera_rotates_meshes_and_assembly_changes_geometry() {
    let mut board = Board::default();
    let before = board.update(molecule()).expect("parts");
    let after = board.turn(Turn::Right).expect("rotate");
    assert_ne!(before[0].pixels.data(), after.pixels.data());
    let open =
        board.update(json!({"action":"model","model":"switch","title":"Inside a keyboard switch"})).expect("switch");
    let sealed = board.turn(Turn::Separate).expect("assemble");
    assert_ne!(open[0].pixels.data(), sealed.pixels.data());
    assert!(open[0].hits.iter().all(|hit| !hit.contains(180., 180.)));
    assert!(tool()["inputSchema"]["properties"]["action"].is_object());
}

#[test]
#[ignore = "write QA frames to this checkout"]
fn save_native_frames() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.agents/qa/live-art");
    std::fs::create_dir_all(&dir).expect("dir");
    for (name, view) in [
        ("listening", Badge::Listening),
        ("muted", Badge::Muted),
        ("working", Badge::Working("Reading threads")),
        (
            "allow",
            Badge::Confirm {
                serial: 2,
                request: "Start a thread in Likh on this Mac to check the keyboard shortcut?".into(),
                goes_in: None,
            },
        ),
        (
            "sending",
            Badge::Confirm {
                serial: 3,
                request: "Sending to Sam in Slack: “I'll be there at five, save me a seat”".into(),
                goes_in: Some(4),
            },
        ),
        ("early", Badge::Early),
        ("paused", Badge::Working("Waiting for you")),
    ] {
        let image = badge(&view, &[0.18, 0.47, 0.64, 0.96, 0.66, 0.32, 0.56], name == "working").expect("draw");
        image.pixels.save_png(dir.join(format!("{name}.png"))).expect("write");
    }
    let mut board = Board::default();
    for (name, request) in [
        ("switch", json!({"action":"model","model":"switch","title":"Inside a keyboard switch"})),
        ("molecule", molecule()),
        (
            "card",
            json!({"action":"card","title":"Which thread should I open?","body":"Two threads are waiting for input.","choices":["Check the native overlay","Review the shortcut"]}),
        ),
        (
            "chart",
            json!({"action":"card","title":"Build time by stage","bars":[{"label":"Compile","value":61},{"label":"Tests","value":28},{"label":"Package","value":11}]}),
        ),
        ("note", json!({"action":"draw","marks":[{"kind":"text","x":0,"y":0,"text":"Press here to continue"}]})),
    ] {
        board.update(request).expect("scene")[0].pixels.save_png(dir.join(format!("{name}.png"))).expect("write");
    }
}
