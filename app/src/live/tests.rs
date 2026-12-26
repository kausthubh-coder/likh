use super::*;
use serde_json::json;

fn fixture() -> (Room, Receiver<Command>) {
    let options = Options { desktop: false, sessions: false, visuals: true };
    let (send, commands) = mpsc::channel();
    let room = Room::new(Pill::none(), send, Worker::start(options).expect("tools"), options);
    (room, commands)
}

/// A question only a tap answers.
fn tap(text: &str) -> Ask {
    Ask { text: text.into(), said: None }
}

#[test]
fn voice_stop_is_a_whole_utterance_and_never_an_embedded_word() {
    for text in [" Stop!", "End Live.", "Likh, stop.", "stop listening"] {
        assert!(stop_phrase(text));
    }
    for text in ["Can you stop the build?", "Please copy “stop” to the clipboard", "Stopwatch"] {
        assert!(!stop_phrase(text));
    }
}

#[test]
fn tool_sets_follow_permission_switches_and_are_unique() {
    let voices = tools::specs(Options { desktop: false, sessions: false, visuals: false });
    assert!(voices.is_empty());
    let actions = tools::specs(Options { desktop: true, sessions: true, visuals: true });
    let names: std::collections::HashSet<_> = actions.iter().map(|t| t["name"].as_str().expect("name")).collect();
    assert_eq!(actions.len(), names.len());
    for name in ["show", "t3_threads", "t3_thread_start", "t3_thread_group", "claude_sessions", "codex_threads"] {
        assert!(names.contains(name), "{name}");
    }
    assert!(names.iter().any(|s| s.starts_with("desktop_")));
    assert!(names.len() <= 32, "voice tool budget, {} tools", names.len());
}

#[test]
fn asking_twice_never_reuses_an_old_approval() {
    let (mut room, commands) = fixture();
    let stale = Call::new("old".into(), "t3_thread_start".into(), json!({}));
    room.receive(Reply::Review(stale, tap("Start A?")));
    let serial = room.pending.as_ref().expect("prompt").serial;
    room.tap(Tap::Deny(serial));
    assert!(matches!(commands.try_recv(),Ok(Command::ToolResult{id,success:false,..}) if id=="old"));
    room.receive(Reply::Review(Call::new("new".into(), "t3_thread_start".into(), json!({})), tap("Start B?")));
    room.tap(Tap::Allow(serial));
    assert_eq!(room.pending.as_ref().expect("still pending").call.id, "new");
    assert!(room.running.is_none());
    assert!(commands.try_recv().is_err());
}

#[test]
fn a_choice_answers_exactly_one_tool_and_cannot_grant_permission() {
    let (mut room, commands) = fixture();
    room.queue.push_back(Call::new(
        "id1".into(),
        "show".into(),
        json!({"action":"card","title":"Which one?","choices":["First","Second"]}),
    ));
    room.next();
    assert!(room.board.visible() && commands.try_recv().is_err());
    room.tap(Tap::Choice { revision: 999, index: 0 });
    assert!(commands.try_recv().is_err());
    room.tap(Tap::Choice { revision: 1, index: 1 });
    let Command::ToolResult { id, success: true, items } =
        commands.recv_timeout(Duration::from_millis(50)).expect("choice")
    else {
        panic!("expected an answer")
    };
    assert_eq!(id, "id1");
    let answer: serde_json::Value = serde_json::from_str(items[0]["text"].as_str().expect("text")).expect("reply");
    assert_eq!(answer["choice"], "Second");
    assert_eq!(answer["permission_granted"], false);
    room.tap(Tap::Choice { revision: 1, index: 1 });
    assert!(!room.board.visible());
    assert!(commands.try_recv().is_err());
}

#[test]
fn an_expired_approval_has_no_effect() {
    let (mut room, commands) = fixture();
    let mut expired = Call::new("x".into(), "t3_thread_start".into(), json!({}));
    expired.since -= Duration::from_secs(62);
    room.receive(Reply::Review(expired, tap("Do it?")));
    let serial = room.pending.as_ref().expect("prompt").serial;
    room.tap(Tap::Allow(serial));
    assert!(matches!(commands.try_recv(), Ok(Command::ToolResult { success: false, .. })));
    assert!(room.running.is_none());
}

