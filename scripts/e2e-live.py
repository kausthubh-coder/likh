"""Exercise the tray binary with an offline WebRTC peer. Never use real input or accounts."""
import argparse
import ctypes as c
import json
import math
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import time
import wave

ROOT = Path(__file__).resolve().parents[1]
QA = ROOT / ".agents" / "qa"
WIN = sys.platform == "win32"
FLAGS = subprocess.CREATE_NO_WINDOW if WIN else 0


def run(args, **options):
    return subprocess.run(args, capture_output=True, creationflags=FLAGS, timeout=10, **options)


def generate_tone(path):
    with wave.open(str(path), "wb") as wav:
        wav.setparams((1, 2, 16000, 0, "NONE", ""))
        for frequency in [500, 330, 450, 330]:
            wav.writeframes(b"".join(struct.pack("<h", int(6100*math.sin(2*math.pi*frequency*i/16000)))
                                      for i in range(8000)))


def win_surfaces(pid):
    """Read the test process's own HWND geometry, never desktop pixels or other window titles."""
    from ctypes import wintypes as w
    user = c.WinDLL("user32", use_last_error=True)
    visible = []
    callback = c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)

    @callback
    def check(hwnd, unused):
        h = w.HWND(hwnd)
        owner = w.DWORD()
        user.GetWindowThreadProcessId(h, c.byref(owner))
        if owner.value == pid and user.IsWindowVisible(h):
            name = c.create_unicode_buffer(64)
            user.GetClassNameW(h, name, len(name))
            if name.value == "likh-live":
                r = w.RECT()
                user.GetWindowRect(h, c.byref(r))
                flags = user.GetWindowLongW(h, -20)
                visible.append((r.left, r.top, r.right-r.left, r.bottom-r.top, flags, hwnd))
        return True

    assert user.EnumWindows(check, 0)
    return visible


def tap_wave(pid):
    from ctypes import wintypes as w
    user = c.WinDLL("user32", use_last_error=True)
    # The pill and the card come up over a few frames after the status says
    # "showing": wait for the whole set rather than judging the first frame.
    deadline = time.monotonic() + 3
    while True:
        controls = win_surfaces(pid)
        pictures = [v for v in controls if v[4] & 0x20]
        pill = min(pictures, key=lambda v: v[3]) if pictures else (0, 0, 0, 0, 0, 0)
        inside = sorted(v for v in controls if not v[4] & 0x20 and pill[0] <= v[0] < pill[0]+pill[2]
                        and pill[1] <= v[1] < pill[1]+pill[3])
        if len(pictures) >= 2 and len(inside) == 3 or time.monotonic() > deadline:
            break
        time.sleep(0.05)
    assert all((v[4] & 0x8080000) == 0x8080000 for v in controls), controls
    assert len(pictures) >= 2 and len(inside) == 3, (len(inside), len(pictures), controls)
    h = w.HWND(inside[0][-1])
    owner = w.DWORD()
    user.GetWindowThreadProcessId(h, c.byref(owner))
    assert owner.value == pid
    assert user.SendMessageW(h, 0x84, 0, 0) == 1
    assert user.SendMessageW(h, 0x21, 0, 0) == 3
    before = user.GetForegroundWindow()
    user.SendMessageW(h, 0x201, 1, 0x000a000a)
    user.SendMessageW(h, 0x202, 0, 0x000a000a)
    assert before == user.GetForegroundWindow()
    print("Windows verified non-activating controls and click-through art")


