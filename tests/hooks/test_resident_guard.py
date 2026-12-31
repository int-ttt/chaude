"""Tests for the resident coder path through .claude/hooks/main-thread-guard.py and session-context.py.

Main may call mcp__chaude__resident_coder and ToolSearch directly (Read/Write/Edit stay blocked).
A resident child (env CHAUDE_RESIDENT=1, set by the Rust spawner) is its own session: the guard never
denies it, and session-context emits no main operating index for it.

Run: cd <repo root> && python3 -I -m unittest discover -s tests/hooks -p 'test_*.py' -v
"""
import json
import os
import subprocess
import sys
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
HOOKS = os.path.join(ROOT, ".claude", "hooks")
GUARD = os.path.join(HOOKS, "main-thread-guard.py")
SESSION = os.path.join(HOOKS, "session-context.py")


def run_hook(script: str, payload: dict, resident: bool = False) -> str:
    env = dict(os.environ, CHAUDE="1")
    env["CLAUDE_LEAN"] = "1"
    for k in ("CLAUDE_ALLOW_MAIN_TOOLS", "CHAUDE_ORCH", "CHAUDE_RESIDENT"):
        env.pop(k, None)
    if resident:
        env["CHAUDE_RESIDENT"] = "1"
    proc = subprocess.run(
        [sys.executable, "-I", script],
        input=json.dumps(payload),
        capture_output=True,
        text=True,
        env=env,
        cwd=ROOT,
    )
    return proc.stdout.strip()


def decision(out: str) -> str:
    return json.loads(out)["hookSpecificOutput"]["permissionDecision"] if out else "allow"


def pre(tool: str, tool_input=None) -> dict:
    return {"session_id": "test-resident-guard", "tool_name": tool, "tool_input": tool_input or {}}


class MainAllowsResidentCoderTest(unittest.TestCase):
    def test_main_may_call_resident_coder(self):
        out = run_hook(GUARD, pre("mcp__chaude__resident_coder", {"task": "x"}))
        self.assertEqual(decision(out), "allow")

    def test_main_may_call_toolsearch(self):
        out = run_hook(GUARD, pre("ToolSearch", {"query": "select:mcp__chaude__resident_coder"}))
        self.assertEqual(decision(out), "allow")

    def test_main_still_denies_read(self):
        out = run_hook(GUARD, pre("Read", {"file_path": "/abs/x.md"}))
        self.assertEqual(decision(out), "deny")


class ResidentChildNotGuardedTest(unittest.TestCase):
    def test_resident_child_read_is_not_guarded(self):
        out = run_hook(GUARD, pre("Read", {"file_path": "/abs/x.md"}), resident=True)
        self.assertEqual(out, "")

    def test_resident_child_write_and_bash_are_not_guarded(self):
        for tool in ("Write", "Edit", "Bash"):
            with self.subTest(tool=tool):
                self.assertEqual(run_hook(GUARD, pre(tool), resident=True), "")

    def test_resident_child_agent_is_not_guarded(self):
        out = run_hook(GUARD, pre("Agent", {"subagent_type": "general-purpose"}), resident=True)
        self.assertEqual(out, "")


class SessionContextResidentTest(unittest.TestCase):
    def test_resident_child_gets_no_operating_index(self):
        out = run_hook(SESSION, {"session_id": "test-resident-guard", "hook_event_name": "SessionStart"},
                       resident=True)
        self.assertEqual(out, "")


if __name__ == "__main__":
    unittest.main()
