//! Several steps in one tool call. A model's round trip takes seconds and a
//! step takes a fraction of one, so the model sends what it already knows it
//! wants ("press Compose, type this into Message body") and likh does it step
//! by step: every step gets the same checks and approval it would get alone,
//! controls can be named before they exist, and likh stops at the first step
//! that isn't as expected and says where it got to.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::consent::{self, Said};
use crate::targets::{Found, Named};
use crate::{Aim, Bound, Call, ClickAt, DEFAULT_TARGETS, Desktop, OBSERVATION_TTL, Open, WALK_BUDGET, app_label};
use crate::{clip, policy, quoted, targets};

const MAX_STEPS: usize = 12;
/// A named control may still be on its way (a page loading, a dialog opening).
const NAMED_WAIT: Duration = Duration::from_millis(3000);
/// The same for a `wait` step, which says it will take a while.
const WAIT_LIMIT: Duration = Duration::from_secs(10);
const LOOK_EVERY: Duration = Duration::from_millis(60);
/// No new step starts after this long: the model gives a tool call 90 s.
const RUN_LIMIT: Duration = Duration::from_secs(40);
/// How long likh waits for the person to be done with the mouse and keyboard.
const PERSON_LIMIT: Duration = Duration::from_secs(20);
/// The same for a step likh started by itself: a moment later it's not wanted.
const BRISK_LIMIT: Duration = Duration::from_millis(1500);

/// How much of a message fits on the pill.
const SHOWN: usize = 200;

/// What the person decides about a step.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub text: String,
    /// Their own words can answer it, instead of a tap.
    pub said: Option<Said>,
}

/// How the person said yes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Yes {
    /// A tap on Allow. That's input too, but not a takeover.
    Tap,
    /// What they said themselves (`Said`): their hands may be elsewhere.
    Words,
}

/// What happens while a run goes on, for the pill.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Note {
    /// A step is about to act here.
    Aim(Aim),
    /// The person has the mouse or keyboard: likh waits.
    Paused,
    Resumed,
}

pub enum Turn {
    /// The next step needs the person first. Call `advance` again with their yes.
    Ask(Ask),
    Done(Result<Vec<Value>, String>),
}

struct Step {
    name: String,
    args: Value,
    /// Whom a message goes to, in the person's words.
    to: Option<String>,
    /// Its x,y are pixels of the last picture.
    picture: bool,
}

pub struct Run {
    steps: Vec<Step>,
    next: usize,
    done: Vec<String>,
    spent: Duration,
    /// The step the person is being asked about, with its names already turned
    /// into ids: the yes is for exactly this.
    asked: Option<(Value, Ask)>,
    /// No new step starts after this: nobody waits for the answer any more.
    deadline: Option<Instant>,
    /// How long to wait for the person's hands.
    patience: Duration,
}

impl Run {
    pub fn parse(args: &Value) -> Result<Run, String> {
        let steps = args["steps"].as_array().filter(|s| !s.is_empty()).ok_or("steps must list at least one step")?;
        if steps.len() > MAX_STEPS {
            return Err(format!("At most {MAX_STEPS} steps at once."));
        }
        if let Some(bad) = args.as_object().and_then(|m| m.keys().find(|k| *k != "steps")) {
            return Err(format!("unknown argument \"{bad}\"; this tool takes steps"));
        }
        let steps = steps
            .iter()
            .enumerate()
            .map(|(i, step)| Step::parse(step).map_err(|why| format!("Step {}: {why}", i + 1)))
            .collect::<Result<_, _>>()?;
        Ok(Run {
            steps,
            next: 0,
            done: Vec::new(),
            spent: Duration::ZERO,
            asked: None,
            deadline: None,
            patience: PERSON_LIMIT,
        })
    }

    pub fn until(mut self, deadline: Instant) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// For a step likh does by itself as it's said: now, or not at all.
    pub fn brisk(mut self) -> Self {
        self.patience = BRISK_LIMIT;
        self
    }

    /// Where the run got to when the person didn't allow its next step.
    pub fn skipped(&self, why: &str) -> String {
        self.stopped_at(why)
    }