def smoke(binary, peer, folder):
    wav, paste = folder / "tone.wav", folder / "paste.jsonl"
    generate_tone(wav)
    expected = "Meet me by the library."
    fake = run(["bun", "scripts/fake-codex-home.mjs", "connected"], cwd=ROOT, check=True)
    codex = Path(fake.stdout.decode().strip().splitlines()[-1]).resolve()
    assert codex == (QA / "codex-connected").resolve()
    (folder / "mode").write_text("likh-app")
    (folder / "settings.json").write_text(json.dumps({
        "auto_update": False, "pause_media": False, "sounds": False,
        "live_desktop": False, "live_sessions": False, "live_visuals": True,
        "shortcut": "Ctrl+Alt+Shift+F10", "action_key": "Ctrl+Alt+Shift+F11",
        "paste_last": None, "history": False, "commands": False, "start_with_windows": False,
    }))
    env = dict(os.environ, LIKH_HOME=str(folder), LIKH_CODEX=str(peer), CODEX_HOME=str(codex),
               LIKH_VOICE_FAKE_DIR=str(folder), LIKH_AUDIO=str(wav), LIKH_LIVE_AUDIO=str(wav),
               LIKH_TRANSCRIBER="echo:"+expected, LIKH_PASTE=str(paste))
    log = (folder / "run.log").open("wb")
    proc = subprocess.Popen([binary, "run", "--skip-onboarding"], env=env, stdin=subprocess.DEVNULL,
                            stdout=log, stderr=log, creationflags=FLAGS)
    start = time.monotonic()

    def ctl(cmd, wait=False):
        answer = run([binary, "ctl", cmd], env=env)
        if answer.returncode != 0 and wait:
            return {}
        assert answer.returncode == 0, (cmd, answer.returncode)
        return json.loads(answer.stdout)

    def until(test, limit=14):
        finish = time.monotonic()+limit
        status = {}
        while time.monotonic() < finish:
            assert proc.poll() is None, ("early exit", proc.returncode)
            status = ctl("status", True)
            if "live" in status and test(status["live"]):
                return status["live"]
            time.sleep(0.1)
        raise AssertionError(("timeout", status.get("live"), sorted(p.name for p in folder.iterdir())))

    try:
        until(lambda l: l["phase"] == "idle")
        print("Tray ready in", round(1000*(time.monotonic()-start)), "ms", flush=True)
        ctl("live")
        live = until(lambda l: l["showing"] and l["tools_completed"] >= 1 and (folder / "tool_answer").is_file() and (folder / "tool_answer").stat().st_size > 0)
        assert not live["tools_failed"] and (folder / "heard").exists()
        assert json.loads((folder / "tool_answer").read_text(encoding="utf-8"))["result"]["success"]
        print("WebRTC peer heard audio and received the 3D model result", flush=True)
        if WIN:
            tap_wave(proc.pid)
        else:
            ctl("live-mute")
        until(lambda l: l["muted"])
        ctl("live-mute")
        until(lambda l: l["phase"] == "listening" and not l["muted"])
        ctl("start")
        until(lambda l: l["phase"] == "idle" and not l["showing"])
        assert (folder / "stopped").read_text() == "realtime/stop"
        time.sleep(2.1)
        if WIN:
            assert not win_surfaces(proc.pid)
        ctl("stop")
        until(lambda l: paste.exists() and paste.stat().st_size)
        assert json.loads(paste.read_text(encoding="utf-8").splitlines()[0])["paste"] == expected
        print("Switching to Dictation closed Live and pasted once into a private log", flush=True)
        (folder / "stopped").unlink()
        ctl("live")
        until(lambda l: l["showing"])
        ctl("cancel")
        until(lambda l: l["phase"] == "idle")
        assert (folder / "stopped").exists()
        assert len(paste.read_text(encoding="utf-8").splitlines()) == 1
        print("Fresh call closed on cancel, without pasting", flush=True)
        ctl("quit")
        assert proc.wait(timeout=6) == 0
    finally:
        if proc.poll() is None:
            try:
                ctl("quit", True)
                proc.wait(timeout=5)
            except Exception:
                proc.terminate()
                proc.wait(timeout=4)
        log.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("peer", type=Path, help="the session-* executable from cargo test -p likh-voice --test session --no-run")
    args = parser.parse_args()
    a, b = [p.resolve(strict=True) for p in (args.binary, args.peer)]
    assert b.name.startswith(("session-", "peer")) and b.is_relative_to(ROOT)
    QA.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=QA, prefix="live-") as tmp:
        smoke(a, b, Path(tmp))
    print("PASS")
