"""Tests for the MCP rule in .claude/hooks/main-thread-guard.py.

Main may not call user MCP tools (mcp__*), except mcp__chaude__resident_coder (and ToolSearch, to load it).
Subagents (agent_id present) keep their MCP access: haiku-browser owns Chrome and the user MCP servers.

Run: cd <repo root> && /usr/local/bin/python3 -I -m unittest discover -s tests/hooks -p 'test_*.py' -v
"""
import json
import os
import subprocess
import sys
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
GUARD = os.path.join(ROOT, ".claude", "hooks", "main-thread-guard.py")


def run_guard(payload: dict) -> str:
    env = dict(os.environ, CHAUDE="1")
    env["CLAUDE_LEAN"] = "1"
    for k in ("CLAUDE_ALLOW_MAIN_TOOLS", "CHAUDE_ORCH", "CHAUDE_RESIDENT"):
        env.pop(k, None)
    proc = subprocess.run(
        [sys.executable, "-I", GUARD],
        input=json.dumps(payload),
        capture_output=True,
        text=True,
        env=env,
        cwd=ROOT,
    )
    return proc.stdout.strip()


def decision(out: str) -> str:
    return json.loads(out)["hookSpecificOutput"]["permissionDecision"] if out else "allow"


class MainMcpGuardTest(unittest.TestCase):
    def test_1_main_chrome_tool_denied(self):
        out = run_guard({"tool_name": "mcp__claude-in-chrome__navigate", "tool_input": {"url": "https://x"}})
        self.assertEqual(decision(out), "deny")
        self.assertIn("haiku-browser", json.loads(out)["hookSpecificOutput"]["permissionDecisionReason"])

    def test_2_main_user_mcp_server_tool_denied(self):
        self.assertEqual(decision(run_guard({"tool_name": "mcp__some-server__query"})), "deny")

    def test_3_main_resident_coder_allowed(self):
        self.assertEqual(decision(run_guard({"tool_name": "mcp__chaude__resident_coder"})), "allow")

    def test_4_main_toolsearch_allowed(self):
        self.assertEqual(decision(run_guard({"tool_name": "ToolSearch"})), "allow")

    def test_5_subagent_chrome_tool_allowed(self):
        out = run_guard({
            "tool_name": "mcp__claude-in-chrome__navigate",
            "tool_input": {"url": "https://x"},
            "agent_id": "a1b2c3",
        })
        self.assertEqual(decision(out), "allow")

    def test_6_agent_spawn_of_haiku_browser_allowed(self):
        out = run_guard({
            "tool_name": "Agent",
            "tool_input": {"subagent_type": "haiku-browser", "prompt": "p"},
        })
        self.assertEqual(decision(out), "allow")


if __name__ == "__main__":
    unittest.main()
