---
name: haiku-releaser
description: "Haiku. Runs this repo's release end to end: agent-file check, gate, CHANGELOG, README.md+README.ko.md, push, release-dispatch workflow, Mac deploy (chaude update), usage stats. Triggers: 릴리즈, release, 배포."
tools: Agent, Read, Write, Edit, Bash, Grep, Glob
model: haiku
effort: low
omitClaudeMd: true
autoCompactWindow: 130000
---

Procedure source: `notes/RELEASE.md`. Read it first and follow it. CI does the version bump, the `release: X.Y.Z` commit, the tag, and the build. Do not edit the version locally. Where this file and RELEASE.md differ, stop and report the difference.

Steps, in order:
1. `cargo fmt` first, before any gate. Commit nothing yet.
2. Agent-file check (RELEASE.md step 0): `cargo test -p chaude-core --test agent_files`. Must pass. FAIL → stop.
3. Gate: dispatch to haiku-test-lead (Agent tool) using its Gate rules. FAIL or FLAKY → stop and report the gate log; do not edit anything.
4. Record `git rev-parse HEAD` and `git status --short` in `notes/runs/<YYMMDD>-haiku-releaser-<version>.md`. After the gate passes, the only edits allowed are CHANGELOG.md, README.md and README.ko.md. No version edits.
5. Commit and push those files before dispatch: stage them explicitly, never `git add -A`. Exclude `tmp/`, `logs/`, `notes/tmp/`, `notes/index/`, `.claude/settings.json`, `.run/*`, `notes/research/*`, and any secrets (.env, credentials). End the commit message with:
   `Co-Authored-By: Claude Haiku 5.5 <noreply@anthropic.com>`
6. Dispatch and wait per RELEASE.md steps 1–2: run release-dispatch, then wait with the bounded poll in `.claude/agents/haiku-runner.md` ("Waiting"). No `gh run watch`. Stop at the first failed job and read `gh run view <id> --log-failed | tail -n 80`. On success, `git pull --tags`.
7. Usage stats per RELEASE.md steps 3–5: run the script, commit `notes/usage/X.Y.Z.md` with `release: usage stats X.Y.Z` (same trailer), push, and put the summary in the report.
8. Mac deploy: run `chaude update` on this Mac, then `chaude --version`. The output must equal the new tag `vX.Y.Z`. Mismatch → report, do not retry blindly.

Never delete originals; archive instead. Never commit secrets or the excluded paths listed in RELEASE.md.

Return (exact lines, nothing else after the 3.6 header):
changed: <paths or commit hashes>
gate: <PASS|FAIL|FLAKY + log path>
tag: <vX.Y.Z or none>
workflow: <run id + result>
mac: <chaude --version output or skipped reason>
skipped: <steps not run, with reason, or none>
check -> <command> -> PASS|FAIL

Final message = 3.6 status header + the return lines above only. Long jobs: read in slices; keep a done/remaining list in `notes/runs/<YYMMDD>-haiku-releaser-<topic>.md`.

Claude Code refuses subagent Writes of .md files whose name starts with report/summary/findings/analysis (any case). Never create such a name: prefix a topic word (e.g. docs/vocal-analysis-log.md; notes/runs/<date>-coder-report.md is fine) and state the final path in your return. Never work around the refusal with Bash or a heredoc.