#[test]
fn locking_the_screen_ends_the_call_and_drops_what_was_waiting() {
    let (mut room, commands) = fixture();
    room.locked = || true;
    room.receive(Reply::Review(Call::new("task".into(), "t3_thread_send".into(), json!({})), tap("Send this?")));
    let (events, inbox) = mpsc::channel();
    let (_taps, presses) = mpsc::channel();
    let stop = Stop { voice: room.voice.clone(), ended: Arc::default(), cancelled: Arc::default() };
    // The call answers Stop with Closed; here it is already waiting.
    events.send(Event::Closed).expect("queued");
    let began = Instant::now();
    room.run(inbox, presses, &stop);
    assert!(began.elapsed() < Duration::from_millis(500));
    assert_eq!(commands.try_recv(), Ok(Command::Stop));
    assert!(commands.try_recv().is_err(), "the waiting send was dropped, not answered or run");
    assert!(room.pending.is_none());
    assert_eq!(room.ended, Some("Live ended when the screen locked."));
    assert!(idle());
}

#[test]
fn an_unlocked_screen_leaves_the_call_running_until_it_closes() {
    let (mut room, commands) = fixture();
    room.locked = || false;
    let (events, inbox) = mpsc::channel();
    let (_taps, presses) = mpsc::channel();
    let stop = Stop { voice: room.voice.clone(), ended: Arc::default(), cancelled: Arc::default() };
    events.send(Event::Ready).expect("queued");
    events.send(Event::Closed).expect("queued");
    room.run(inbox, presses, &stop);
    assert!(room.online, "the call got as far as Ready");
    assert_eq!(room.ended, None);
    assert_eq!(commands.try_recv(), Ok(Command::Stop));
}

#[test]
fn mute_does_not_grant_or_dismiss_a_pending_action() {
    let (mut room, commands) = fixture();
    room.receive(Reply::Review(Call::new("task".into(), "t3_thread_send".into(), json!({})), tap("Send this?")));
    for expected in [true, false] {
        room.tap(Tap::Mute);
        assert_eq!(commands.try_recv(), Ok(Command::Mute(expected)));
        assert!(room.pending.is_some());
    }
}

