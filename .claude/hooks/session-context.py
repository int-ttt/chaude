#!/usr/bin/env python3
"""SessionStart hook (startup / resume / compact / clear): inject a small snapshot of notes/ so work
continues after auto-compaction or in a new session, without /clear or re-reading files."""
import json, os, sys
for _s in (sys.stdin, sys.stdout, sys.stderr):
    try:
        _reconf = getattr(_s, "reconfigure", None)
        if _reconf:
            _reconf(encoding="utf-8")
    except Exception:
        pass
sys.dont_write_bytecode = True  # keep .claude/hooks free of __pycache__
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))  # also when run with python -I
try:
    from _lean import hook_log
except Exception:  # logging is optional: a missing or broken _lean must not break the hook
    def hook_log(*_a, **_k):
        pass
from _lean import lean_off
from _lean import is_chaude
if not is_chaude():
    sys.exit(0)  # plain claude (no CHAUDE=1 from proc.rs): stock behavior, no output
hook_log("session-context")
if os.environ.get("CHAUDE_RESIDENT"):
    sys.exit(0)  # resident child (coder, prompter, tui): the main operating index is not for it

data = json.load(sys.stdin) if not sys.stdin.isatty() else {}
hook_log(data=data)
root = os.environ.get("CLAUDE_PROJECT_DIR", ".")
upd = ""
_NOTE = ("CLAUDE.md and agents apply only when Claude Code starts. If this session was reached via /resume, "
         "/exit, then claude -c to restart.")
# Static operating index (lean on only): first in the context, outside the 3000-char cap, byte-identical every
# session so the prompt cache holds. Lists only agents defined in project.rs AGENTS.
INDEX = "\n".join([
    "[chaude operating index - read before any tool]",
    "- You are main: Read/Write/Edit/Bash/Grep/Glob/Web* are hook-blocked, all of them, including Write for docs. Don't try them; use only the Agent tool.",
    "- Route: lookup->haiku-scout, web->haiku-researcher, code edits->haiku-coder (same workstream: SendMessage its agentId, chaude shows coder-NN; parallel independent workstream: separate instance; mcp__chaude__resident_coder deprecated, not routed), bulk files/notes->haiku-batch-worker, browser/Chrome/MCP tools->haiku-browser (main never calls mcp__*), prose->haiku-drafter, builds/long jobs->haiku-runner, tests->haiku-test-lead, verify->haiku-checker.",
    "- Haiku main (--model haiku): forward the user prompt verbatim to opus-architect.",
    "- One round: all independent Agent calls in one message. Brief <=5 lines (goal, paths, constraints, acceptance, 'return <=5 lines'); give paths, never pasted content.",
    "- No file/web work needed: answer yourself, no agents.",
    "- State lives in notes/FACTS.md, notes/DECISIONS.md, notes/OPEN.md; agents read them.",
    "- User wants direct tool use: tell them to type 일반모드.",
])


# Builtin agent files (same names as project.rs AGENTS; a test keeps them equal). Any other .md in .claude/agents is custom.
SHIPPED_AGENTS = (
    "haiku-batch-worker.md", "haiku-browser.md", "haiku-checker.md", "haiku-coder.md", "haiku-drafter.md",
    "haiku-extractor.md", "haiku-prompter.md", "haiku-researcher.md", "haiku-runner.md", "haiku-scout.md",
    "haiku-test-lead.md", "haiku-output.md", "opus-architect.md", "sonnet-writer.md",
)


def _custom_agent_lines():
    """One '- name: description' line per custom agent in this project's .claude/agents (sorted by file name)."""
    d = os.path.join(root, ".claude", "agents")
    try:
        files = sorted(os.listdir(d))
    except OSError:
        return []
    out = []
    for f in files:
        if not f.endswith(".md") or f in SHIPPED_AGENTS:
            continue
        try:
            lines = open(os.path.join(d, f), encoding="utf-8").read().splitlines()
        except (OSError, UnicodeDecodeError):
            continue
        name, desc = f[:-3], ""
        if lines[:1] == ["---"]:
            for l in lines[1:]:
                if l.strip() == "---":
                    break
                k, _, v = l.partition(":")
                if k.strip() == "name" and v.strip():
                    name = v.strip().strip("\"'")
                elif k.strip() == "description":
                    desc = v.strip().strip("\"'")
        out.append(f"- {name}: {desc[:200]}")
    return out


