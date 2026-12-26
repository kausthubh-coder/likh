//! Typed T3 thread operations over the signed-in MCP connection. Each write
//! takes checked values and re-reads the thread first, so a change the
//! caller's approval card didn't show stops it ([`T3Error::Changed`]).

use crate::error::{Result, T3Error};
use crate::mcp::Mcp;
use crate::oauth::Credential;
use crate::valid::{self, GroupId, ProjectId, RunId, ThreadId};
use serde_json::{Map, Value, json};

const PAGE: u64 = 100;
const MAX_PAGES: usize = 20;
const MESSAGE_CLIP: u64 = 4_000;

pub const GROUP_COLORS: &[&str] = &[
    "gray", "red", "orange", "amber", "yellow", "lime", "green", "emerald", "teal", "cyan", "sky", "blue", "indigo",
    "violet", "purple", "fuchsia", "pink", "rose",
];

pub const STATUSES: &[&str] = &[
    "idle",
    "preparing",
    "queued",
    "starting",
    "running",
    "waiting",
    "completed",
    "interrupted",
    "failed",
    "cancelled",
    "rolled_back",
];

// ---------- what comes back ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment {
    pub environment_id: String,
    pub label: String,
    pub server_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: ProjectId,
    pub title: String,
    pub workspace_root: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupIcon {
    Lucide { name: String, color: String },
    Emoji { emoji: String },
    Monogram { text: String, color: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    pub icon: Option<GroupIcon>,
}

impl Group {
    /// A group to put threads in. A new group gets `GroupId::new_random()`
    /// and an icon; reuse an existing one by passing it exactly as a thread
    /// listing shows it.
    pub fn new(id: GroupId, name: &str, icon: Option<GroupIcon>) -> Result<Group> {
        let icon = match icon {
            None => None,
            Some(GroupIcon::Lucide { name, color }) => {
                Some(GroupIcon::Lucide { name: valid::slug("icon name", &name)?, color: color_of(&color)? })
            }
            Some(GroupIcon::Emoji { emoji }) => {
                let emoji = valid::line("emoji", &emoji, 8)?;
                Some(GroupIcon::Emoji { emoji })
            }
            Some(GroupIcon::Monogram { text, color }) => Some(GroupIcon::Monogram {
                text: valid::line("monogram", &text, 3)?,
                color: color.as_deref().map(color_of).transpose()?,
            }),
        };
        Ok(Group { id, name: valid::group_name(name)?, icon })
    }

    fn to_json(&self) -> Value {
        let mut g = json!({ "id": self.id.as_str(), "name": self.name });
        if let Some(icon) = &self.icon {
            g["icon"] = match icon {
                GroupIcon::Lucide { name, color } => {
                    json!({ "kind": "lucide", "name": name, "color": color })
                }
                GroupIcon::Emoji { emoji } => json!({ "kind": "emoji", "emoji": emoji }),
                GroupIcon::Monogram { text, color } => {
                    let mut m = json!({ "kind": "monogram", "text": text });
                    if let Some(color) = color {
                        m["color"] = json!(color);
                    }
                    m
                }
            };
        }
        g
    }

    fn from_json(v: &Value) -> Option<Group> {
        let id = GroupId::parse(v["id"].as_str()?).ok()?;
        let icon = match v["icon"]["kind"].as_str() {
            Some("lucide") => Some(GroupIcon::Lucide {
                name: v["icon"]["name"].as_str()?.to_string(),
                color: v["icon"]["color"].as_str().unwrap_or("gray").to_string(),
            }),
            Some("emoji") => Some(GroupIcon::Emoji { emoji: v["icon"]["emoji"].as_str()?.to_string() }),
            Some("monogram") => Some(GroupIcon::Monogram {
                text: v["icon"]["text"].as_str()?.to_string(),
                color: v["icon"]["color"].as_str().map(str::to_string),
            }),
            _ => None,
        };
        Some(Group { id, name: v["name"].as_str()?.to_string(), icon })
    }
}

fn color_of(color: &str) -> Result<String> {
    if GROUP_COLORS.contains(&color) {
        Ok(color.to_string())
    } else {
        Err(T3Error::Invalid(format!("T3 has no group color {:?}.", valid::clip(color, 20))))
    }
}

/// One row of a thread list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadSummary {
    pub thread_id: ThreadId,
    pub project_id: String,
    pub title: String,
    /// T3's own status word (`idle`, `running`, `waiting`, ...).
    pub status: String,
    pub waiting_for_input: bool,
    pub provider: String,
    pub model: String,
    pub latest_run_id: Option<String>,
    pub pinned: bool,
    pub settled: bool,
    pub snoozed: bool,
    pub group: Option<Group>,
    pub subagent: bool,
    pub updated_at: String,
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadList {
    pub threads: Vec<ThreadSummary>,
    /// T3's count of matching threads, when it gives one.
    pub total: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// `user` or `assistant`.
    pub role: String,
    pub text: String,
    pub truncated: bool,
}

/// One thread as `t3_thread_read` reports it, with its latest messages
/// oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadDetail {
    pub thread_id: ThreadId,
    pub project_id: String,
    pub title: String,
    pub status: String,
    pub active_run_id: Option<RunId>,
    pub pending_requests: u64,
    pub provider: String,
    pub model: String,
    pub pinned: bool,
    pub settled: bool,
    pub snoozed: bool,
    pub archived: bool,
    pub group: Option<Group>,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    pub link: Option<String>,
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedThread {
    pub thread_id: ThreadId,
    pub project_id: String,
    pub link: Option<String>,
}

/// What a group change did, with the previous group for undo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupChange {
    pub thread_id: ThreadId,
    pub previous: Option<Group>,
    pub now: Option<Group>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteerOutcome {
    /// T3's word for what happened: `steered`, or `queued`/`started` if the
    /// run ended between the check and the send.
    pub delivery: String,
    pub run_id: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterruptOutcome {
    /// `interrupt_requested`, or the run's end state if it already ended.
    pub status: String,
    pub run_id: Option<String>,
}

// ---------- what goes in ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadScope {
    Project(ProjectId),
    AllProjects,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadQuery {
    pub scope: ThreadScope,
    /// Only these statuses (from [`STATUSES`]); empty means all.
    pub statuses: Vec<String>,
    pub title_contains: Option<String>,
    pub include_subagents: bool,
    /// At most this many rows (1..=500).
    pub limit: usize,
}

impl ThreadQuery {
    pub fn new(scope: ThreadScope) -> Self {
        ThreadQuery { scope, statuses: Vec::new(), title_contains: None, include_subagents: false, limit: 50 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    pub provider: String,
    pub model: String,
    /// Option ids and values from T3's capabilities (`effort=high`).
    pub options: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Workspace {
    /// The project's own folder (T3's default).
    ProjectFolder,
    /// A new git worktree from `base` (for example `origin/main`).
    NewWorktree { base: String, branch: Option<String>, start_from_origin: bool },
}

/// A thread to create and leave idle: no first message, no provider turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewThread {
    pub project: ProjectId,
    pub title: String,
    /// None: the project's default model (T3 refuses if it has none).
    pub model: Option<ModelChoice>,
    pub workspace: Workspace,
    /// Sent as T3's `clientRequestId`: a retry with the same value can't make
    /// a second thread. [`NewThread::new`] makes a fresh one.
    pub request_id: String,
}

impl NewThread {
    pub fn new(project: ProjectId, title: &str) -> Result<NewThread> {
        Ok(NewThread {
            project,
            title: valid::line("title", title, valid::TITLE_MAX)?,
            model: None,
            workspace: Workspace::ProjectFolder,
            request_id: valid::uuid()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Organize {
    Pin,
    Unpin,
    /// Until an RFC 3339 time, or until woken.
    Snooze {
        until: Option<String>,
    },
    Unsnooze,
    Settle,
    Unsettle,
    Archive,
    Unarchive,
    MarkUnread,
}

impl Organize {
    fn action(&self) -> &'static str {
        match self {
            Organize::Pin => "pin",
            Organize::Unpin => "unpin",
            Organize::Snooze { .. } => "snooze",
            Organize::Unsnooze => "unsnooze",
            Organize::Settle => "settle",
            Organize::Unsettle => "unsettle",
            Organize::Archive => "archive",
            Organize::Unarchive => "unarchive",
            Organize::MarkUnread => "mark_unread",
        }
    }
}

// ---------- the client ----------

/// A signed-in connection to one T3 server. Blocking; keep it on a worker
/// thread. Dropping it ends the MCP session (the sign-in stays).
pub struct T3Client {
    mcp: Mcp,
    operate: bool,
}

impl T3Client {
    /// Opens the MCP session. Fails with [`T3Error::Expired`] if T3 no longer
    /// accepts the credential: forget it and sign in again.
    pub fn connect(credential: &Credential) -> Result<T3Client> {
        if credential.is_expired() {
            return Err(T3Error::Expired);
        }
        let mut client = T3Client { mcp: Mcp::new(credential), operate: credential.can_operate() };
        client.environment()?;
        Ok(client)
    }

    /// Connects the same eleven local operations to the Live tool dispatcher.
    /// Likh constructs each argument object after validating the model's input,
    /// and compares the approved thread state again immediately before a write.
    /// No environment selection, command, or arbitrary MCP name passes this boundary.
    #[doc(hidden)]
    pub fn voice_request(&mut self, operation: &str, args: Value) -> Result<Value> {
        let Some(fields) = args.as_object() else { return Err(T3Error::Invalid("Expected T3 arguments.".into())) };
        if fields.contains_key("environmentId") || fields.contains_key("environment") {
            return Err(T3Error::Denied("Live controls the connected T3 environment only.".into()));
        }
        let write = match operation {
            "t3_environment_read" | "t3_project_list" | "t3_thread_list" | "t3_thread_read" => false,
            "t3_thread_configure" => fields.len() != 1 || !fields.contains_key("threadId"),
            "t3_thread_launch"
            | "t3_thread_group"
            | "t3_thread_organize"
            | "t3_thread_interrupt"
            | "t3_thread_send" => true,
            _ => return Err(T3Error::Invalid("No such Live operation.".into())),
        };
        if write && !self.operate {
            return Err(T3Error::Denied("T3 granted read-only access.".into()));
        }
        self.mcp.call_tool(operation, args)
    }

    pub fn can_operate(&self) -> bool {
        self.operate
    }

    pub fn environment(&mut self) -> Result<Environment> {
        let v = self.mcp.call_tool("t3_environment_read", json!({}))?;
        Ok(Environment {
            environment_id: str_of(&v, "environmentId"),
            label: str_of(&v, "label"),
            server_version: str_of(&v, "serverVersion"),
        })
    }

    pub fn projects(&mut self) -> Result<Vec<Project>> {
        let mut out = Vec::new();
        let mut cursor = 0u64;
        for _ in 0..MAX_PAGES {
            let page = self.mcp.call_tool("t3_project_list", json!({ "cursor": cursor, "limit": PAGE }))?;
            for p in array(&page, "projects") {
                if let Ok(id) = ProjectId::parse(p["id"].as_str().unwrap_or("")) {
                    out.push(Project { id, title: str_of(p, "title"), workspace_root: str_of(p, "workspaceRoot") });
                }
            }
            match page["nextCursor"].as_u64() {
                Some(next) if next > cursor => cursor = next,
                _ => break,
            }
        }
        Ok(out)
    }

    pub fn threads(&mut self, query: &ThreadQuery) -> Result<ThreadList> {
        if !(1..=500).contains(&query.limit) {
            return Err(T3Error::Invalid("Ask for 1 to 500 threads.".into()));
        }
        if query.statuses.len() > 10 {
            return Err(T3Error::Invalid("Filter on at most 10 statuses.".into()));
        }
        if let Some(bad) = query.statuses.iter().find(|s| !STATUSES.contains(&s.as_str())) {
            return Err(T3Error::Invalid(format!("T3 has no thread status {:?}.", valid::clip(bad, 20))));
        }
        let mut params = Map::new();
        match &query.scope {
            ThreadScope::Project(p) => params.insert("projectId".into(), json!(p.as_str())),
            ThreadScope::AllProjects => params.insert("allProjects".into(), json!(true)),
        };
        if !query.statuses.is_empty() {
            params.insert("statuses".into(), json!(query.statuses));
        }
        if let Some(t) = &query.title_contains {
            params.insert("titleContains".into(), json!(valid::line("title filter", t, 80)?));
        }
        if query.include_subagents {
            params.insert("includeSubagents".into(), json!(true));
        }
        let mut threads = Vec::new();
        let mut total = None;
        let mut cursor = 0u64;
        for _ in 0..MAX_PAGES {
            params.insert("cursor".into(), json!(cursor));
            params.insert("limit".into(), json!(PAGE.min((query.limit - threads.len()) as u64)));
            let page = self.mcp.call_tool("t3_thread_list", Value::Object(params.clone()))?;
            total = page["total"].as_u64().or(total);
            threads.extend(array(&page, "threads").iter().filter_map(summary));
            match page["nextCursor"].as_u64() {
                Some(next) if next > cursor && threads.len() < query.limit => cursor = next,
                _ => break,
            }
        }
        threads.truncate(query.limit);
        Ok(ThreadList { threads, total })
    }

    /// The thread and its latest `messages` (0..=20) messages.
    pub fn thread(&mut self, thread_id: &ThreadId, messages: u8) -> Result<ThreadDetail> {
        if messages > 20 {
            return Err(T3Error::Invalid("Read at most 20 messages.".into()));
        }
        let read = self.mcp.call_tool(
            "t3_thread_read",
            json!({
                "threadId": thread_id.as_str(),
                "view": "messages",
                "limit": messages.max(1),
                "runLimit": 1,
                "maxCharsPerItem": MESSAGE_CLIP,
            }),
        )?;
        let t = &read["thread"];
        if !t.is_object() {
            return Err(T3Error::Protocol("t3_thread_read returned no thread".into()));
        }
        let mut items: Vec<Message> = array(&read, "items")
            .iter()
            .filter_map(|i| {
                let role = match i["type"].as_str()? {
                    "user_message" => "user",
                    "assistant_message" => "assistant",
                    _ => return None,
                };
                Some(Message {
                    role: role.to_string(),
                    text: i["text"].as_str().unwrap_or("").to_string(),
                    truncated: i["textTruncated"] == true,
                })
            })
            .collect();
        // T3 pages back from the newest message, and each page is in time order.
        let extra = items.len().saturating_sub(messages as usize);
        items.drain(..extra);
        Ok(ThreadDetail {
            thread_id: ThreadId::parse(t["threadId"].as_str().unwrap_or(""))?,
            project_id: str_of(t, "projectId"),
            title: str_of(t, "title"),
            status: str_of(t, "status"),
            active_run_id: t["activeRunId"].as_str().and_then(|r| RunId::parse(r).ok()),
            pending_requests: t["pendingRequestCount"].as_u64().unwrap_or(0),
            provider: str_of(t, "providerInstanceId"),
            model: str_of(t, "model"),
            pinned: t["pinned"] == true,
            settled: t["settled"] == true,
            snoozed: t["snoozed"] == true,
            archived: t["archived"] == true,
            group: Group::from_json(&t["group"]),
            branch: opt_str(t, "branch"),
            worktree_path: opt_str(t, "worktreePath"),
            link: opt_str(t, "link"),
            messages: items,
        })
    }

    /// Creates a thread and leaves it idle: no first message, so no provider
    /// turn starts. Modes come from the project, capped at what the person
    /// approved for Likh.
    pub fn create_thread(&mut self, new: &NewThread) -> Result<CreatedThread> {
        let title = valid::line("title", &new.title, valid::TITLE_MAX)?;
        let request_id = valid::line("request id", &new.request_id, 64)?;
        let mut params = json!({
            "projectId": new.project.as_str(),
            "title": title,
            "clientRequestId": request_id,
        });
        if let Some(choice) = &new.model {
            let mut options = Map::new();
            for (k, v) in &choice.options {
                let value = match v.as_str() {
                    "true" => json!(true),
                    "false" => json!(false),
                    other => json!(valid::slug("option value", other)?),
                };
                options.insert(valid::slug("option", k)?, value);
            }
            let mut selection = json!({
                "instanceId": valid::slug("provider", &choice.provider)?,
                "model": valid::slug("model", &choice.model)?,
            });
            if !options.is_empty() {
                selection["options"] = Value::Object(options);
            }
            params["modelSelection"] = selection;
        }
        if let Workspace::NewWorktree { base, branch, start_from_origin } = &new.workspace {
            let mut strategy = json!({
                "type": "worktree",
                "baseRef": valid::slug("base branch", base)?,
                "startFromOrigin": start_from_origin,
            });
            if let Some(branch) = branch {
                strategy["branch"] = json!(valid::slug("branch", branch)?);
            }
            params["workspaceStrategy"] = strategy;
        }
        let out = self.mcp.call_tool("t3_thread_launch", params)?;
        if !out["runId"].is_null() {
            // Can't happen without a message; say so loudly if T3 ever changes.
            return Err(T3Error::Protocol("T3 started a run for a thread created without a message".into()));
        }
        Ok(CreatedThread {
            thread_id: ThreadId::parse(out["threadId"].as_str().unwrap_or(""))?,
            project_id: str_of(&out, "projectId"),
            link: opt_str(&out, "link"),
        })
    }

    /// Puts the thread in `target`, or takes it out of its group with `None`.
    /// `expected_current` is the group id the caller showed the person (None
    /// for "in no group"); anything else stops it. A thread in another group
    /// is taken out first, as T3 requires. The result is read back from T3.
    pub fn set_group(
        &mut self,
        thread_id: &ThreadId,
        target: Option<&Group>,
        expected_current: Option<&GroupId>,
    ) -> Result<GroupChange> {
        let before = self.thread(thread_id, 0)?;
        let current = before.group.clone();
        if current.as_ref().map(|g| &g.id) != expected_current {
            return Err(T3Error::Changed(format!("Thread \"{}\" is now {}.", before.title, describe_group(&current))));
        }
        let same = match (&current, target) {
            (Some(c), Some(t)) => c.id == t.id,
            (None, None) => true,
            _ => false,
        };
        if !same {
            if current.is_some() {
                self.group_tool(json!({ "threadId": thread_id.as_str(), "action": "ungroup" }))?;
            }
            if let Some(target) = target {
                self.group_tool(json!({
                    "threadId": thread_id.as_str(),
                    "action": "group",
                    "group": target.to_json(),
                }))?;
            }
        }
        let after = self.thread(thread_id, 0)?;
        if after.group.as_ref().map(|g| &g.id) != target.map(|g| &g.id) {
            return Err(T3Error::Protocol(format!(
                "T3 accepted the change but the thread is {}",
                describe_group(&after.group)
            )));
        }
        Ok(GroupChange { thread_id: thread_id.clone(), previous: current, now: after.group })
    }

    fn group_tool(&mut self, args: Value) -> Result<()> {
        match self.mcp.call_tool("t3_thread_group", args) {
            Err(T3Error::Refused { code, .. }) if code == "tool_unavailable" => Err(T3Error::Denied(
                "thread groups are off in this T3. Turn on Thread groups in T3's Settings → Labs.".into(),
            )),
            other => other.map(|_| ()),
        }
    }

    /// Pin, snooze, settle, archive or mark unread. Returns the thread as T3
    /// reports it afterwards (settling a running thread applies at turn end).
    pub fn organize(&mut self, thread_id: &ThreadId, action: &Organize) -> Result<ThreadDetail> {
        let mut params = json!({ "threadId": thread_id.as_str(), "action": action.action() });
        if let Organize::Snooze { until: Some(until) } = action {
            params["snoozedUntil"] = json!(valid::timestamp(until)?);
        }
        self.mcp.call_tool("t3_thread_organize", params)?;
        self.thread(thread_id, 0)
    }

    /// Adds `message` to the run the caller showed the person; the agent reads
    /// it between tool calls. Stops if that run is no longer the active one.
    /// T3 has no expected-run check on a steer, so a run ending in the
    /// moment between this check and the send turns the steer into a queued
    /// turn; [`SteerOutcome::delivery`] says which.
    pub fn steer(&mut self, thread_id: &ThreadId, expected_run: &RunId, message: &str) -> Result<SteerOutcome> {
        let message = valid::text("message", message, valid::MESSAGE_MAX)?;
        let thread = self.thread(thread_id, 0)?;
        same_run(&thread, expected_run)?;
        let out = self.mcp.call_tool(
            "t3_thread_send",
            json!({
                "threadId": thread_id.as_str(),
                "message": message,
                "mode": "steer",
                "clientRequestId": valid::uuid()?,
            }),
        )?;
        Ok(SteerOutcome {
            delivery: str_of(&out, "delivery"),
            run_id: str_of(&out, "runId"),
            status: str_of(&out, "status"),
        })
    }

    /// Interrupts exactly `expected_run` (T3 takes the run id, so a newer run
    /// is never hit). Work the run already did stays.
    pub fn interrupt(
        &mut self,
        thread_id: &ThreadId,
        expected_run: &RunId,
        reason: Option<&str>,
    ) -> Result<InterruptOutcome> {
        let thread = self.thread(thread_id, 0)?;
        same_run(&thread, expected_run)?;
        let mut params = json!({
            "threadId": thread_id.as_str(),
            "runId": expected_run.as_str(),
            "clientRequestId": valid::uuid()?,
        });
        if let Some(reason) = reason {
            params["reason"] = json!(valid::line("reason", reason, valid::REASON_MAX)?);
        }
        let out = self.mcp.call_tool("t3_thread_interrupt", params)?;
        Ok(InterruptOutcome { status: str_of(&out, "status"), run_id: opt_str(&out, "runId") })
    }
}

fn same_run(thread: &ThreadDetail, expected: &RunId) -> Result<()> {
    match &thread.active_run_id {
        Some(active) if active == expected => Ok(()),
        Some(active) => {
            Err(T3Error::Changed(format!("Thread \"{}\" is now on run {active}, not {expected}.", thread.title)))
        }
        None => Err(T3Error::Changed(format!(
            "Run {expected} of thread \"{}\" has ended; the thread is {}.",
            thread.title, thread.status
        ))),
    }
}

fn describe_group(group: &Option<Group>) -> String {
    match group {
        Some(g) => format!("in group \"{}\" ({})", g.name, g.id),
        None => "in no group".into(),
    }
}

fn summary(t: &Value) -> Option<ThreadSummary> {
    Some(ThreadSummary {
        thread_id: ThreadId::parse(t["threadId"].as_str()?).ok()?,
        project_id: str_of(t, "projectId"),
        title: str_of(t, "title"),
        status: str_of(t, "status"),
        waiting_for_input: t["waitingForInput"] == true,
        provider: str_of(t, "providerInstanceId"),
        model: str_of(t, "model"),
        latest_run_id: opt_str(t, "latestRunId"),
        pinned: t["pinned"] == true,
        settled: t["settled"] == true,
        snoozed: t["snoozed"] == true,
        group: Group::from_json(&t["group"]),
        subagent: t["relationshipToParent"] == "subagent",
        updated_at: str_of(t, "updatedAt"),
        link: opt_str(t, "link"),
    })
}

fn array<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn str_of(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").to_string()
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    v[key].as_str().map(str::to_string)
}