    fn stopped_at(&self, why: &str) -> String {
        let mut out = String::new();
        if self.steps.len() > 1 {
            let what = self.steps.get(self.next).map_or_else(String::new, |s| format!(" ({})", s.label()));
            out.push_str(&format!("Stopped at step {} of {}{what}: ", self.next + 1, self.steps.len()));
        }
        out.push_str(why);
        if !self.done.is_empty() {
            out.push_str(&format!("\nDone before it, don't repeat: {}", self.done.join(" ")));
        }
        let left: Vec<String> = self.steps.iter().skip(self.next + 1).map(Step::label).collect();
        if !left.is_empty() {
            out.push_str(&format!("\nNot done: {}.", left.join(", ")));
        }
        out
    }
}

impl Step {
    fn parse(step: &Value) -> Result<Step, String> {
        let mut args = step.as_object().cloned().ok_or("a step is an object like {\"do\": \"click\", ...}")?;
        // A null is an argument the model left out.
        args.retain(|_, v| !v.is_null());
        let what = args.remove("do").and_then(|v| v.as_str().map(str::to_owned)).ok_or("do is required")?;
        if !["click", "move", "menu", "type", "key", "scroll", "set", "drag", "open", "wait"].contains(&what.as_str()) {
            return Err(format!("\"{what}\" isn't click, move, menu, type, key, scroll, set, drag, open or wait"));
        }
        let to = match args.remove("to") {
            None => None,
            Some(Value::String(to)) => Some(to),
            Some(_) => return Err("to must be a name".into()),
        };
        let picture = match args.remove("picture") {
            None => false,
            Some(Value::Bool(picture)) => picture,
            Some(_) => return Err("picture must be true or false".into()),
        };
        let step = Step { name: format!("desktop_{what}"), args: Value::Object(args), to, picture };
        if what == "wait" {
            step.target("target").filter(|t| !t.trim().is_empty()).ok_or("wait needs the target to wait for")?;
        } else {
            // Every step is checked before the first one runs.
            Call::parse(&step.name, &step.args)?;
        }
        if picture && what == "click" && step.target("target").is_none_or(|t| t.trim().is_empty()) {
            return Err("say in target what's there in the picture".into());
        }
        Ok(step)
    }

    fn target(&self, key: &str) -> Option<&str> {
        self.args[key].as_str()
    }

    /// `click “Send”`, for saying which step a run stopped at.
    fn label(&self) -> String {
        let what = self.name.trim_start_matches("desktop_");
        let on = ["target", "keys", "path", "app", "url", "direction", "text"].iter().find_map(|k| self.target(k));
        on.map_or_else(|| what.to_owned(), |on| format!("{what} “{}”", clip(on, 40)))
    }
}

impl Desktop {
    /// Do the run's steps until it's finished, a step can't run, or one needs
    /// the person. `yes`: how they just agreed to the step it stopped at.
    pub fn advance(&mut self, run: &mut Run, mut yes: Option<Yes>, tell: &mut dyn FnMut(Note)) -> Turn {
        let _dpi = self.os.thread_scope();
        let started = Instant::now();
        while run.next < run.steps.len() {
            let late = yes.is_none() && run.deadline.is_some_and(|at| Instant::now() > at);
            if late || run.spent + started.elapsed() > RUN_LIMIT {
                return self.stop(run, "that was long enough for one go");
            }
            match self.step(run, yes.take(), tell) {
                Ok(None) => run.next += 1,
                Ok(Some(ask)) => {
                    run.spent += started.elapsed();
                    return Turn::Ask(ask);
                }
                Err(why) => return self.stop(run, &why),
            }
        }
        Turn::Done(Ok(self.report_seen(run.done.join("\n"))))
    }

    /// The run ends here. What's on screen now goes along, so the model can
    /// carry on without asking for it.
    fn stop(&mut self, run: &Run, why: &str) -> Turn {
        let why = run.stopped_at(why);
        // Stopped by the person or the lock: nothing more is read.
        if self.check_live().is_err() || self.check_unlocked().is_err() {
            return Turn::Done(Err(why));
        }
        let _ = self.look_again();
        let now = self.report(why);
        Turn::Done(Err(now.first().and_then(|v| v["text"].as_str()).unwrap_or_default().to_owned()))
    }