_CUSTOM = _custom_agent_lines()
if _CUSTOM:  # appended after the builtin route list; stable per project, so the prompt cache still holds
    INDEX = "\n".join([INDEX, "- Custom agents (project .claude/agents, route like the builtins above):"] + _CUSTOM)


def _session_start_ts(path):
    """Epoch seconds of the first record in the session transcript (None if unknown)."""
    import datetime
    try:
        with open(path, encoding="utf-8") as f:
            for line in f:
                ts = json.loads(line).get("timestamp")
                if ts:
                    return datetime.datetime.fromisoformat(str(ts).replace("Z", "+00:00")).timestamp()
    except Exception:
        pass
    return None


def emit(text):
    """Context for the model + systemMessage (shown to the user; plain stdout is not)."""
    msg: dict[str, object] = {"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": text}}
    if upd:
        msg["systemMessage"] = upd
    hook_log(decision="inject")
    print(json.dumps(msg, ensure_ascii=False))


def _vt(v):                                          # "0.5.1" -> (0, 5, 1); unparseable -> ()
    try:
        return tuple(int(x) for x in v.split("."))
    except ValueError:
        return ()


if data.get("source", "startup") in ("startup", "resume"):   # compaction keeps the loaded CLAUDE.md: don't touch the record
    try:                                             # the version this session's CLAUDE.md/agents came from
        _vf = os.path.join(root, ".claude", "claude-lean.version")
        if not os.path.exists(_vf):                  # dev repo: no installed marker, use the root VERSION
            _vf = os.path.join(root, "VERSION")
        _v = open(_vf, encoding="utf-8").read().strip()
        _sid = "".join(ch for ch in str(data.get("session_id") or "x") if ch.isalnum() or ch in "-_")
        _f = os.path.join(root, "logs", f".lean-ver-{_sid}")
        try:
            _old = open(_f).read().strip()
        except OSError:
            _old = ""
        _lf = os.path.join(root, "logs", ".lean_ver_last")      # newest version any session here started with
        try:
            _last = open(_lf).read().strip()
        except OSError:
            _last = ""
        if data.get("source") == "resume":
            if not _old and _vt(_last) and _vt(_last) < _vt(_v):   # only a real upgrade, not a downgrade/other-session newer version; resumed under a new session id: no per-session record, use the project's last
                upd = f"claude-lean {_v} updated (was {_last}). {_NOTE}"
            elif _vt(_old) and _vt(_old) < _vt(_v):
                upd = f"claude-lean {_v} updated (was {_old}). {_NOTE}"
            elif not _old:                           # session predates the version record (0.4.11 and older)
                _t0 = _session_start_ts(data.get("transcript_path") or "")
                if _t0 is not None and os.path.getmtime(_vf) > _t0:
                    upd = f"claude-lean {_v} updated (this conversation started on an older version). {_NOTE}"
        os.makedirs(os.path.join(root, "logs"), exist_ok=True)
        open(_f, "w").write(_v)
        open(_lf, "w").write(_v)
    except OSError:
        pass
if lean_off(data.get("session_id")):
    emit("[normal mode] The claude-lean policy in .claude/chaude/policy.md is OFF: work directly with tools, normal-length replies. "
          "(The user types 절약모드 or \"lean mode\" to turn it back on.)" + (f"\n[update] {upd}" if upd else ""))
    sys.exit(0)


