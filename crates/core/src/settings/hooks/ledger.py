#!/usr/bin/env python3
"""SubagentStop hook: append each agent's short result to record/LEDGER.md (no model tokens).
Records the model the agent actually ran on (read from its transcript), flagged when it differs
from the model its name says. Gives continuity across auto-compaction and new sessions without /clear."""
import contextlib, glob, json, os, re, sys, time
for _s in (sys.stdin, sys.stdout, sys.stderr):
    try:
        _reconf = getattr(_s, "reconfigure", None)
        if _reconf:
            _reconf(encoding="utf-8")
    except Exception:
        pass


WRITING_AGENTS = ("haiku-coder", "haiku-batch-worker", "haiku-drafter", "haiku-runner", "coder")  # "coder" = resident coder


def agent_transcript(data):
    p = data.get("agent_transcript_path") or ""
    if p and os.path.exists(p):
        return p
    aid = data.get("agent_id")
    base = os.path.dirname(data.get("transcript_path") or "")
    hits = glob.glob(os.path.join(base, "**", f"agent-{aid}.jsonl"), recursive=True) if aid and base else []
    return hits[0] if hits else ""


def model_of(path):
    """Short name of the model in the agent's newest assistant entry, e.g. 'haiku 5.5'."""
    try:
        with open(path, "rb") as f:
            f.seek(0, 2)
            f.seek(max(0, f.tell() - 200_000))
            lines = f.read().decode("utf-8", "ignore").splitlines()
    except OSError:
        return ""
    for line in reversed(lines):
        try:
            e = json.loads(line)
        except Exception:
            continue
        m = (e.get("message") or {}).get("model") if e.get("type") == "assistant" else None
        if m and not m.startswith("<"):
            r = re.search(r"(opus|sonnet|haiku|fable)-(\d{1,2})(?:-(\d{1,2}))?(?!\d)", m)
            return f"{r.group(1)} {r.group(2)}" + (f".{r.group(3)}" if r.group(3) else "") if r else m
    return ""


def agent_label(aid):
    """Stable number the harness gave this agent (coder-01), from ~/.chaude/agents.json by agent_id; "" if unknown."""
    if not aid:
        return ""
    try:
        home = os.environ["HOME"] if os.name == "nt" and os.environ.get("HOME") else os.path.expanduser("~")  # Windows: expanduser ignores HOME
        with open(os.path.join(home, ".chaude", "agents.json"), encoding="utf-8") as f:
            recs = json.load(f)
    except (OSError, ValueError):
        return ""
    for r in recs if isinstance(recs, list) else []:
        if isinstance(r, dict) and r.get("agent_id") == aid:
            return r.get("label") or ""
    return ""


def first_input(path):
    """Text of the first user message (the request the run started from); "" if unreadable."""
    try:
        with open(path, encoding="utf-8", errors="ignore") as f:
            for line in f:
                try:
                    e = json.loads(line)
                except Exception:
                    continue
                if e.get("type") != "user":
                    continue
                c = (e.get("message") or {}).get("content")
                if isinstance(c, list):
                    c = " ".join(x.get("text", "") for x in c if isinstance(x, dict) and x.get("type") == "text")
                return " ".join(str(c or "").split())
    except OSError:
        pass
    return ""                         # unknown: caller falls back to the agent's own message


try:
    from _lean import hook_log
except Exception:  # logging is optional: a missing or broken _lean must not break the hook
    def hook_log(*_a, **_k):
        pass
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))  # also when run with python -I
from _lean import is_chaude
if not is_chaude():
    sys.exit(0)  # plain claude (no CHAUDE=1 from proc.rs): stock behavior, no output
hook_log("ledger")
data = json.load(sys.stdin)
hook_log(data=data)
msg = (data.get("last_assistant_message") or "").strip()
if not msg:
    sys.exit(0)
kind = data.get("agent_type") or "agent"
sys.dont_write_bytecode = True
from _lean import is_ping
_inp = model = _lab = ""
for _ in range(4):                    # one retry loop (worst case ~1.6s < hook timeout 5s): SubagentStop can fire before the agent transcript is fully on disk
    _tp = agent_transcript(data)
    _inp = _inp or first_input(_tp)
    model = model or model_of(_tp)
    _lab = _lab or agent_label(data.get("agent_id"))   # the store row is written when the agentId is known: retry covers that too
    if _inp and model and _lab:
        break
    time.sleep(0.4)
if is_ping(_inp or msg):
    sys.exit(0)                       # the input that started this run was a status ping ("진행상황", "ㅇㅇ"): skip
if not model:                         # fall back to the configured model in the agent file
    try:
        cfg = open(os.path.join(os.environ.get("CLAUDE_PROJECT_DIR", "."), ".claude", "agents", kind + ".md"), encoding="utf-8").read()
        m = re.search(r"^model:\s*(\w+)", cfg, re.M)
        model = m.group(1) + "(config)" if m else ""  # "(config)": from the agent file, not observed in the transcript
    except OSError:
        pass
tag = f"{_lab} · {kind}" if _lab else kind
if model:
    tag += " · " + model
    want = kind.split("-", 1)[0]
    if want in ("haiku", "sonnet", "opus") and want not in model:
        tag += " ⚠ name mismatch"
root = os.environ.get("CLAUDE_PROJECT_DIR", ".")
rec = os.environ.get("HARNESS_RECORD_DIR") or os.path.join(root, "record")
path = os.path.join(rec, "LEDGER.md")
all_lines = [l.strip() for l in msg.splitlines() if l.strip()]
lines = all_lines[:3]
# R-write evidence lines (check ->, reuse ->) survive the 3-line head; writing agents without a check line get NOT REPORTED.
evid = [l for l in all_lines if l.lstrip("-* ").startswith(("check ->", "reuse ->")) and l not in lines]
if kind in WRITING_AGENTS and not any(l.lstrip("-* ").startswith("check ->") for l in all_lines):
    evid.append("check -> NOT REPORTED")
entry = f"- {time.strftime('%m-%d %H:%M')} [{tag}] " + " / ".join(lines)[:300] + "".join(" / " + l[:200] for l in evid) + "\n"
os.makedirs(os.path.dirname(path), exist_ok=True)


@contextlib.contextmanager
def locked(lock_path):
    """Exclusive lock on lock_path for the read-modify-write; several SubagentStop hooks can run at once."""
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


try:
    with locked(os.path.join(rec, ".ledger.lock")):
        try:
            old = open(path, encoding="utf-8").readlines()
        except OSError:
            old = []
        tmp = f"{path}.{os.getpid()}.tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            f.writelines((old + [entry])[-300:])
        os.replace(tmp, path)                                    # atomic: readers never see a half-written ledger
except OSError:
    pass                                                         # lock or write failed: skip this entry, never block
sys.exit(0)