    fn step(&mut self, run: &mut Run, yes: Option<Yes>, tell: &mut dyn FnMut(Note)) -> Result<Option<Ask>, String> {
        self.check_live()?;
        self.check_unlocked()?;
        let Some(step) = run.steps.get(run.next) else { return Ok(None) };
        if yes == Some(Yes::Tap) {
            self.watch.note_own_input(Instant::now());
        }
        self.wait_for_person(run.patience, tell)?;
        let last = run.next + 1 == run.steps.len();
        let args = match run.asked.take().filter(|_| yes.is_some()) {
            Some((args, shown)) => {
                self.still_the_same(step, &args, &shown)?;
                args
            }
            None => {
                self.be_ready(step, run.next == 0)?;
                if step.name == "desktop_wait" {
                    let target = step.target("target").unwrap_or_default().to_owned();
                    self.find_named(&target, Named::Any, WAIT_LIMIT, true)?;
                    run.done.push(format!("“{}” is there.", clip(&target, 60)));
                    return Ok(None);
                }
                let args = self.with_ids(step)?;
                if let Some(text) = self.approval(&step.name, &args)? {
                    // Keys and typing go without reading the controls first, but
                    // whom a message is for is read off them.
                    if self.bound.as_ref().is_some_and(|b| b.targets.is_empty()) {
                        self.look_again()?;
                    }
                    let ask = self.who_decides(&step.name, &args, step.to.as_deref(), text);
                    run.asked = Some((args, ask.clone()));
                    return Ok(Some(ask));
                }
                args
            }
        };
        if let Some(aim) = self.aim(&step.name, &args) {
            tell(Note::Aim(aim));
        }
        let call = self.cleared(&step.name, &args)?;
        let opens = matches!(call, Call::Open(_));
        let app = self.bound.as_ref().map(|b| b.window.pid);
        run.done.push(self.act(call, !last)?);
        // Something else came to the front by itself: the steps left weren't for it.
        let now = self.bound.as_ref().map(|b| b.window.pid);
        if !last && !opens && now != app {
            run.next += 1;
            return Err("a different app is in front now".into());
        }
        Ok(None)
    }

    /// A yes to a message was to what the pill showed: this person, this chat,
    /// these words. They may have switched chats or typed more since.
    fn still_the_same(&mut self, step: &Step, args: &Value, shown: &Ask) -> Result<(), String> {
        if !matches!(shown.said, Some(Said::Person { .. })) {
            return Ok(());
        }
        self.look_again()?;
        let now = self.approval(&step.name, args)?;
        let now = now.map(|text| self.who_decides(&step.name, args, step.to.as_deref(), text));
        if now.as_ref() == Some(shown) {
            return Ok(());
        }
        Err("the chat or the message changed after likh showed it, so it wasn't sent. Look at it and ask again.".into())
    }