/// Run only on request, against the installed signed-in Codex. Uses a synthetic
/// WAV as input and an in-memory output, never the microphone, speaker, desktop
/// or real threads. Advertise the exact shipping tool list to test its schema.
#[test]
#[ignore = "uses the signed-in Codex plan and a synthetic question WAV"]
fn signed_in_voice_shows_a_model() {
    let path = std::env::var_os("LIKH_LIVE_AUDIO").map(std::path::PathBuf::from).expect("supply a synthetic WAV");
    assert!(path.is_file() && path.is_absolute());
    let destination = path.parent().expect("proof folder").join("voice-model.png");
    let options = Options { desktop: true, sessions: true, visuals: true };
    let catalog = tools::specs(options);
    println!("{} live tools, {} bytes of schema", catalog.len(), serde_json::to_string(&catalog).expect("json").len());
    let mut board = live::Board::default();
    let now = Instant::now();
    let (tx, rx) = likh_voice::start(catalog, tools::rules(options)).expect("start");
    let mut heard = false;
    let mut shown = false;
    let mut voiced = None;
    let mut stop = None;
    let mut closed = false;
    let mut failed = false;
    let mut response = false;
    let mut ready = false;
    while now.elapsed() < Duration::from_secs(51) {
        let frames = likh_voice::qa::counts().voiced_frames;
        let spoke = voiced.is_some_and(|prev: u64| frames >= prev + 5);
        if stop.is_none()
            && ((heard && shown && spoke && response) || failed || now.elapsed() > Duration::from_secs(46))
        {
            let _ = tx.send(Command::Stop);
            stop = Some(Instant::now());
        }
        let event = match rx.recv_timeout(Duration::from_millis(70)) {
            Ok(v) => v,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        let ms = now.elapsed().as_millis();
        match event {
            Event::Ready => {
                ready = true;
                println!("{ms} ms ready");
            }
            Event::Level(_) => {}
            Event::Hearing(more) => println!("{ms} ms heard {} more characters", more.chars().count()),
            Event::Transcript { role, .. } => {
                if role == "user" {
                    heard = true;
                } else if role == "assistant" && shown {
                    response = true;
                }
                println!("{ms} ms transcript for {role}");
            }
            Event::Tool { id, name, arguments } => {
                println!("{ms} ms called {name}");
                let model = name == "show" && arguments["action"] == "model" && arguments["model"] == "switch";
                let result = if model {
                    board.update(arguments).and_then(|frames| {
                        let frame = frames.first().ok_or("missing artwork")?;
                        if frame.hits.len() < 4 {
                            return Err("incomplete controls".into());
                        }
                        frame.pixels.save_png(&destination).map_err(|e| e.to_string())?;
                        println!(
                            "Rendered {}x{} with {} controls",
                            frame.pixels.width(),
                            frame.pixels.height(),
                            frame.hits.len()
                        );
                        Ok("Shown on screen")
                    })
                } else {
                    Err("This offline canvas only accepts the switch model.".into())
                };
                if let Err(reason) = &result {
                    println!("tool refused {reason}");
                }
                if result.is_ok() {
                    shown = true;
                    voiced = Some(frames);
                }
                let _ = tx.send(Command::ToolResult {
                    id,
                    success: result.is_ok(),
                    items: message(result.as_ref().map_or_else(|s| s.as_str(), |s| *s)),
                });
            }
            Event::Error(why) => {
                println!("Voice failed: {why}");
                failed = true;
            }
            Event::Closed => {
                closed = true;
                break;
            }
        }
    }
    let counts = likh_voice::qa::counts();
    println!(
        "Closed {closed}, reply frames {}, voiced {}, user {heard}, model {shown}, reply {response}, stop ms {:?}",
        counts.received_frames,
        counts.voiced_frames,
        stop.map(|s| s.elapsed().as_millis())
    );
    assert!(ready && heard && shown && response && closed && !failed);
    assert!(voiced.is_some_and(|v| counts.voiced_frames > v));
    assert!(stop.is_some_and(|v| v.elapsed() < Duration::from_secs(2)));
}

#[test]
fn the_pointer_shows_a_step_without_answering_it_and_leaves_when_the_step_fails() {
    let (mut room, commands) = fixture();
    let aim = || Reply::Note(Note::Aim(likh_desktop::Aim { from: None, to: (400., 300.), unit: 1. }));
    let moves_on = |room: &mut Room, seconds: f32| {
        for _ in 0..(seconds * 60.) as usize {
            room.pointer.step(1. / 60.).expect("a frame");
        }
    };
    room.running = Some("Checking the app");
    room.receive(aim());
    assert_eq!(room.running, Some("Checking the app"));
    assert!(commands.try_recv().is_err());
    assert!(room.pointer.moving());
    // The step worked: the pointer stays on the control after it lands.
    room.receive(Reply::Answer("ok".into(), Ok(message("Pressed"))));
    assert!(room.running.is_none());
    moves_on(&mut room, 1.);
    assert!(!room.pointer.moving());
    // The next one was refused: it's gone within 150 ms.
    room.receive(aim());
    room.receive(Reply::Answer("no".into(), Err("That button is gone.".into())));
    moves_on(&mut room, 0.15);
    assert!(matches!(room.pointer.step(0.016), Ok(Change::Nothing)) && !room.pointer.moving());
}

/// A message to Sam on the pill, which the person's words can send.
fn sending(room: &mut Room) {
    let call = Call::new("send".into(), "t3_thread_send".into(), json!({}));
    let said = Said::Person { name: "Sam".into(), chat: "Sam Carter".into() };
    room.receive(Reply::Review(call, Ask { text: "Sending to Sam in Chat: “see you at 5”".into(), said: Some(said) }));
}

fn quiet(room: &mut Room) {
    let past = Instant::now() - Duration::from_secs(2);
    room.heard.loud = past;
    room.heard.grew = past;
}

#[test]
fn a_message_counts_down_only_once_the_person_said_whom_its_for() {
    let (mut room, _commands) = fixture();
    sending(&mut room);
    room.heard.more("read me the latest");
    quiet(&mut room);
    room.weigh();
    assert_eq!(room.pending.as_ref().expect("waiting").goes_at, None);
    room.heard.more(" and tell Sam I'll be there at five");
    quiet(&mut room);
    room.weigh();
    let goes_at = room.pending.as_ref().expect("waiting").goes_at.expect("counting down");
    let left = goes_at.saturating_duration_since(Instant::now());
    assert!(left > Duration::from_secs(4) && left <= Duration::from_secs(5), "{left:?}");
    assert!(room.running.is_none(), "nothing went yet");
    room.redraw(false);
    assert!(matches!(&room.last, Some((Badge::Confirm { goes_in: Some(5), .. }, _))));
    // The time is up.
    room.pending.as_mut().expect("waiting").goes_at = Some(Instant::now());
    room.weigh();
    assert!(room.pending.is_none() && room.running.is_some());
}

#[test]
fn hesitating_stops_the_countdown_and_leaves_the_question() {
    let (mut room, commands) = fixture();
    sending(&mut room);
    room.heard.more("tell Sam I'll be there");
    quiet(&mut room);
    room.weigh();
    assert!(room.pending.as_ref().is_some_and(|p| p.goes_at.is_some()));
    // In pieces, the way words arrive.
    for piece in [" oh do", "n", "'t"] {
        room.heard.more(piece);
        room.hesitate();
    }
    quiet(&mut room);
    room.weigh();
    let waiting = room.pending.as_ref().expect("still asked");
    assert_eq!((waiting.goes_at, &waiting.said), (None, &None));
    assert!(room.running.is_none() && commands.try_recv().is_err());
}

#[test]
fn a_countdown_never_ends_while_the_person_is_talking() {
    let (mut room, _commands) = fixture();
    sending(&mut room);
    room.heard.more("tell Sam yes");
    quiet(&mut room);
    room.weigh();
    room.pending.as_mut().expect("waiting").goes_at = Some(Instant::now());
    room.heard.loud = Instant::now();
    room.weigh();
    let left = room.pending.as_ref().and_then(|p| p.goes_at).expect("held").saturating_duration_since(Instant::now());
    assert!(left > Duration::from_millis(1500), "{left:?}");
}

/// A room that believes it may use the desktop. Its worker may not, so nothing
/// here touches a real window.
fn at_the_desktop() -> (Room, Receiver<Command>) {
    let (mut room, commands) = fixture();
    room.options.desktop = true;
    (room, commands)
}

fn instant_done(room: &mut Room) -> String {
    let id = room.deeds.last().expect("a deed").id.clone();
    room.receive(Reply::Answer(id.clone(), Ok(message("Scrolled the window in chrome."))));
    id
}

/// Likh did this step by itself a moment ago.
fn did(room: &mut Room, step: serde_json::Value) {
    let id = format!("{BY_LIKH}{}", SERIAL.fetch_add(1, Ordering::Relaxed));
    room.deeds.push(Deed { id, step, at: Instant::now(), after: None });
    instant_done(room);
}

#[test]
fn two_undos_in_a_row_are_two_and_the_models_two_are_none() {
    let (mut room, commands) = at_the_desktop();
    let undo = json!({"do": "key", "keys": if cfg!(target_os = "macos") { "cmd+z" } else { "ctrl+z" }});
    for _ in 0..2 {
        did(&mut room, undo.clone());
    }
    for id in ["tool-1", "tool-2"] {
        let mut call = Call::new(id.into(), "desktop_do".into(), json!({"steps": [undo.clone()]}));
        assert!(room.already_done(&mut call), "{id}");
        assert!(matches!(commands.try_recv(), Ok(Command::ToolResult { success: true, .. })));
    }
    let mut third = Call::new("tool-3".into(), "desktop_do".into(), json!({"steps": [undo]}));
    assert!(!room.already_done(&mut third), "a third is a new wish");
}

/// A link on the pill, which saying the site's name opens.
fn linking(room: &mut Room) {
    let call = Call::new("link".into(), "t3_thread_send".into(), json!({}));
    let said = Some(Said::Site("youtube.com".into()));
    room.receive(Reply::Review(call, Ask { text: "Open https://youtube.com in your browser?".into(), said }));
}

#[test]
fn a_no_never_opens_a_link_and_takes_back_what_was_said_before_it() {
    // Said before the question, after it, and in the sentence before.
    let (mut room, _commands) = fixture();
    room.heard.more("Don't open YouTube");
    linking(&mut room);
    room.weigh();
    assert!(room.pending.is_some() && room.running.is_none());
    let (mut room, _commands) = fixture();
    linking(&mut room);
    room.heard.more("No, don't open YouTube");
    room.hesitate();
    room.weigh();
    assert!(room.pending.as_ref().is_some_and(|p| p.said.is_none()) && room.running.is_none());
    let (mut room, _commands) = fixture();
    room.heard.more("Open YouTube");
    room.heard.next_sentence();
    room.heard.more("No, never mind.");
    room.heard.next_sentence();
    linking(&mut room);
    room.weigh();
    assert!(room.pending.is_some() && room.running.is_none());
    // And without a no, it opens.
    let (mut room, _commands) = fixture();
    room.heard.more("Open YouTube");
    room.heard.next_sentence();
    linking(&mut room);
    room.weigh();
    assert!(room.pending.is_none() && room.running.is_some());
}

#[test]
fn one_wish_sends_one_message() {
    let (mut room, _commands) = fixture();
    room.heard.more("tell Sam I'm not coming");
    sending(&mut room);
    quiet(&mut room);
    room.hesitate();
    room.weigh();
    room.pending.as_mut().expect("counting").goes_at = Some(Instant::now());
    room.weigh();
    assert!(room.pending.is_none(), "the “not” was in the message, from before the question");
    room.heard.next_sentence();
    // The model wants to send another one.
    sending(&mut room);
    room.weigh();
    assert_eq!(room.pending.as_ref().expect("a tap is needed").goes_at, None);
    room.heard.more("tell Sam sorry too");
    room.weigh();
    assert!(room.pending.as_ref().is_some_and(|p| p.goes_at.is_some()), "asked again, it counts again");
}

#[test]
fn a_short_command_runs_as_its_said_and_the_models_echo_of_it_does_not() {
    let (mut room, commands) = at_the_desktop();
    room.heard.more("Scroll");
    room.heard.more(" down.");
    room.at_once(false);
    assert!(room.running.is_none(), "they may still be talking");
    quiet(&mut room);
    room.at_once(false);
    assert_eq!(room.running, Some("On it"));
    instant_done(&mut room);
    assert!(commands.try_recv().is_err(), "no model asked, so none is told");
    // The same sentence doesn't do it again, in pieces or whole.
    room.at_once(false);
    room.heard.whole("Scroll down.");
    room.at_once(true);
    room.heard.next_sentence();
    assert!(room.running.is_none());
    // Seconds later the model asks for the same thing.
    let steps = json!({"steps": [{"do": "scroll", "direction": "down"}]});
    room.queue.push_back(Call::new("tool-1".into(), "desktop_do".into(), steps.clone()));
    room.next();
    let Ok(Command::ToolResult { id, success: true, items }) = commands.try_recv() else { panic!("no answer") };
    assert_eq!(id, "tool-1");
    assert!(items[0]["text"].as_str().is_some_and(|t| t.contains("already did this")), "{items:?}");
    assert_eq!(items[1]["text"], "Scrolled the window in chrome.");
    assert!(room.running.is_none(), "it didn't scroll twice");
    // Asked once more, it's a new wish.
    room.queue.push_back(Call::new("tool-2".into(), "desktop_do".into(), steps));
    room.next();
    assert_eq!(room.running, Some("On it"));
}

#[test]
fn only_the_step_likh_already_did_is_taken_out_of_the_models_call() {
    let (mut room, commands) = at_the_desktop();
    let ask = |steps| Call::new("tool-1".into(), "desktop_do".into(), json!({"steps": steps}));
    did(&mut room, json!({"do": "scroll", "direction": "down"}));
    let mut call = ask(json!([{"do": "scroll", "direction": "down"}, {"do": "click", "target": "Next"}]));
    assert!(!room.already_done(&mut call));
    assert_eq!(call.args, json!({"steps": [{"do": "click", "target": "Next"}]}));
    // What comes after opening an app is for that app, so it's brought to the
    // front again: they may have gone elsewhere since.
    did(&mut room, json!({"do": "open", "app": "chrome"}));
    let steps = json!([{"do": "open", "app": "Google Chrome"}, {"do": "key", "keys": "ctrl+t"}]);
    let mut call = ask(steps.clone());
    assert!(!room.already_done(&mut call));
    assert_eq!(call.args["steps"], steps);
    assert!(commands.try_recv().is_err());
}

#[test]
fn likh_leaves_a_sentence_alone_once_the_model_has_acted_on_it() {
    let (mut room, _commands) = at_the_desktop();
    // The model was first and the words only came at the end.
    room.heard.asked = Some(Instant::now());
    room.heard.whole("Scroll down.");
    room.at_once(true);
    assert!(room.running.is_none());
    room.heard.next_sentence();
    // Muted, or without app access, nothing happens either.
    for (muted, desktop) in [(true, true), (false, false)] {
        room.heard.more("Scroll down.");
        quiet(&mut room);
        (room.muted, room.options.desktop) = (muted, desktop);
        room.at_once(false);
        assert!(room.running.is_none());
        room.heard.next_sentence();
    }
}

#[test]
fn a_short_command_that_needs_the_person_is_left_to_the_model() {
    let (mut room, commands) = at_the_desktop();
    did(&mut room, json!({"do": "open", "app": "chrome"}));
    let call = Call::new(room.deeds[0].id.clone(), "desktop_do".into(), json!({"steps": []}));
    room.receive(Reply::Review(call, tap("Open it?")));
    assert!(room.pending.is_none() && room.deeds.is_empty());
    assert!(commands.try_recv().is_err());
}