def head(rel, n, skip_comments=True):
    try:
        with open(os.path.join(root, rel), encoding="utf-8") as f:
            ls = [l.rstrip() for l in f if l.strip() and not (skip_comments and l.lstrip().startswith("<!--"))]
    except OSError:
        return []
    return ls[:n]


def own_predecessor(sid):
    """Transcript of the session that ran before `sid` in this cwd, read from the sid chain in
    notes/tmp/long/.sessions.jsonl. "" when unsure: sid not in the chain, no predecessor, no transcript,
    or the candidate is live (transcript modified within 15 min: another instance may still be running it)."""
    import time
    from _lean import history_dir
    hdir = history_dir(root)
    if not hdir or not sid:
        return ""
    chain = []
    try:
        with open(os.path.join(root, "notes", "tmp", "long", ".sessions.jsonl"), encoding="utf-8") as f:
            for line in f:
                try:
                    e = json.loads(line)
                except Exception:
                    continue
                if e.get("role") == "main" and e.get("session_id"):
                    chain.append(e["session_id"])
    except OSError:
        return ""
    if sid not in chain:
        return ""
    before = chain[:len(chain) - 1 - chain[::-1].index(sid)]        # entries before this session's last record
    prev = next((s for s in reversed(before) if s != sid), "")
    path = os.path.join(hdir, prev + ".jsonl") if prev else ""
    if not path or not os.path.isfile(path) or time.time() - os.path.getmtime(path) < 15 * 60:
        return ""
    return path


if data.get("source", "startup") == "startup":       # storage: per-agent/session hook state older than 3 days
    import glob as _g0, time as _t0
    for _p in _g0.glob(os.path.join(root, "logs", ".*-*")):
        try:
            if _t0.time() - os.path.getmtime(_p) > 3 * 86400:
                os.remove(_p)
        except OSError:
            pass

out = [f"[session:{data.get('source', 'start')}] snapshot of notes/OPEN.md (state lives in files; don't re-read them unless needed):"]
open_items = head("notes/OPEN.md", 20)
if open_items:
    out += ["OPEN:"] + open_items
if data.get("source", "startup") in ("startup", "clear"):
    # Carry over the tail of the previous session (plain text, no model): only this instance's own predecessor
    # (sid chain), never a live transcript. Unsure -> nothing.
    try:
        from _lean import is_ping
        prev = [p for p in [own_predecessor(data.get("session_id") or "")] if p]
        msgs = []
        for p in prev:
            with open(p, encoding="utf-8", errors="ignore") as fh:
                for line in fh:
                    try:
                        e = json.loads(line)
                    except Exception:
                        continue
                    if e.get("type") not in ("user", "assistant") or e.get("isMeta"):
                        continue
                    c = (e.get("message") or {}).get("content")
                    if isinstance(c, list):
                        if any(isinstance(x, dict) and x.get("type") == "tool_result" for x in c):
                            continue
                        c = "\n".join(x.get("text", "") for x in c if isinstance(x, dict) and x.get("type") == "text")
                    c = " ".join(str(c or "").split())
                    if c and not c.startswith("<") and not (e.get("type") == "user" and is_ping(c)):
                        who = "user" if e.get("type") == "user" else "claude"
                        msgs.append(f"{who}: {c[:200]}")
        if msgs:
            out += ["Previous session, last messages:"] + msgs[-6:]
    except Exception:
        pass
if upd:
    out.append(f"[update] {upd} Mention nothing; the user was already told.")
rest = "\n".join(out)[:3000] if len(out) > 1 or upd else ""
# claude-lean policy body (static file, not in CLAUDE.md): injected under chaude only, lean on only.
try:
    with open(os.path.join(root, ".claude", "chaude", "policy.md"), encoding="utf-8") as _pf:
        POLICY = _pf.read().strip()
except OSError:
    POLICY = ""
head_ctx = "\n".join(x for x in (INDEX, POLICY) if x)
emit(head_ctx + "\n" + rest if rest else head_ctx)     # lean is on here (lean off exited above)
sys.exit(0)
