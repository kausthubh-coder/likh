#!/usr/bin/python3 -I
"""A synthetic `codex app-server` peer for the disposable T3 server.

No network, no account: frames are shaped after T3's recorded replay
fixtures (orchestration-v2/testkit/fixtures/{message_steering,turn_interrupt,
queued_turn}/codex_transcript.ndjson). A turn whose text contains "HOLD"
stays in progress until T3 sends turn/interrupt or turn/steer with "FINISH";
any other turn answers "echo: <text>" and completes. Every request is logged
to $FAKE_CODEX_LOG so the test can assert what T3 actually sent.
"""
import json, os, sys, threading, time, uuid

if len(sys.argv) > 1 and sys.argv[1] in ("--version", "-V"):
    print("codex-cli 0.156.1")
    sys.exit(0)

# iso-server.sh copies this file to <run>/.iso/bin/codex; T3 strips extra env vars.
LOG = os.environ.get("FAKE_CODEX_LOG") or os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "codex-peer.ndjson")
lock = threading.RLock()
log_env = True
turns = {}  # turn id -> {"thread": id, "text": str, "done": bool}


def log(entry):
    try:
        with lock, open(LOG, "a") as f:
            f.write(json.dumps(entry) + "\n")
    except OSError:
        pass


def write(msg):
    with lock:
        sys.stdout.write(json.dumps(msg) + "\n")
        sys.stdout.flush()


def now():
    return int(time.time())


def thread_obj(tid, cwd):
    return {
        "id": tid, "environments": [{"environmentId": "local", "cwd": cwd, "runtimeWorkspaceRoots": [cwd]}],
        "extra": None, "sessionId": tid, "forkedFromId": None, "parentThreadId": None, "preview": "",
        "ephemeral": False, "section": None, "sectionEnteredAt": None, "projectId": None,
        "historyMode": "paginated", "modelProvider": "openai", "model": "gpt-6-luna", "reasoningEffort": None,
        "createdAt": now(), "updatedAt": now(), "recencyAt": now(), "status": {"type": "idle"},
        "path": None, "cwd": cwd, "cliVersion": "0.156.1", "originator": "t3code_desktop", "source": "vscode",
        "canAcceptDirectInput": True, "threadSource": None, "agentNickname": None, "agentRole": None,
        "gitInfo": None, "name": None, "daybreakEnabled": None, "turns": [],
    }


def turn_obj(tid, status, items=None, started=None):
    return {"id": tid, "items": items or [], "itemsView": "summary" if items else "notLoaded", "status": status,
            "error": None, "startedAt": started, "completedAt": now() if status != "inProgress" else None,
            "durationMs": 1 if status != "inProgress" else None}


def user_item(thread, turn, text):
    item = {"type": "userMessage", "id": str(uuid.uuid4()), "clientId": None,
            "content": [{"type": "text", "text": text, "text_elements": []}]}
    write({"method": "item/started", "params": {"item": item, "threadId": thread, "turnId": turn}})
    write({"method": "item/completed", "params": {"item": item, "threadId": thread, "turnId": turn}})


def answer(thread, turn, text):
    item = {"type": "agentMessage", "id": "msg_" + uuid.uuid4().hex, "text": text, "phase": "final_answer",
            "memoryCitation": None, "delivery": None, "questions": None}
    write({"method": "item/started", "params": {"item": dict(item, text=""), "threadId": thread, "turnId": turn}})
    write({"method": "item/agentMessage/delta", "params": {"threadId": thread, "turnId": turn, "itemId": item["id"], "delta": text}})
    write({"method": "item/completed", "params": {"item": item, "threadId": thread, "turnId": turn}})
    return item


def finish(turn, status, text=None):
    t = turns[turn]
    if t["done"]:
        return
    t["done"] = True
    items = [answer(t["thread"], turn, text)] if text else []
    write({"method": "thread/status/changed", "params": {"threadId": t["thread"], "status": {"type": "idle"}}})
    write({"method": "turn/completed", "params": {"threadId": t["thread"], "turn": turn_obj(turn, status, items, t["started"])}})
    log({"event": "turn/completed", "turnId": turn, "status": status, "text": text})


def text_of(params):
    return " ".join(i.get("text", "") for i in params.get("input", []) if isinstance(i, dict))


def handle(msg):
    method, mid, params = msg.get("method"), msg.get("id"), msg.get("params") or {}
    if method is None:
        return  # responses to our (none) server requests
    log({"method": method, "params": params if method in ("turn/start", "turn/steer", "turn/interrupt") else None})
    global log_env
    if log_env:
        log_env = False
        log({"argv": sys.argv[1:], "env": sorted(k for k in os.environ), "CODEX_HOME": os.environ.get("CODEX_HOME"), "cwd": os.getcwd()})
    if mid is None:
        return  # notifications such as "initialized"
    if method == "initialize":
        write({"id": mid, "result": {"userAgent": "t3code_desktop/0.156.1 (synthetic) fake", "codexHome": os.environ.get("CODEX_HOME", "/nonexistent"),
                                     "platformFamily": "unix", "platformOs": "macos"}})
    elif method == "account/read":
        write({"id": mid, "result": {"account": {"type": "apiKey"}, "requiresOpenaiAuth": False}})
    elif method in ("skills/list", "model/list"):
        write({"id": mid, "result": {"data": []}})
    elif method == "thread/start":
        tid = str(uuid.uuid4())
        cwd = params.get("cwd") or os.getcwd()
        write({"id": mid, "result": {"thread": thread_obj(tid, cwd), "model": "gpt-6-luna", "modelProvider": "openai", "serviceTier": None,
                                     "disabledPluginIds": [], "cwd": cwd, "runtimeWorkspaceRoots": [cwd], "instructionSources": [],
                                     "approvalPolicy": "never", "approvalsReviewer": "user", "sandbox": {"type": "dangerFullAccess"},
                                     "activePermissionProfile": None, "reasoningEffort": None, "multiAgentMode": "explicitRequestOnly"}})
    elif method == "turn/start":
        thread, text, turn = params.get("threadId"), text_of(params), str(uuid.uuid4())
        turns[turn] = {"thread": thread, "text": text, "done": False, "started": now()}
        write({"id": mid, "result": {"turn": turn_obj(turn, "inProgress")}})
        write({"method": "thread/status/changed", "params": {"threadId": thread, "status": {"type": "active", "activeFlags": []}}})
        write({"method": "turn/started", "params": {"threadId": thread, "turn": turn_obj(turn, "inProgress", started=now())}})
        user_item(thread, turn, text)
        if "HOLD" not in text:
            threading.Timer(0.3, finish, (turn, "completed", "echo: " + text)).start()
    elif method == "turn/steer":
        turn = params.get("expectedTurnId")
        t = turns.get(turn)
        if not t or t["done"]:
            write({"id": mid, "error": {"code": -32000, "message": "no active turn to steer"}})
            return
        text = text_of(params)
        write({"id": mid, "result": {"turnId": turn}})
        user_item(t["thread"], turn, text)
        if "FINISH" in text:
            threading.Timer(0.3, finish, (turn, "completed", "steered: " + text)).start()
    elif method == "turn/interrupt":
        write({"id": mid, "result": {}})
        turn = params.get("turnId")
        if turn in turns:
            threading.Timer(0.1, finish, (turn, "interrupted")).start()
    else:
        write({"id": mid, "result": {}})


for line in sys.stdin:
    line = line.strip()
    if line:
        try:
            handle(json.loads(line))
        except Exception as e:  # keep the peer alive; T3 will time out the request
            log({"error": repr(e), "line": line[:400]})