    /// Wait until the person lets go of the mouse and keyboard.
    fn wait_for_person(&mut self, patience: Duration, tell: &mut dyn FnMut(Note)) -> Result<(), String> {
        // Typing in the app in front isn't a takeover of the one behind.
        let elsewhere = self.bound.as_ref().is_some_and(|b| b.behind);
        if !self.guards.input || elsewhere {
            return Ok(());
        }
        let started = Instant::now();
        let mut paused = false;
        while let Err(why) = self.watch.check(Instant::now(), (self.last_input)(&self.os)) {
            self.check_live()?;
            self.check_unlocked()?;
            if started.elapsed() > patience {
                return Err(why);
            }
            if !std::mem::replace(&mut paused, true) {
                tell(Note::Paused);
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        if paused {
            tell(Note::Resumed);
        }
        Ok(())
    }

    /// Bind the window a step is for. A step that names no control from an
    /// earlier look is about whatever the person has in front of them now.
    fn be_ready(&mut self, step: &Step, first: bool) -> Result<(), String> {
        if step.name == "desktop_open" {
            return Ok(());
        }
        let named = ["target", "to_target"].iter().filter_map(|k| step.target(k)).collect::<Vec<_>>();
        let by_id = named.iter().any(|t| self.has_target(t) || targets::looks_like_id(t));
        if let Some(bound) = &self.bound {
            let old = bound.at.elapsed() > OBSERVATION_TTL;
            let elsewhere = first && !bound.behind && self.guards.foreground && !self.is_front(&bound.window);
            if by_id || !(old || elsewhere) {
                return Ok(());
            }
        } else if by_id {
            return Err("Look first: call desktop_observe.".into());
        }
        let window = self.not_likh(self.os.foreground()?)?;
        if !named.is_empty() || step.args.get("x").is_some() {
            let walk = self.os.controls(&window, false, WALK_BUDGET)?;
            return self.look(window, false, walk, false, None, DEFAULT_TARGETS);
        }
        // A key, a scroll or typed text goes to the window itself: reading
        // its controls first would only make the person wait.
        self.bound = Some(Bound {
            window,
            displays: self.os.displays()?,
            targets: Vec::new(),
            lines: Vec::new(),
            signature: 0,
            include_text: false,
            full: String::new(),
            behind: false,
            at: Instant::now(),
        });
        Ok(())
    }

    fn has_target(&self, id: &str) -> bool {
        self.bound.as_ref().is_some_and(|b| b.targets.iter().any(|t| t.id == id))
    }

    /// The step's arguments with every named control turned into its id.
    fn with_ids(&mut self, step: &Step) -> Result<Value, String> {
        let mut args = step.args.clone();
        for (key, x) in [("target", "x"), ("to_target", "to_x")] {
            let Some(wanted) = step.target(key) else { continue };
            // With a point, the name only says what's there.
            if args[x].is_number() {
                continue;
            }
            if self.has_target(wanted) || targets::looks_like_id(wanted) {
                continue;
            }
            let kind = if step.name == "desktop_type" { Named::Field } else { Named::Any };
            args[key] = json!(self.find_named(wanted, kind, NAMED_WAIT, false)?);
        }
        for (x, y) in [("x", "y"), ("to_x", "to_y")] {
            if step.picture
                && let (Some(px), Some(py)) = (args[x].as_f64(), args[y].as_f64())
            {
                let (at_x, at_y) = self.picture_point(px, py)?;
                args[x] = json!(at_x);
                args[y] = json!(at_y);
            }
        }
        Ok(args)
    }

    /// The control called `wanted`, looking again until it's there. `any`: more
    /// than one is fine, the caller only wants to know that it came.
    fn find_named(&mut self, wanted: &str, kind: Named, limit: Duration, any: bool) -> Result<String, String> {
        let started = Instant::now();
        loop {
            let bound = self.bound.as_ref().ok_or("Look first: call desktop_observe.")?;
            match targets::named(wanted, kind, bound.targets.iter().map(|t| (&t.id, &t.snap))) {
                Found::One(id) => return Ok(id),
                Found::Many(ids) if any => return Ok(ids.into_iter().next().unwrap_or_default()),
                Found::Many(ids) => {
                    let list: Vec<&str> =
                        bound.lines.iter().filter(|l| ids.contains(&l.id)).take(6).map(|l| l.text.as_str()).collect();
                    return Err(format!(
                        "{} controls are called {}. Use the id of the right one:\n{}",
                        ids.len(),
                        quoted(wanted),
                        list.join("\n")
                    ));
                }
                Found::None if started.elapsed() >= limit => {
                    return Err(format!("there's no {} in {}", quoted(wanted), app_label(&bound.window)));
                }
                Found::None => {}
            }
            std::thread::sleep(LOOK_EVERY);
            self.check_live()?;
            self.check_unlocked()?;
            self.look_again()?;
        }
    }

    /// Read the window being worked in again.
    fn look_again(&mut self) -> Result<(), String> {
        let (window, behind, include_text) = match &self.bound {
            Some(b) if b.behind => (self.os.refresh(&b.window).ok_or("Its window closed.")?, true, b.include_text),
            Some(b) if !self.guards.foreground => {
                (self.os.refresh(&b.window).ok_or("Its window closed.")?, false, b.include_text)
            }
            Some(b) => (self.os.foreground()?, false, b.include_text),
            None => (self.os.foreground()?, false, false),
        };
        if window.pid == std::process::id() {
            return Err("likh's own window is in front.".into());
        }
        let walk = self.os.controls(&window, include_text, WALK_BUDGET)?;
        let same = self.bound.as_ref().is_some_and(|b| b.signature == crate::signature(&window, &walk));
        if same {
            return Ok(());
        }
        self.look(window, behind, walk, include_text, None, DEFAULT_TARGETS)
    }

    /// Who can say yes to this: a tap, or what the person already said.
    fn who_decides(&self, name: &str, args: &Value, to: Option<&str>, text: String) -> Ask {
        let tap = |text| Ask { text, said: None };
        let Ok(call) = Call::parse(name, args) else { return tap(text) };
        let bound = self.bound.as_ref().filter(|b| !b.behind);
        match (&call, bound) {
            (Call::Open(Open::Url(url)), _) => Ask { text, said: consent::site(url).map(Said::Site) },
            (Call::Click { at: ClickAt::Target(id), .. }, Some(b))
                if b.targets.iter().any(|t| t.id == *id && policy::is_send(&t.snap.name)) =>
            {
                self.message(b, to, false).unwrap_or_else(|| tap(text))
            }
            (Call::Key { combo, target: None, repeat: 1, hold: None }, Some(b)) if policy::is_plain_enter(combo) => {
                // An address in the address bar is a link: the site they named.
                if let Some(host) = self.address_typed(b).as_deref().and_then(consent::site) {
                    return Ask { text, said: Some(Said::Site(host)) };
                }
                self.message(b, to, true).unwrap_or_else(|| tap(text))
            }
            _ => tap(text),
        }
    }

    /// The link Enter would open, when the keyboard is in an address bar.
    fn address_typed(&self, b: &Bound) -> Option<String> {
        let (element, field) = self.os.focused().ok().flatten()?;
        let address_bar = field.pid == b.window.pid && !field.secure && policy::is_search_field(&field.name);
        let text = address_bar.then(|| self.os.value(&element)).flatten()?;
        policy::typed_link(&text)
    }

    /// A message to one person, shown before it goes: whom, where and what.
    /// None when likh can't tell all three from the screen itself. `enter`: it
    /// goes with the Enter key, from the field that has the keyboard.
    fn message(&self, b: &Bound, to: Option<&str>, enter: bool) -> Option<Ask> {
        let to = to.map(str::trim)?;
        let fields = || b.targets.iter().filter(|t| targets::is_text_input(t.snap.role) && !t.snap.secure);
        // A name in a list of chats says nothing about which one is open. The
        // title or the message field does ("Message to Sam").
        let chat = std::iter::once(&b.window.title)
            .chain(fields().map(|t| &t.snap.name))
            .find_map(|label| consent::chat_with(to, label, &b.window.app))?;
        let labels = || [&b.window.app, &b.window.title].into_iter().chain(b.targets.iter().map(|t| &t.snap.name));
        let (window, draft) = self.draft.as_ref()?;
        if labels().any(|l| policy::mentions_money(l))
            || [&b.window.app, &b.window.title].into_iter().any(|l| consent::is_mail(l))
            || fields().any(|t| consent::is_mail_field(&t.snap.name))
            || policy::is_shell_program(&b.window.app)
            || !self.os.same_window(window, &b.window)
        {
            return None;
        }
        // The field may hold more than likh typed: show all of what goes, or ask.
        let holds = |v: &String| v.contains(draft.as_str());
        let words = if enter {
            self.os.focused().ok().flatten().and_then(|(element, _)| self.os.value(&element)).filter(holds)
        } else {
            fields().find_map(|t| self.os.value(&t.element).filter(holds))
        }?;
        if words.trim() != draft.trim() && words.chars().count() > SHOWN {
            return None;
        }
        Some(Ask {
            text: format!("Sending to {} in {}: “{}”", clip(to, 40), app_label(&b.window), clip(&words, SHOWN)),
            said: Some(Said::Person { name: to.to_owned(), chat }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(steps: Value) -> Result<Run, String> {
        Run::parse(&json!({"steps": steps}))
    }

    #[test]
    fn every_step_is_checked_before_the_first_one_runs() {
        assert!(steps(json!([{"do": "open", "app": "Chrome"}, {"do": "click", "target": "Search"}])).is_ok());
        for (bad, why) in [
            (json!([]), "at least one"),
            (json!([{"target": "x"}]), "Step 1: do is required"),
            (json!([{"do": "key", "keys": "tab"}, {"do": "shell", "text": "rm"}]), "Step 2: \"shell\" isn't"),
            (json!([{"do": "key", "keys": "tab"}, {"do": "click"}]), "Step 2: give either target"),
            (json!([{"do": "open", "app": "cmd"}]), "runs commands"),
            (json!([{"do": "wait"}]), "wait needs"),
            (json!([{"do": "type", "text": "x", "bogus": 1}]), "unknown argument \"bogus\""),
            (json!(vec![json!({"do": "key", "keys": "tab"}); 13]), "At most 12"),
        ] {
            let err = steps(bad.clone()).err().unwrap_or_else(|| panic!("{bad} was taken"));
            assert!(err.contains(why), "{bad}: {err}");
        }
    }

    #[test]
    fn a_stopped_run_says_what_was_done_and_what_was_not() {
        let mut run = steps(json!([
            {"do": "click", "target": "Compose"},
            {"do": "type", "target": "Body", "text": "hi"},
            {"do": "click", "target": "Send"},
        ]))
        .unwrap_or_else(|e| panic!("{e}"));
        run.next = 1;
        run.done.push("Pressed “Compose”.".into());
        assert_eq!(
            run.skipped("there's no “Body”"),
            "Stopped at step 2 of 3 (type “Body”): there's no “Body”\nDone before it, don't repeat: Pressed “Compose”.\nNot done: click “Send”."
        );
    }

    #[test]
    fn nothing_runs_when_the_screen_is_locked_or_live_has_stopped() {
        let mut run = steps(json!([{"do": "scroll", "direction": "down"}])).unwrap_or_else(|e| panic!("{e}"));
        let mut d = Desktop::new();
        d.locked = || true;
        let Turn::Done(Err(why)) = d.advance(&mut run, None, &mut |_| {}) else { panic!("it ran") };
        assert_eq!(why, crate::LOCKED);
        let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut d = Desktop::new().with_cancellation(stopped);
        d.locked = || false;
        let Turn::Done(Err(why)) = d.advance(&mut run, None, &mut |_| {}) else { panic!("it ran") };
        assert_eq!(why, "Live stopped.");
    }

    #[test]
    fn a_link_waits_for_the_persons_own_words_and_a_long_one_for_a_tap() {
        let mut d = Desktop::new();
        d.locked = || false;
        let mut ask = |url: &str| {
            let mut run = steps(json!([{"do": "open", "url": url}])).unwrap_or_else(|e| panic!("{e}"));
            match d.advance(&mut run, None, &mut |_| {}) {
                Turn::Ask(ask) => ask,
                Turn::Done(_) => panic!("{url} opened"),
            }
        };
        let said = ask("https://www.youtube.com/results?search_query=rust").said;
        assert_eq!(said, Some(Said::Site("www.youtube.com".into())));
        assert_eq!(ask(&format!("https://youtube.com/?d={}", "x".repeat(300))).said, None);
    }

    #[test]
    fn a_yes_is_only_for_the_step_that_was_shown() {
        let mut d = Desktop::new();
        d.locked = || false;
        let link = json!({"url": "https://example.com/a"});
        assert!(d.approval("desktop_open", &link).is_ok_and(|ask| ask.is_some()));
        assert_eq!(
            d.pending.get(),
            Some(crate::call_hash("desktop_open", &link, "Open https://example.com/a in your browser?"))
        );
        // Another step's arguments don't get in on it.
        let other = json!({"url": "https://example.com/b"});
        assert!(d.cleared("desktop_open", &other).is_err_and(|e| e.starts_with("This needs the person's approval")));
    }

    /// Is the tool clear enough for a model? Give one `Desktop::tools()` (the
    /// file `LIKH_TOOLS`, written here) and requests, save its calls as a JSON
    /// list of `{"steps": [...]}` in `LIKH_CALLS`, and run this again.
    #[test]
    #[ignore = "a check on what a model wrote: see its comment"]
    #[allow(clippy::print_stdout)]
    fn a_models_calls_are_taken() {
        let path = |name: &str| std::env::var_os(name).map(std::path::PathBuf::from);
        if let Some(tools) = path("LIKH_TOOLS") {
            std::fs::write(tools, json!(Desktop::tools()).to_string()).expect("write the tools");
        }
        let Some(calls) = path("LIKH_CALLS") else { return };
        let calls: Vec<Value> = serde_json::from_slice(&std::fs::read(calls).expect("read")).expect("a JSON list");
        for (i, call) in calls.iter().enumerate() {
            match Run::parse(call) {
                Ok(run) => println!("{}: {} steps, taken", i + 1, run.steps.len()),
                Err(why) => println!("{}: REFUSED, {why}: {call}", i + 1),
            }
        }
    }
}
