#!/usr/bin/env python3
"""UserPromptSubmit hook: detects correction/pushback prompts and injects a short type-specific reminder.
Also counts consecutive corrections per session; on the 2nd+ in a row, forces the checklist step."""
import json, os, re, sys
for _s in (sys.stdin, sys.stdout, sys.stderr):
    try:
        _reconf = getattr(_s, "reconfigure", None)
        if _reconf:
            _reconf(encoding="utf-8")
    except Exception:
        pass
sys.dont_write_bytecode = True  # keep .claude/hooks free of __pycache__
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))  # also when run with python -I
from _lean import is_chaude
if not is_chaude():
    sys.exit(0)  # plain claude (no CHAUDE=1 from proc.rs): stock behavior, no output
try:
    from _lean import hook_log
except Exception:  # logging is optional: a missing or broken _lean must not break the hook
    def hook_log(*_a, **_k):
        pass
from _lean import lean_off, pick, trigger
hook_log("correction-guard")

try:
    data = json.load(sys.stdin)
except Exception:
    sys.exit(0)
hook_log(data=data)
prompt = (data.get("prompt") or "").strip()
sid = re.sub(r"[^\w-]", "", data.get("session_id") or "default")
if lean_off(sid):
    sys.exit(0)
# Task notifications and wrapper text (<task-notification>, <system-reminder>, <command-name>, ...) are not user prompts:
# no hit, and the counter is left as it is.
if re.search(r"<(task-notification|system-reminder|command-[\w-]+|local-command-[\w-]+|pasted_content)[\s>]", prompt):
    sys.exit(0)
# Long messages and multi-line pastes (tool logs, quoted text) are not corrections: no hit, counter left as it is.
if len(prompt) > 300 or "\n" in prompt:
    sys.exit(0)

# Trigger keywords per language (one dict; every language key is matched). Classes: C fact, D missing change,
# F direction, A misread, E pushback, G preference/tone; "generic" = untyped 아니 / no.
# Markers sit at the message start, or are explicit phrases (X가 아니라 Y short form, 안 바뀐, 바꾼 거 맞).
# Questions alone (ends with ?, no marker) are not corrections, so B (question) is gone and generic skips questions.
# Adding a language = adding one key here (regex fragments per class).
KEYWORDS = {
    "ko": {
        "C": [r"^(?:(?:아니|아)[,\s]+)?\S{1,12}[가이]? 아니라 \S{1,12}(?:이다|야|이야|거든|였어|이고)[.!?]?$", r"^아 .*(이다|이야|거든)[.!]?$"],
        "D": [r"안 ?바뀐|안 ?바꼈|바꾼 ?거 ?맞|어디 ?갔|빠졌"],
        "F": [r"^(아니면|그냥|[AB]로 가자|[AB]안)"],
        "A": [r"^(?:그거|그게) ?말고|^그게 ?아니(?:라|고)|^[^.!?]{0,20}라니(?:깐|까)|(?:^|[.!?] ?)(?:그|이|저)(?:거|게|렇게|건|것)[^.!?]{0,6}(?:하|이|으)라고[.!]?$|^말고"],
        "E": [r"^근데|같은데\.?$|이상한데"],
        "G": [r"너무 어려워|딱딱하게|내가 쓴 것처럼"],
        "generic": [r"^(?:아니|그게 아니)(?![^\n]*\?\s*$)"],
    },
    "en": {
        "C": [r"(?i:^(?:no,? )?(?:it'?s|that'?s) not\b|\bnot\s+\S+,?\s+it'?s\b)"],
        "D": [r"(?i:\bdidn'?t (change|update|apply)|\bunchanged\b|\bnot changed\b|\bstill the same\b|\bwhere did .* go\b|\bmissing\b|\bdid you (change|do|apply|update) it\b)"],
        "F": [r"(?i:^(or else|otherwise|instead|just|go with [AB]|let'?s go with [AB])\b)"],
        "A": [r"(?i:\bnot that (one|file)\b|\bi meant\b|\bnot what i (said|meant|asked)\b|\bthe other (one|file)\b|^instead of\b)"],
        "E": [r"(?i:^but\b|\bdoesn'?t (look|seem) right\b)"],
        "G": [r"(?i:\btoo (hard|stiff)\b|\bsound like me\b)"],
        "generic": [r"(?i:^(?:no|not that)\b(?![^\n]*\?\s*$))"],
    },
}
# Message text is English; literals kept on purpose: '이해: ...' (misread restatement) and 맞습니다/일부/아닙니다
# (pushback verdict) are output formats documented in .claude/skills/correction/SKILL.md.
MSG = {
    "C": "fact -> correction row C: <old> → <new>, FACTS.md + every file",
    "D": "missing change -> correction row D, FAILs to the same haiku-drafter/haiku-coder",
    "F": "direction change -> DECISIONS.md line via agent, re-brief",
    "A": pick("misread -> '이해: <target>에 <action>', relay user's exact words to the same agent",
              "misread -> restate as 'Understanding: <action> for <target>', relay user's exact words to the same agent"),
    "E": pick("pushback -> verdict first (맞습니다/일부/아닙니다) + <=3 lines, don't flip without evidence",
              "pushback -> verdict first (right / partly / not right) + <=3 lines, don't flip without evidence"),
    "G": "preference/tone -> record rule in DECISIONS.md, relay to haiku-drafter, then revise",
}
RULES = [(k, trigger(KEYWORDS, k), MSG[k]) for k in ("C", "D", "F", "A", "E", "G")]
hit = next(((k, msg) for k, pat, msg in RULES if re.search(pat, prompt)), None)
generic = hit is None and re.match(trigger(KEYWORDS, "generic"), prompt) is not None
# Only misread-type corrections (A, D, untyped 아니) signal a loop; anything else resets the count.
miss = generic or (hit is not None and hit[0] in ("A", "D"))

state_dir = os.path.join(os.environ.get("CLAUDE_PROJECT_DIR", "."), "logs")
state = os.path.join(state_dir, f".corr-{sid}")
try:
    n = int(open(state).read()) if os.path.exists(state) else 0
except Exception:
    n = 0
n = n + 1 if miss else 0
try:
    os.makedirs(state_dir, exist_ok=True)
    open(state, "w").write(str(n))
except Exception:
    pass

out = []
if hit:
    out.append(f"[corr {hit[0]}] {hit[1]}")
elif generic:
    out.append("[corr] relay user's exact words to the same agent; delta only")
if n >= 2:
    out.append(f"[corr x{n}] stop: <=5-bullet checklist in user's words, confirm, then one brief")
if out:
    hook_log(decision="inject")
    print("\n".join(out))
sys.exit(0)
