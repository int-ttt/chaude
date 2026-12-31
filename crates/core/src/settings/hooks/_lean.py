"""Shared by the hooks: is claude-lean switched off (normal mode) for this project/session?

Off when the session was started with CLAUDE_LEAN=0, or when this session's switch says off.
The switch is per session: logs/.lean-off-<sid> holds "off" or "on" (typed 일반모드 / "normal mode" and
절약모드 / "lean mode" — see style-adapter.py). Without it, the project default applies:
<ROOT>/.chaude/settings.json "lean" (on|off); legacy .claude/lean-off still means off (read only, never written)."""
import os

ROOT = os.environ.get("CLAUDE_PROJECT_DIR", ".")
OFF_FLAG = os.path.join(ROOT, ".claude", "lean-off")  # legacy project flag: read only


def is_chaude():
    """True when the hook runs under chaude. Two markers: CHAUDE=1 (proc.rs apply_env, every spawned claude) and
    CHAUDE_ORCH (main.rs apply_orch, exported on every chaude start before any spawn, default m0; the fallback for
    builds that predate apply_env's CHAUDE=1). Plain `claude` in the same project has neither, so the hooks exit
    silently there (stock Claude Code). CHAUDE_LANG is not a marker: a user may export it in the shell."""
    return os.environ.get("CHAUDE") == "1" or bool(os.environ.get("CHAUDE_ORCH"))


def clean_sid(sid):
    return "".join(c for c in (sid or "") if c.isalnum() or c in "_-")


def session_flag(sid):
    return os.path.join(ROOT, "logs", f".lean-off-{clean_sid(sid)}")


def lang():
    """User-facing output language, re-read on every call so /lang reaches a running session.
    Same order as i18n.rs resolve: <ROOT>/.chaude/settings.json "language" (ko|en, set by /lang) > env CHAUDE_LANG (ko|en)
    > OS locale (LC_ALL, LC_MESSAGES, LANG: first non-empty; "ko*" is ko, anything else en). Auto or unknown values are skipped."""
    try:
        import json
        with open(os.path.join(ROOT, ".chaude", "settings.json"), encoding="utf-8") as f:
            v = str(json.load(f).get("language", "")).strip().lower()
        if v in ("ko", "en"):
            return v
    except Exception:
        pass
    return spawn_lang()


def spawn_lang():
    """Language fixed at spawn: env CHAUDE_LANG (ko|en) > OS locale (same order as lang() after settings)."""
    env = os.environ.get("CHAUDE_LANG", "").strip().lower().split("-")[0].split("_")[0].split(".")[0]
    if env in ("ko", "en"):
        return env
    locale = next((os.environ[k] for k in ("LC_ALL", "LC_MESSAGES", "LANG") if os.environ.get(k, "").strip()), "")
    return "ko" if locale.strip().lower().startswith("ko") else "en"


def pick(ko, en):
    return en if lang() == "en" else ko


def trigger(keywords, name):
    """One regex alternation for trigger `name` across every language key of a hook's KEYWORDS dict
    ({"ko": {name: [fragments]}, "en": {...}}). All languages match, so a new language pack is one new key."""
    return "|".join(f"(?:{p})" for lang_kw in keywords.values() for p in lang_kw.get(name, []))


def project_lean():
    """Project default "on" or "off": .chaude/settings.json "lean" wins; else legacy .claude/lean-off means off; else on."""
    try:
        import json
        with open(os.path.join(ROOT, ".chaude", "settings.json"), encoding="utf-8") as f:
            v = str(json.load(f).get("lean", "")).strip().lower()
        if v in ("on", "off"):
            return v
    except Exception:
        pass
    return "off" if os.path.exists(OFF_FLAG) else "on"


def lean_off(sid=""):
    """sid = the hook input's session_id. Empty sid (no session context) uses the project default only."""
    if os.environ.get("CLAUDE_LEAN", "1") == "0":
        return True
    if clean_sid(sid):
        try:
            return open(session_flag(sid), encoding="utf-8").read().strip() == "off"
        except OSError:
            pass
    return project_lean() == "off"


import re
# Korean/English bare status pings (진행상황, 뭐해, 끝났어, ㅇㅇ, 응, progress, done yet?, ok ...): not worth recording.
_PING = re.compile(r"(진행\s*상황|상황|뭐\s*해\??|끝났어\??|다\s*됐어\??|ㅇㅇ|ㅇㅋ|네|응|ok|okay|yes|yep|yeah|sure|progress|status|done( yet)?\??|finished|what(?:'s| are) you doing\??)[\s?!.]*", re.I)


def is_ping(text):
    """User input too short or a bare status question ("ㅇㅇ", "진행상황"): not worth recording."""
    t = (text or "").strip()
    return len(t) < 5 or bool(_PING.fullmatch(t))


def history_dir(project):
    """This project's Claude Code transcript folder (~/.claude/projects/<encoded>), or "" if none.
    Same logic as `bin/chaude claude-history` (src/main/intt/internal/scripts/claude_history.go): encoded name first,
    then the folder whose transcripts record this project as `cwd`."""
    import glob, json
    proj = os.path.abspath(os.path.expanduser(project))
    root = os.path.join(os.path.expanduser("~"), ".claude", "projects")
    d = os.path.join(root, re.sub(r"[^A-Za-z0-9]", "-", proj))
    if os.path.isdir(d):
        return d
    want = os.path.normcase(os.path.normpath(proj))
    for cand in glob.glob(os.path.join(root, "*")):
        for f in glob.glob(os.path.join(cand, "*.jsonl"))[:3]:
            try:
                with open(f, encoding="utf-8", errors="ignore") as fh:
                    for _, line in zip(range(50), fh):
                        if '"cwd"' not in line:
                            continue
                        try:
                            cwd = json.loads(line).get("cwd")
                        except Exception:
                            continue
                        if cwd and os.path.normcase(os.path.normpath(cwd)) == want:
                            return cand
            except OSError:
                pass
    return ""


# --- exclusive file lock: INBOX appends/rewrites (style-adapter), hooks.jsonl appends, read-guard state ---
import contextlib as _contextlib


@_contextlib.contextmanager
def locked(lock_path):
    """Exclusive lock on lock_path for a read-modify-write or append; several sessions' hooks can run at once."""
    with open(lock_path, "a+") as lf:
        if os.name == "nt":
            import msvcrt
            lf.seek(0)
            msvcrt.locking(lf.fileno(), msvcrt.LK_LOCK, 1)      # retries about 10 s, then raises OSError
            try:
                yield
            finally:
                lf.seek(0)
                msvcrt.locking(lf.fileno(), msvcrt.LK_UNLCK, 1)
        else:
            import fcntl
            fcntl.flock(lf.fileno(), fcntl.LOCK_EX)
            try:
                yield
            finally:
                fcntl.flock(lf.fileno(), fcntl.LOCK_UN)


# --- hook log (D5): one JSON line per hook run in <ROOT>/logs/hooks.jsonl, appended at process exit ---
import atexit as _atexit
import time as _time
_HOOK = {"hook": "", "event": "", "decision": "pass", "on": False}


def hook_log(name=None, data=None, decision=None):
    """Hooks call hook_log("name") at the top, hook_log(data=data) once stdin is parsed (event = hook_event_name),
    and hook_log(decision=...) where they deny/block/inject/allow. The record {ts, hook, event, decision} is appended
    once at exit (atexit covers every sys.exit path). Default decision "pass". Logging never raises."""
    if name and not _HOOK["on"]:
        _HOOK.update(hook=name, on=True)
        _atexit.register(_hook_flush)
    if isinstance(data, dict):
        _HOOK["event"] = str(data.get("hook_event_name") or "")
    if decision:
        _HOOK["decision"] = decision


def _hook_flush():
    if not _HOOK["on"]:
        return
    try:
        import json
        os.makedirs(os.path.join(ROOT, "logs"), exist_ok=True)
        rec = {"ts": _time.strftime("%Y-%m-%dT%H:%M:%SZ", _time.gmtime()), "hook": _HOOK["hook"],
               "event": _HOOK["event"], "decision": _HOOK["decision"]}
        with locked(os.path.join(ROOT, "logs", ".hooks.lock")):
            with open(os.path.join(ROOT, "logs", "hooks.jsonl"), "a", encoding="utf-8") as f:
                f.write(json.dumps(rec) + "\n")
    except Exception:
        pass
