//! Guard hook for a project that has no .claude/settings.json (Go: internal/settings/project.go).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::windows;
use crate::doctor;
use crate::error::Error;
use crate::osenv;
use serde_json::{Map, Value};

/// Project settings written when a folder has no .claude/settings.json: the main-thread guard and the SessionStart
/// operating index (same matchers and command forms as the repo's .claude/settings.json; posix form, windows converted by `windows`).
const GUARD_HOOKS: &str = r#"{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Read|Write|Edit|MultiEdit|NotebookEdit|Bash|PowerShell|Grep|Glob|WebSearch|WebFetch",
        "hooks": [
          {
            "type": "command",
            "command": "python3 \"$CLAUDE_PROJECT_DIR/.claude/hooks/main-thread-guard.py\"",
            "timeout": 5
          }
        ]
      },
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "python3 \"$CLAUDE_PROJECT_DIR/.claude/hooks/bash-py-guard.py\"",
            "timeout": 5
          }
        ]
      },
      {
        "matcher": "Read",
        "hooks": [
          {
            "type": "command",
            "command": "python3 \"$CLAUDE_PROJECT_DIR/.claude/hooks/haiku-read-guard.py\"",
            "timeout": 5
          }
        ]
      },
      {
        "matcher": "Agent|Task",
        "hooks": [
          {
            "type": "command",
            "command": "python3 \"$CLAUDE_PROJECT_DIR/.claude/hooks/main-thread-guard.py\"",
            "timeout": 5
          }
        ]
      }
    ],
    "SessionStart": [
      {
        "matcher": "startup|resume|compact|clear",
        "hooks": [
          {
            "type": "command",
            "command": "python3 \"$CLAUDE_PROJECT_DIR/.claude/hooks/session-context.py\"",
            "timeout": 5
          }
        ]
      }
    ]
  }
}
"#;

/// Hook events whose groups the guard owns (the merge and the version reset touch only these arrays).
const GUARD_EVENTS: &[&str] = &["PreToolUse", "SessionStart"];

/// Hook scripts the guard needs (main-thread-guard.py imports _lean.py; bash-py-guard.py is standalone;
/// haiku-read-guard.py is the Haiku-only read guard; session-context.py injects the operating index).
const GUARD_FILES: &[&str] = &[
    "main-thread-guard.py",
    "bash-py-guard.py",
    "haiku-read-guard.py",
    "session-context.py",
    "_lean.py",
];

/// Scripts the merge looks for to tell that a hook group already runs a guard.
const GUARD_SCRIPTS: &[&str] = &[
    "main-thread-guard.py",
    "bash-py-guard.py",
    "haiku-read-guard.py",
    "session-context.py",
];

/// Package copies of the repo's .claude/agents definitions (haiku-*.md and opus-architect.md). A first-opened
/// folder gets them, so the main model can delegate to named agents. embedded_agents_match_repo keeps them equal.
pub const AGENTS: &[(&str, &[u8])] = &[
    (
        "haiku-batch-worker.md",
        include_bytes!("agents/haiku-batch-worker.md"),
    ),
    (
        "haiku-browser.md",
        include_bytes!("agents/haiku-browser.md"),
    ),
    (
        "haiku-checker.md",
        include_bytes!("agents/haiku-checker.md"),
    ),
    ("haiku-coder.md", include_bytes!("agents/haiku-coder.md")),
    (
        "haiku-drafter.md",
        include_bytes!("agents/haiku-drafter.md"),
    ),
    (
        "haiku-extractor.md",
        include_bytes!("agents/haiku-extractor.md"),
    ),
    (
        "haiku-prompter.md",
        include_bytes!("agents/haiku-prompter.md"),
    ),
    (
        "haiku-researcher.md",
        include_bytes!("agents/haiku-researcher.md"),
    ),
    ("haiku-runner.md", include_bytes!("agents/haiku-runner.md")),
    ("haiku-scout.md", include_bytes!("agents/haiku-scout.md")),
    (
        "haiku-test-lead.md",
        include_bytes!("agents/haiku-test-lead.md"),
    ),
    ("haiku-output.md", include_bytes!("agents/haiku-output.md")),
    (
        "opus-architect.md",
        include_bytes!("agents/opus-architect.md"),
    ),
    (
        "sonnet-writer.md",
        include_bytes!("agents/sonnet-writer.md"),
    ),
];

/// Package copy of the repo's .claude/chaude/policy.md: the claude-lean policy session-context.py injects under chaude
/// only. embedded_policy_matches_repo keeps it equal to the repo copy.
pub const POLICY: &[u8] = include_bytes!("chaude/policy.md");

/// Package copies of the repo's .claude/hooks scripts. The binary carries them, so an installed chaude needs no
/// files next to it. embedded_hooks_match_repo keeps them equal to the repo copies.
pub const HOOKS: &[(&str, &[u8])] = &[
    ("_lean.py", include_bytes!("hooks/_lean.py")),
    (
        "agent-model-pin.py",
        include_bytes!("hooks/agent-model-pin.py"),
    ),
    (
        "caveman-format.py",
        include_bytes!("hooks/caveman-format.py"),
    ),
    ("bash-py-guard.py", include_bytes!("hooks/bash-py-guard.py")),
    (
        "correction-guard.py",
        include_bytes!("hooks/correction-guard.py"),
    ),
    (
        "haiku-context-guard.py",
        include_bytes!("hooks/haiku-context-guard.py"),
    ),
    (
        "haiku-read-guard.py",
        include_bytes!("hooks/haiku-read-guard.py"),
    ),
    (
        "history-export.py",
        include_bytes!("hooks/history-export.py"),
    ),
    ("ledger.py", include_bytes!("hooks/ledger.py")),
    (
        "main-thread-guard.py",
        include_bytes!("hooks/main-thread-guard.py"),
    ),
    (
        "session-context.py",
        include_bytes!("hooks/session-context.py"),
    ),
    ("style-adapter.py", include_bytes!("hooks/style-adapter.py")),
];

/// Tool scripts the agent definitions call as `python3 scripts/<name>` from the project root. Written to `<cwd>/scripts`
/// with the same keep-or-overwrite rules as the shipped hooks, so an installed project has them. Read from the repo
/// directly, so there is no second copy to drift.
pub const SCRIPTS: &[(&str, &[u8])] = &[
    (
        "squeeze-run.py",
        include_bytes!("../../../../scripts/squeeze-run.py"),
    ),
    (
        "fixed-cost-audit.py",
        include_bytes!("../../../../scripts/fixed-cost-audit.py"),
    ),
];

/// Package copy of a hook script (file name only, e.g. "ledger.py").
pub fn embedded_hook(name: &str) -> Option<&'static [u8]> {
    HOOKS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, body)| *body)
}

/// Makes a project runnable outside this repo: writes the agent definitions into `<cwd>/.claude/agents` and the guard
/// hook scripts into `<cwd>/.claude/hooks` and the SCRIPTS into `<cwd>/scripts` (existing files are kept, never
/// overwritten), then creates
/// `<cwd>/.claude/settings.json` or merges the guard into an existing one (user keys and hooks kept, guard groups
/// appended only when missing, so a second run changes nothing). cwd == home is skipped (that is the user-global
/// .claude). Returns true when settings.json was created.
pub fn ensure_project_settings(cwd: &Path, home: Option<&Path>) -> io::Result<bool> {
    if cwd.as_os_str().is_empty() {
        return Ok(false);
    }
    if skip_project(cwd, home) {
        return Ok(false);
    }
    let claude = cwd.join(".claude");
    for (name, body) in AGENTS {
        copy_new(body, &claude.join("agents").join(name))?;
    }
    for name in GUARD_FILES {
        let body = embedded_hook(name)
            .ok_or_else(|| io::Error::other(format!("chaude: embedded hook missing: {name}")))?;
        copy_new(body, &claude.join("hooks").join(name))?;
    }
    copy_new(POLICY, &claude.join("chaude").join("policy.md"))?;
    for (name, body) in SCRIPTS {
        copy_new(body, &cwd.join("scripts").join(name))?;
    }
    let text = guard_settings_text()?;
    let dst = claude.join("settings.json");
    match fs::read(&dst) {
        Ok(old) => {
            if let Some(merged) = merge_guard(&old, &text).map_err(io::Error::other)? {
                fs::write(&dst, merged)?;
            }
            Ok(false)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            write_new(&dst, text.as_bytes())?;
            Ok(true)
        }
        Err(e) => Err(e),
    }
}

/// Name of the global version record in chaude's state dir: the version the last startup ran with. Older builds read
/// it; the refresh decision reads the per-project stamp instead.
const VERSION_FILE: &str = "version";

/// Name of the per-project stamp in `<cwd>/.claude`: the chaude version that last refreshed this project.
const PROJECT_STAMP: &str = ".chaude-version";

/// The guard settings text for this platform: the posix form, or the windows form with `hook_python`.
pub fn guard_settings_text() -> io::Result<String> {
    if osenv::is_windows() {
        windows(GUARD_HOOKS.as_bytes(), hook_python()).map_err(io::Error::other)
    } else {
        Ok(GUARD_HOOKS.to_string())
    }
}

/// Startup version check, per project. When `<cwd>/.claude/.chaude-version` is not `current` (or missing), the chaude
/// guard groups in `<cwd>/.claude/settings.json` are replaced with `guard` (see `reset_guard_settings`), the shipped
/// agent, hook and script files are overwritten with their embedded copies where they differ (see `overwrite_shipped`),
/// and `current` is written to the stamp. The stamp is written only after a successful refresh, so a failed one runs
/// again on the next start. cwd == home is not refreshed (that is the user-global .claude). Returns the files that were
/// overwritten or created (empty when nothing changed). `state` still gets the global record of `current`, for older
/// builds. Update state: none is persisted (the update check always fetches live), so there is nothing to clear.
pub fn refresh_on_version_change(
    state: &Path,
    cwd: &Path,
    home: Option<&Path>,
    current: &str,
    guard: &str,
) -> io::Result<Vec<PathBuf>> {
    let mut changed = Vec::new();
    // A project whose .claude is tracked by git is owned by its repo: nothing under it is rewritten (see tracked_in_git).
    let project = !cwd.as_os_str().is_empty() && !skip_project(cwd, home) && !tracked_in_git(cwd);
    if project {
        let claude = cwd.join(".claude");
        let stamp = claude.join(PROJECT_STAMP);
        let settings = claude.join("settings.json");
        if prune_missing_hooks(&settings, cwd)? {
            changed.push(settings.clone());
        }
        if !fs::read_to_string(&stamp).is_ok_and(|v| stamp_not_older(&v, current)) {
            if reset_guard_settings(&settings, guard)? && !changed.contains(&settings) {
                changed.push(settings);
            }
            changed.extend(overwrite_shipped(cwd)?);
            fs::create_dir_all(&claude)?;
            fs::write(&stamp, format!("{current}\n"))?;
        }
    }
    fs::create_dir_all(state)?;
    fs::write(state.join(VERSION_FILE), format!("{current}\n"))?;
    Ok(changed)
}

/// True when the recorded stamp is `current` or a newer chaude, so an older binary leaves the project files alone (no
/// downgrade). Unparseable versions only match on equality.
fn stamp_not_older(recorded: &str, current: &str) -> bool {
    let recorded = recorded.trim();
    match (
        doctor::parse_version(recorded),
        doctor::parse_version(current),
    ) {
        (Some(r), Some(c)) => r >= c,
        _ => recorded == current,
    }
}

/// Drops hook entries (in every event) that run `$CLAUDE_PROJECT_DIR/.claude/hooks/<name>.py` when that file is missing
/// under `cwd` and `<name>` is not a shipped hook, then drops the groups left empty. A settings file that is missing or
/// is not valid JSON is left alone (the refresh and merge report those). True when the file was rewritten.
fn prune_missing_hooks(settings: &Path, cwd: &Path) -> io::Result<bool> {
    let old = match fs::read(settings) {
        Ok(old) => old,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let Ok(mut cfg) = serde_json::from_slice::<Value>(&old) else {
        return Ok(false);
    };
    let mut changed = false;
    if let Some(hooks) = cfg.get_mut("hooks").and_then(Value::as_object_mut) {
        for groups in hooks.values_mut().filter_map(|v| v.as_array_mut()) {
            for group in groups.iter_mut() {
                if let Some(list) = group.get_mut("hooks").and_then(Value::as_array_mut) {
                    let before = list.len();
                    list.retain(|h| !is_missing_hook(h, cwd));
                    changed |= list.len() != before;
                }
            }
            let before = groups.len();
            groups.retain(|g| !g["hooks"].as_array().is_some_and(|hs| hs.is_empty()));
            changed |= groups.len() != before;
        }
    }
    if !changed {
        return Ok(false);
    }
    let mut text = serde_json::to_string_pretty(&cfg).map_err(io::Error::other)?;
    text.push('\n');
    fs::write(settings, text)?;
    Ok(true)
}

/// True when a hook entry runs a project hook script that is neither shipped nor present under `cwd/.claude/hooks`.
fn is_missing_hook(h: &Value, cwd: &Path) -> bool {
    let Some(name) = referenced_project_hook(&hook_text(h)) else {
        return false;
    };
    embedded_hook(&name).is_none() && !cwd.join(".claude").join("hooks").join(&name).exists()
}

/// The `<name>.py` a command runs from `$CLAUDE_PROJECT_DIR/.claude/hooks/` (posix `$VAR` or `${VAR}` form), if any.
fn referenced_project_hook(text: &str) -> Option<String> {
    const MARKS: [&str; 2] = [
        "$CLAUDE_PROJECT_DIR/.claude/hooks/",
        "${CLAUDE_PROJECT_DIR}/.claude/hooks/",
    ];
    MARKS.iter().find_map(|mark| {
        let i = text.find(mark)? + mark.len();
        let name: String = text[i..]
            .chars()
            .take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | '\\'))
            .collect();
        (name.ends_with(".py") && name.len() > 3 && !name.contains('/')).then_some(name)
    })
}

/// Overwrites each shipped file under `cwd` (the AGENTS, GUARD_FILES and SCRIPTS set that `ensure_project_settings`
/// copies) whose content differs from the embedded copy, or that is missing. Returns those files. Files outside that
/// set are never touched.
fn overwrite_shipped(cwd: &Path) -> io::Result<Vec<PathBuf>> {
    let mut changed = Vec::new();
    for (dst, body) in shipped_targets(cwd)? {
        if overwrite_if_differs(body, &dst)? {
            changed.push(dst);
        }
    }
    Ok(changed)
}

/// Every shipped file under `cwd` with its embedded copy: the AGENTS, GUARD_FILES, POLICY and SCRIPTS set.
fn shipped_targets(cwd: &Path) -> io::Result<Vec<(PathBuf, &'static [u8])>> {
    let claude = cwd.join(".claude");
    let mut out = Vec::new();
    for (name, body) in AGENTS {
        out.push((claude.join("agents").join(name), *body));
    }
    for name in GUARD_FILES {
        let body = embedded_hook(name)
            .ok_or_else(|| io::Error::other(format!("chaude: embedded hook missing: {name}")))?;
        out.push((claude.join("hooks").join(name), body));
    }
    out.push((claude.join("chaude").join("policy.md"), POLICY));
    for (name, body) in SCRIPTS {
        out.push((cwd.join("scripts").join(name), *body));
    }
    Ok(out)
}

/// The shipped files under `cwd` that are missing or differ from their embedded copy. Nothing is written.
fn shipped_drift(cwd: &Path) -> io::Result<Vec<PathBuf>> {
    Ok(shipped_targets(cwd)?
        .into_iter()
        .filter(|(dst, body)| fs::read(dst).map_or(true, |old| old != *body))
        .map(|(dst, _)| dst)
        .collect())
}

/// True when git tracks a file under `<cwd>/.claude`. Then the repo owns those files: chaude never rewrites them, and
/// `tracked_drift_notice` reports the shipped files that differ instead. False outside a repo or when git is missing.
fn tracked_in_git(cwd: &Path) -> bool {
    Command::new("git")
        .args(["ls-files", "--", ".claude"])
        .current_dir(cwd)
        .output()
        .is_ok_and(|o| o.status.success() && !o.stdout.is_empty())
}

/// The one warning for a git-tracked project whose shipped files differ from this chaude's copies. None otherwise.
fn tracked_drift_notice(cwd: &Path) -> Option<String> {
    if skip_project(cwd, None) || !tracked_in_git(cwd) {
        return None;
    }
    let drift = shipped_drift(cwd).ok()?;
    if drift.is_empty() {
        return None;
    }
    let names: Vec<String> = drift
        .iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    Some(format!(
        "chaude: .claude is tracked by git here, so it was not rewritten; {} shipped file(s) differ from this chaude's copies ({}). Update them through git.",
        drift.len(),
        names.join(", ")
    ))
}

/// Writes `body` to `dst` (creating its folder) unless `dst` already holds exactly `body`. True when it wrote.
fn overwrite_if_differs(body: &[u8], dst: &Path) -> io::Result<bool> {
    if fs::read(dst).is_ok_and(|old| old == body) {
        return Ok(false);
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(dst, body)?;
    Ok(true)
}

/// The startup line for a project at `cwd` (TUI and GUI show it once): the per-project refresh for `current`, then the
/// notice from `refresh_notice`. None when nothing changed, or when the project was just set up (no settings.json yet).
pub fn startup_refresh(
    cwd: &Path,
    home: Option<&Path>,
    current: &str,
) -> io::Result<Option<String>> {
    let guard = guard_settings_text()?;
    refresh_notice_at(&osenv::state_dir(), cwd, home, current, &guard)
}

// startup_refresh with the state dir passed in. A project with no .claude/settings.json yet is set up, not updated:
// its files are written but nothing is announced.
fn refresh_notice_at(
    state: &Path,
    cwd: &Path,
    home: Option<&Path>,
    current: &str,
    guard: &str,
) -> io::Result<Option<String>> {
    let fresh = !cwd.join(".claude").join("settings.json").exists();
    let changed = refresh_on_version_change(state, cwd, home, current, guard)?;
    let notice = if fresh {
        None
    } else {
        refresh_notice(current, &changed)
    };
    Ok(match (notice, tracked_drift_notice(cwd)) {
        (Some(a), Some(b)) => Some(format!("{a}\n{b}")),
        (a, b) => a.or(b),
    })
}

/// The notice for the files a refresh changed, e.g. `hooks updated to 0.12.10: 4 hooks, 12 agents (_lean.py, …)`.
/// Counts go by the folder a file sits in (hooks, agents, scripts); settings.json is named. The first three file names
/// are listed. None when nothing changed.
pub fn refresh_notice(current: &str, changed: &[PathBuf]) -> Option<String> {
    if changed.is_empty() {
        return None;
    }
    let in_dir = |dir: &str| {
        changed
            .iter()
            .filter(|p| {
                p.parent()
                    .and_then(Path::file_name)
                    .is_some_and(|d| d == dir)
            })
            .count()
    };
    let mut parts = Vec::new();
    for (dir, label) in [
        ("hooks", "hooks"),
        ("agents", "agents"),
        ("scripts", "scripts"),
    ] {
        let n = in_dir(dir);
        if n > 0 {
            parts.push(format!("{n} {label}"));
        }
    }
    if changed
        .iter()
        .any(|p| p.file_name().is_some_and(|f| f == "settings.json"))
    {
        parts.push("settings.json".to_string());
    }
    let mut names: Vec<String> = changed
        .iter()
        .filter_map(|p| p.file_name())
        .map(|f| f.to_string_lossy().into_owned())
        .collect();
    let more = names.len() > 3;
    names.truncate(3);
    let mut shown = names.join(", ");
    if more {
        shown.push_str(", …");
    }
    Some(format!(
        "hooks updated to {current}: {} ({shown})",
        parts.join(", ")
    ))
}

/// Replaces the chaude guard groups in the settings file `dst` with those of `guard`. A group is chaude's when a hook
/// in it runs a GUARD_SCRIPTS script (any matcher). The old ones are removed and the fresh ones go where the first
/// old one was (or at the end). Every other key and group is kept. A missing file is written as `guard`. Returns true
/// when the file changed.
fn reset_guard_settings(dst: &Path, guard: &str) -> io::Result<bool> {
    let old = match fs::read(dst) {
        Ok(old) => old,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(dst, guard)?;
            return Ok(true);
        }
        Err(e) => return Err(e),
    };
    let mut cfg: Value = serde_json::from_slice(&old).map_err(io::Error::other)?;
    let guard_cfg: Value = serde_json::from_str(guard).map_err(io::Error::other)?;
    let before = cfg.clone();
    let obj = cfg
        .as_object_mut()
        .ok_or_else(|| io::Error::other("settings.json: top level is not an object"))?;
    let hooks = obj
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| io::Error::other("settings.json: hooks is not an object"))?;
    for event in GUARD_EVENTS {
        let groups = hooks
            .entry(*event)
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or_else(|| {
                io::Error::other(format!("settings.json: hooks.{event} is not an array"))
            })?;
        let at = groups
            .iter()
            .position(is_guard_group)
            .unwrap_or(groups.len());
        groups.retain(|g| !is_guard_group(g));
        for (i, group) in guard_cfg["hooks"][*event]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            groups.insert(at + i, group.clone());
        }
    }
    if cfg == before {
        return Ok(false);
    }
    let mut text = serde_json::to_string_pretty(&cfg).map_err(io::Error::other)?;
    text.push('\n');
    fs::write(dst, text)?;
    Ok(true)
}

/// True when a PreToolUse group runs one of the chaude guard scripts, whatever its matcher.
fn is_guard_group(group: &Value) -> bool {
    let text: String = group["hooks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(hook_text)
        .collect();
    GUARD_SCRIPTS.iter().any(|s| text.contains(s))
}

/// Hook interpreter for the windows guard command: the py launcher (`py -3`) when on PATH, else `python`.
/// python3 is never used: on windows the python3 PATH entry is the Microsoft Store alias stub, which exits without
/// running the hook, so the guard fails open.
pub fn hook_python() -> &'static str {
    hook_python_in(&osenv::path_dirs())
}

/// `hook_python` over the given PATH directories.
pub fn hook_python_in(dirs: &[PathBuf]) -> &'static str {
    for (exe, cmd) in [("py", "py -3"), ("python", "python")] {
        if osenv::find_on_path(exe, dirs).is_some() {
            return cmd;
        }
    }
    "python"
}

/// Adds the guard PreToolUse groups from `guard` to an existing settings body. Keys and order of `old` are kept; a
/// group is added only when no group with the same matcher already runs the guard script. None when nothing was
/// added. Text that is not a JSON object (or whose hooks/PreToolUse have the wrong shape) is an error.
fn merge_guard(old: &[u8], guard: &str) -> Result<Option<String>, Error> {
    let msg = |m: &str| Error::Msg(m.to_string());
    let mut cfg: Value = serde_json::from_slice(old).map_err(|e| msg(&e.to_string()))?;
    let guard_cfg: Value = serde_json::from_str(guard).map_err(|e| msg(&e.to_string()))?;
    let obj = cfg
        .as_object_mut()
        .ok_or_else(|| msg("settings.json: top level is not an object"))?;
    let hooks = obj
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| msg("settings.json: hooks is not an object"))?;
    let mut changed = false;
    for event in GUARD_EVENTS {
        let groups = hooks
            .entry(*event)
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or_else(|| msg(&format!("settings.json: hooks.{event} is not an array")))?;
        for group in guard_cfg["hooks"][*event].as_array().into_iter().flatten() {
            let matcher = group["matcher"].as_str().unwrap_or_default();
            let script = guard_script(group);
            if groups.iter().any(|g| runs_guard(g, matcher, script)) {
                continue;
            }
            groups.push(group.clone());
            changed = true;
        }
    }
    if !changed {
        return Ok(None);
    }
    let mut text = serde_json::to_string_pretty(&cfg).map_err(|e| Error::Msg(e.to_string()))?;
    text.push('\n');
    Ok(Some(text))
}

/// The guard script a generated PreToolUse group runs (main-thread-guard.py when none is named).
fn guard_script(group: &Value) -> &'static str {
    let text: String = group["hooks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(hook_text)
        .collect();
    GUARD_SCRIPTS
        .iter()
        .copied()
        .find(|s| text.contains(s))
        .unwrap_or(GUARD_SCRIPTS[0])
}

/// True when a PreToolUse group with this matcher already runs the guard script.
fn runs_guard(group: &Value, matcher: &str, script: &str) -> bool {
    group["matcher"].as_str() == Some(matcher)
        && group["hooks"]
            .as_array()
            .is_some_and(|hs| hs.iter().any(|h| hook_text(h).contains(script)))
}

/// Command line of a hook entry: the command, plus the args of the windows exec form.
fn hook_text(h: &Value) -> String {
    let mut s = h["command"].as_str().unwrap_or_default().to_string();
    for a in h["args"].as_array().into_iter().flatten() {
        s.push(' ');
        s.push_str(a.as_str().unwrap_or_default());
    }
    s
}

/// True when both paths name the same existing directory.
fn same_dir(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// True when both paths name the same location, existing or not: each is canonicalized, or its parent is when the
/// leaf is missing (so `<cwd>/.claude` counts before it is created). Case-insensitive on Windows.
fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        fs::canonicalize(p)
            .or_else(|_| match (p.parent(), p.file_name()) {
                (Some(parent), Some(name)) => fs::canonicalize(parent).map(|d| d.join(name)),
                _ => Err(io::Error::other("no parent")),
            })
            .unwrap_or_else(|_| p.to_path_buf())
    };
    let (x, y) = (norm(a), norm(b));
    if osenv::is_windows() {
        x.to_string_lossy().to_lowercase() == y.to_string_lossy().to_lowercase()
    } else {
        x == y
    }
}

/// The global Claude config dir for `config` (CLAUDE_CONFIG_DIR, when non-empty) or else `<home>/.claude`. `home`
/// falls back to osenv::try_home_dir() (HOME, then USERPROFILE).
pub fn global_claude_dir(config: Option<&str>, home: Option<&Path>) -> Option<PathBuf> {
    match config.filter(|v| !v.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => home
            .map(Path::to_path_buf)
            .or_else(osenv::try_home_dir)
            .map(|h| h.join(".claude")),
    }
}

/// True when `<cwd>/.claude` is the global Claude config dir for `config` and `home`: chaude never writes there.
fn is_global_claude_at(cwd: &Path, config: Option<&str>, home: Option<&Path>) -> bool {
    global_claude_dir(config, home).is_some_and(|g| same_path(&cwd.join(".claude"), &g))
}

/// True when chaude must leave `cwd` alone: it is the home folder, or its `.claude` is the global config dir. A missing
/// `home` is resolved by osenv (HOME, then USERPROFILE on Windows), so a Windows shell with only USERPROFILE set still
/// skips the home folder.
fn skip_project(cwd: &Path, home: Option<&Path>) -> bool {
    let config = std::env::var("CLAUDE_CONFIG_DIR").ok();
    let home = home.map(Path::to_path_buf).or_else(osenv::try_home_dir);
    skip_project_with(cwd, home.as_deref(), config.as_deref())
}

/// `skip_project` with home and CLAUDE_CONFIG_DIR passed in (already resolved).
fn skip_project_with(cwd: &Path, home: Option<&Path>, config: Option<&str>) -> bool {
    home.is_some_and(|h| same_dir(cwd, h)) || is_global_claude_at(cwd, config, home)
}

/// Writes `body` to `dst` unless `dst` already exists.
fn copy_new(body: &[u8], dst: &Path) -> io::Result<()> {
    if fs::symlink_metadata(dst).is_ok() {
        return Ok(());
    }
    write_new(dst, body)
}

/// Creates `dst` (and its folder) without overwriting an existing file.
fn write_new(dst: &Path, body: &[u8]) -> io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().write(true).create_new(true).open(dst)?;
    file.write_all(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    // refresh_on_version_change for the tests that only ask whether anything changed.
    fn refreshed(
        state: &Path,
        cwd: &Path,
        home: Option<&Path>,
        current: &str,
        guard: &str,
    ) -> io::Result<bool> {
        refresh_on_version_change(state, cwd, home, current, guard).map(|c| !c.is_empty())
    }

    #[test]
    fn global_claude_dir_is_never_a_project() {
        let root = TempDir::new("guard-global");
        let cwd = root.path().join("cwd");
        let home = root.path().join("home");
        fs::create_dir_all(cwd.join(".claude")).expect("mkdir cwd/.claude");
        fs::create_dir_all(&home).expect("mkdir home");
        let own = cwd.join(".claude").to_string_lossy().into_owned();
        // CLAUDE_CONFIG_DIR pointing at the project's own .claude: that is the global dir.
        assert!(is_global_claude_at(&cwd, Some(&own), Some(&home)));
        // Same dir spelled with a `..` detour still counts.
        let detour = cwd
            .join("..")
            .join("cwd")
            .join(".claude")
            .to_string_lossy()
            .into_owned();
        assert!(is_global_claude_at(&cwd, Some(&detour), None));
        // An unrelated CLAUDE_CONFIG_DIR does not.
        let other = home.join(".claude").to_string_lossy().into_owned();
        assert!(!is_global_claude_at(&cwd, Some(&other), Some(&home)));
        // No CLAUDE_CONFIG_DIR: the global dir is <home>/.claude, so home itself as cwd is global.
        assert!(is_global_claude_at(&home, None, Some(&home)));
        assert!(!is_global_claude_at(&cwd, Some(""), Some(&home)));
        // A missing .claude (not created yet) still matches its config path.
        let fresh = root.path().join("fresh");
        fs::create_dir_all(&fresh).expect("mkdir fresh");
        let fresh_cfg = fresh.join(".claude").to_string_lossy().into_owned();
        assert!(is_global_claude_at(&fresh, Some(&fresh_cfg), None));
    }

    #[test]
    fn userprofile_only_home_is_never_a_project() {
        // Windows shell with HOME unset: home comes from USERPROFILE, and cwd is that folder.
        let root = TempDir::new("guard-userprofile");
        let cwd = root.path().join("userprofile");
        fs::create_dir_all(&cwd).expect("mkdir cwd");
        let home = osenv::pick_home(true, None, Some(cwd.clone().into_os_string()));
        assert_eq!(home.as_deref(), Some(cwd.as_path()));
        assert!(skip_project_with(&cwd, home.as_deref(), None));
        assert!(!ensure_project_settings(&cwd, home.as_deref()).expect("ensure"));
        assert!(!cwd.join(".claude").exists(), "wrote into the global home");
    }

    #[test]
    fn creates_guard() {
        let root = TempDir::new("guard-create");
        let cwd = root.path().join("cwd");
        let home = root.path().join("home");
        fs::create_dir_all(&cwd).expect("mkdir cwd");
        fs::create_dir_all(&home).expect("mkdir home");
        assert!(ensure_project_settings(&cwd, Some(&home)).expect("ensure"));

        let settings =
            fs::read_to_string(cwd.join(".claude").join("settings.json")).expect("read settings");
        assert!(
            settings.contains("\"PreToolUse\""),
            "guard hook missing:\n{settings}"
        );
        assert!(
            settings.contains("\"SessionStart\""),
            "SessionStart index hook missing:\n{settings}"
        );
        if !osenv::is_windows() {
            assert!(
                settings.contains(
                    r#"python3 \"$CLAUDE_PROJECT_DIR/.claude/hooks/main-thread-guard.py\""#
                ),
                "guard command missing:\n{settings}"
            );
            assert!(
                settings.contains(
                    r#"python3 \"$CLAUDE_PROJECT_DIR/.claude/hooks/session-context.py\""#
                ),
                "session-context command missing:\n{settings}"
            );
        }
        for name in GUARD_FILES {
            let got = fs::read(cwd.join(".claude").join("hooks").join(name)).expect("hook written");
            assert_eq!(
                got.as_slice(),
                embedded_hook(name).expect("embedded"),
                "hook {name} differs"
            );
        }
    }

    #[test]
    fn creates_claude_folders_when_missing() {
        let root = TempDir::new("guard-folders");
        let cwd = root.path().join("fresh");
        fs::create_dir_all(&cwd).expect("mkdir cwd");
        assert!(ensure_project_settings(&cwd, None).expect("ensure"));
        for d in [cwd.join(".claude"), cwd.join(".claude").join("hooks")] {
            assert!(d.is_dir(), "folder not created: {}", d.display());
        }
    }

    #[test]
    fn embedded_hooks_match_repo() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.claude/hooks");
        if !repo.is_dir() {
            eprintln!("skip: repo .claude/hooks not reachable from here");
            return;
        }
        for (name, body) in HOOKS {
            let repo_body = fs::read(repo.join(name))
                .unwrap_or_else(|e| panic!("{name}: repo copy missing: {e}"));
            assert_eq!(
                *body,
                repo_body.as_slice(),
                "{name}: embedded copy differs from .claude/hooks"
            );
        }
    }

    #[test]
    fn embedded_policy_matches_repo() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.claude/chaude/policy.md");
        if !repo.is_file() {
            eprintln!("skip: repo .claude/chaude/policy.md not reachable from here");
            return;
        }
        let repo_body = fs::read(&repo).expect("read repo policy");
        assert_eq!(
            POLICY,
            repo_body.as_slice(),
            "embedded policy differs from .claude/chaude/policy.md"
        );
    }

    #[test]
    fn merges_existing_settings() {
        let root = TempDir::new("guard-merge");
        let cwd = root.path().join("cwd");
        let home = root.path().join("home");
        let existing = cwd.join(".claude").join("settings.json");
        fs::create_dir_all(existing.parent().expect("parent")).expect("mkdir");
        fs::create_dir_all(&home).expect("mkdir home");
        const USER: &str = r#"{"model":"sonnet","hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"echo mine"}]}]}}"#;
        fs::write(&existing, USER).expect("write user settings");

        assert!(!ensure_project_settings(&cwd, Some(&home)).expect("ensure"));
        let first = fs::read_to_string(&existing).expect("read");
        assert!(
            first.contains(r#""model": "sonnet""#),
            "user key lost:\n{first}"
        );
        assert!(first.contains("echo mine"), "user hook lost:\n{first}");
        assert!(
            first.contains("Agent|Task"),
            "Agent|Task guard missing:\n{first}"
        );
        assert!(
            first.contains("main-thread-guard.py"),
            "guard missing:\n{first}"
        );
        assert!(
            first.contains("session-context.py"),
            "SessionStart index hook missing:\n{first}"
        );
        assert!(
            !ensure_project_settings(&cwd, Some(&home)).expect("ensure"),
            "second run should not create"
        );
        assert_eq!(
            fs::read_to_string(&existing).expect("read"),
            first,
            "second run changed settings"
        );
    }

    #[test]
    fn rejects_non_object_settings() {
        let root = TempDir::new("guard-bad");
        let cwd = root.path().join("cwd");
        let existing = cwd.join(".claude").join("settings.json");
        fs::create_dir_all(existing.parent().expect("parent")).expect("mkdir");
        fs::write(&existing, "[1, 2]").expect("write");
        assert!(ensure_project_settings(&cwd, None).is_err());
        assert_eq!(fs::read_to_string(&existing).expect("read"), "[1, 2]");
    }

    #[test]
    fn agents_written_and_existing_kept() {
        let root = TempDir::new("guard-agents");
        let cwd = root.path().join("cwd");
        fs::create_dir_all(&cwd).expect("mkdir cwd");
        let mine = cwd.join(".claude").join("agents").join("haiku-coder.md");
        fs::create_dir_all(mine.parent().expect("parent")).expect("mkdir");
        fs::write(&mine, "mine").expect("write");
        assert!(ensure_project_settings(&cwd, None).expect("ensure"));
        assert_eq!(fs::read_to_string(&mine).expect("read"), "mine");
        let (_, body) = AGENTS
            .iter()
            .find(|(n, _)| *n == "opus-architect.md")
            .expect("opus-architect embedded");
        let got = fs::read(cwd.join(".claude").join("agents").join("opus-architect.md"))
            .expect("opus-architect written");
        assert_eq!(got.as_slice(), *body);
    }

    #[test]
    fn tool_scripts_written_and_existing_kept() {
        let root = TempDir::new("guard-scripts");
        let cwd = root.path().join("cwd");
        let mine = cwd.join("scripts").join("squeeze-run.py");
        fs::create_dir_all(mine.parent().expect("parent")).expect("mkdir");
        fs::write(&mine, "mine").expect("write");
        assert!(ensure_project_settings(&cwd, None).expect("ensure"));
        assert_eq!(fs::read_to_string(&mine).expect("read"), "mine");
        let (_, body) = SCRIPTS
            .iter()
            .find(|(n, _)| *n == "fixed-cost-audit.py")
            .expect("fixed-cost-audit embedded");
        let got = fs::read(cwd.join("scripts").join("fixed-cost-audit.py")).expect("written");
        assert_eq!(got.as_slice(), *body);
    }

    #[test]
    fn stale_script_overwritten_on_version_change() {
        let root = TempDir::new("refresh-scripts");
        let cwd = root.path().join("cwd");
        let state = root.path().join("state");
        let script = cwd.join("scripts").join("squeeze-run.py");
        fs::create_dir_all(script.parent().expect("parent")).expect("mkdir scripts");
        fs::create_dir_all(&state).expect("mkdir state");
        fs::write(&script, "old script").expect("write");
        fs::write(state.join(VERSION_FILE), "0.12.5\n").expect("record");
        assert!(refreshed(&state, &cwd, None, "0.12.6", GUARD_HOOKS).expect("refresh"));
        let (_, body) = SCRIPTS
            .iter()
            .find(|(n, _)| *n == "squeeze-run.py")
            .expect("squeeze-run embedded");
        assert_eq!(fs::read(&script).expect("read").as_slice(), *body);
    }

    // The SessionStart group the guard writes is the repo's .claude/settings.json one (same matcher and command).
    #[test]
    fn session_start_matches_repo_settings() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.claude/settings.json");
        let Ok(text) = fs::read_to_string(&repo) else {
            eprintln!("skip: repo .claude/settings.json not reachable from here");
            return;
        };
        let repo_cfg: Value = serde_json::from_str(&text).expect("repo settings.json");
        let guard: Value = serde_json::from_str(GUARD_HOOKS).expect("guard json");
        assert_eq!(
            guard["hooks"]["SessionStart"], repo_cfg["hooks"]["SessionStart"],
            "SessionStart differs from .claude/settings.json"
        );
    }

    #[test]
    fn embedded_agents_match_repo() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.claude/agents");
        if !repo.is_dir() {
            eprintln!("skip: repo .claude/agents not reachable from here");
            return;
        }
        for (name, body) in AGENTS {
            let repo_body = fs::read(repo.join(name))
                .unwrap_or_else(|e| panic!("{name}: repo copy missing: {e}"));
            assert_eq!(
                *body,
                repo_body.as_slice(),
                "{name}: embedded copy differs from .claude/agents"
            );
        }
    }

    #[test]
    fn skips_home() {
        let root = TempDir::new("guard-home");
        let home = root.path().join("home");
        fs::create_dir_all(&home).expect("mkdir home");
        assert!(!ensure_project_settings(&home, Some(&home)).expect("ensure"));
        assert!(!home.join(".claude").exists(), "home was written");
    }

    // Guard groups of a settings text, in order (any group that runs a chaude guard script).
    fn guard_groups(text: &str) -> Vec<Value> {
        let cfg: Value = serde_json::from_str(text).expect("json");
        cfg["hooks"]["PreToolUse"]
            .as_array()
            .expect("PreToolUse")
            .iter()
            .filter(|g| is_guard_group(g))
            .cloned()
            .collect()
    }

    // User-owned keys and groups plus stale chaude guard groups (an old matcher and an old command).
    const STALE_USER: &str = r#"{
  "model": "sonnet",
  "hooks": {
    "PreToolUse": [
      {"matcher": "Bash", "hooks": [{"type": "command", "command": "echo mine"}]},
      {"matcher": "Bash", "hooks": [{"type": "command", "command": "python3 \"$CLAUDE_PROJECT_DIR/.claude/hooks/bash-py-guard.py\" --old"}]},
      {"matcher": "Agent|Task", "hooks": [{"type": "command", "command": "python3 \"$CLAUDE_PROJECT_DIR/.claude/hooks/main-thread-guard.py\" --old"}]}
    ]
  }
}"#;

    #[test]
    fn older_binary_leaves_newer_project_untouched() {
        let root = TempDir::new("refresh-downgrade");
        let cwd = root.path().join("cwd");
        let state = root.path().join("state");
        let claude = cwd.join(".claude");
        fs::create_dir_all(claude.join("hooks")).expect("mkdir hooks");
        fs::create_dir_all(&state).expect("mkdir state");
        let settings = claude.join("settings.json");
        fs::write(&settings, STALE_USER).expect("write settings");
        fs::write(
            claude.join("hooks").join("main-thread-guard.py"),
            "newer hook",
        )
        .expect("write hook");
        fs::write(claude.join(PROJECT_STAMP), "0.13.9\n").expect("stamp");

        assert!(!refreshed(&state, &cwd, None, "0.13.8", GUARD_HOOKS).expect("refresh"));
        assert_eq!(
            fs::read_to_string(&settings).expect("read"),
            STALE_USER,
            "settings downgraded"
        );
        assert_eq!(
            fs::read_to_string(claude.join("hooks").join("main-thread-guard.py")).expect("read"),
            "newer hook",
            "hook downgraded"
        );
        assert_eq!(
            fs::read_to_string(claude.join(PROJECT_STAMP)).expect("read"),
            "0.13.9\n"
        );
    }

    fn git_init(dir: &Path) {
        fs::create_dir_all(dir).expect("mkdir");
        let ok = Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .expect("git")
            .success();
        assert!(ok, "git init");
    }

    #[test]
    fn tracked_project_is_not_rewritten_and_warns() {
        let root = TempDir::new("refresh-tracked");
        let cwd = root.path().join("cwd");
        let state = root.path().join("state");
        let claude = cwd.join(".claude");
        fs::create_dir_all(claude.join("hooks")).expect("mkdir hooks");
        fs::create_dir_all(&state).expect("mkdir state");
        git_init(&cwd);
        let hook = claude.join("hooks").join("main-thread-guard.py");
        fs::write(&hook, "repo hook").expect("write hook");
        fs::write(claude.join("settings.json"), STALE_USER).expect("write settings");
        let added = Command::new("git")
            .args(["add", ".claude"])
            .current_dir(&cwd)
            .status()
            .expect("git")
            .success();
        assert!(added, "git add");

        assert!(!refreshed(&state, &cwd, None, "0.13.9", GUARD_HOOKS).expect("refresh"));
        assert_eq!(
            fs::read_to_string(&hook).expect("read"),
            "repo hook",
            "tracked hook rewritten"
        );
        assert_eq!(
            fs::read_to_string(claude.join("settings.json")).expect("read"),
            STALE_USER,
            "tracked settings rewritten"
        );
        assert!(
            !claude.join("agents").exists(),
            "tracked project got shipped agents"
        );
        assert!(
            !claude.join(PROJECT_STAMP).exists(),
            "tracked project stamped"
        );
        let notice = tracked_drift_notice(&cwd).expect("warning for tracked drift");
        assert!(notice.contains("main-thread-guard.py"), "{notice}");
        assert_eq!(notice.matches("chaude:").count(), 1, "{notice}");
    }

    #[test]
    fn untracked_project_is_rewritten_as_before() {
        let root = TempDir::new("refresh-untracked");
        let cwd = root.path().join("cwd");
        let state = root.path().join("state");
        let claude = cwd.join(".claude");
        fs::create_dir_all(claude.join("hooks")).expect("mkdir hooks");
        fs::create_dir_all(&state).expect("mkdir state");
        git_init(&cwd);
        let hook = claude.join("hooks").join("main-thread-guard.py");
        fs::write(&hook, "old hook").expect("write hook");

        assert!(refreshed(&state, &cwd, None, "0.13.9", GUARD_HOOKS).expect("refresh"));
        assert_eq!(
            fs::read(&hook).expect("read"),
            embedded_hook("main-thread-guard.py").expect("embedded"),
            "untracked hook not overwritten"
        );
        assert!(
            tracked_drift_notice(&cwd).is_none(),
            "untracked project warned"
        );
    }

    #[test]
    fn same_version_changes_nothing() {
        let root = TempDir::new("reset-same");
        let cwd = root.path().join("cwd");
        let state = root.path().join("state");
        let settings = cwd.join(".claude").join("settings.json");
        fs::create_dir_all(settings.parent().expect("parent")).expect("mkdir");
        fs::create_dir_all(&state).expect("mkdir state");
        fs::write(&settings, STALE_USER).expect("write");
        fs::write(cwd.join(".claude").join(PROJECT_STAMP), "0.11.7\n").expect("stamp");

        assert!(!refreshed(&state, &cwd, None, "0.11.7", GUARD_HOOKS).expect("refresh"));
        assert_eq!(fs::read_to_string(&settings).expect("read"), STALE_USER);
    }

    #[test]
    fn new_version_replaces_guard_and_keeps_user() {
        let root = TempDir::new("reset-new");
        let cwd = root.path().join("cwd");
        let state = root.path().join("state");
        let settings = cwd.join(".claude").join("settings.json");
        fs::create_dir_all(settings.parent().expect("parent")).expect("mkdir");
        fs::create_dir_all(&state).expect("mkdir state");
        fs::write(&settings, STALE_USER).expect("write");
        fs::write(state.join(VERSION_FILE), "0.11.6\n").expect("record");

        assert!(refreshed(&state, &cwd, None, "0.11.7", GUARD_HOOKS).expect("refresh"));
        let text = fs::read_to_string(&settings).expect("read");
        let cfg: Value = serde_json::from_str(&text).expect("json");
        assert_eq!(cfg["model"], "sonnet", "user key lost:\n{text}");
        assert!(text.contains("echo mine"), "user hook lost:\n{text}");
        assert!(!text.contains("--old"), "stale guard kept:\n{text}");
        assert_eq!(
            guard_groups(&text),
            guard_groups(GUARD_HOOKS),
            "guard not regenerated:\n{text}"
        );
        let guard: Value = serde_json::from_str(GUARD_HOOKS).expect("guard json");
        assert_eq!(
            cfg["hooks"]["SessionStart"], guard["hooks"]["SessionStart"],
            "SessionStart not added:\n{text}"
        );
        let pre = cfg["hooks"]["PreToolUse"].as_array().expect("PreToolUse");
        assert_eq!(
            pre[0]["hooks"][0]["command"], "echo mine",
            "user group moved:\n{text}"
        );
        assert_eq!(
            fs::read_to_string(state.join(VERSION_FILE))
                .expect("record")
                .trim(),
            "0.11.7"
        );
    }

    #[test]
    fn no_record_counts_as_changed() {
        let root = TempDir::new("reset-none");
        let cwd = root.path().join("cwd");
        let state = root.path().join("state");
        let settings = cwd.join(".claude").join("settings.json");
        fs::create_dir_all(settings.parent().expect("parent")).expect("mkdir");
        fs::write(&settings, STALE_USER).expect("write");

        assert!(refreshed(&state, &cwd, None, "0.11.7", GUARD_HOOKS).expect("refresh"));
        let text = fs::read_to_string(&settings).expect("read");
        assert!(!text.contains("--old"), "stale guard kept:\n{text}");
        assert_eq!(guard_groups(&text), guard_groups(GUARD_HOOKS));
        assert!(state.join(VERSION_FILE).is_file(), "version not recorded");
    }

    #[test]
    fn windows_python_pick_is_regenerated() {
        let root = TempDir::new("reset-win");
        let cwd = root.path().join("cwd");
        let state = root.path().join("state");
        let settings = cwd.join(".claude").join("settings.json");
        fs::create_dir_all(settings.parent().expect("parent")).expect("mkdir");
        fs::write(&settings, STALE_USER).expect("write");
        let win = windows(GUARD_HOOKS.as_bytes(), "py -3").expect("convert");

        assert!(refreshed(&state, &cwd, None, "0.11.7", &win).expect("refresh"));
        let text = fs::read_to_string(&settings).expect("read");
        assert_eq!(
            guard_groups(&text),
            guard_groups(&win),
            "windows guard not written:\n{text}"
        );
        assert!(text.contains("\"-3\""), "py -3 pick missing:\n{text}");
    }

    #[test]
    fn home_is_recorded_but_not_reset() {
        let root = TempDir::new("reset-home");
        let home = root.path().join("home");
        let state = root.path().join("state");
        fs::create_dir_all(&home).expect("mkdir home");

        assert!(!refreshed(&state, &home, Some(&home), "0.11.7", GUARD_HOOKS).expect("refresh"));
        assert!(!home.join(".claude").exists(), "home was reset");
        assert!(state.join(VERSION_FILE).is_file(), "version not recorded");
    }

    #[test]
    fn stale_shipped_files_overwritten_on_version_change() {
        let root = TempDir::new("refresh-files");
        let cwd = root.path().join("cwd");
        let state = root.path().join("state");
        let claude = cwd.join(".claude");
        fs::create_dir_all(claude.join("hooks")).expect("mkdir hooks");
        fs::create_dir_all(claude.join("agents")).expect("mkdir agents");
        fs::create_dir_all(&state).expect("mkdir state");
        fs::write(
            claude.join("hooks").join("main-thread-guard.py"),
            "old hook",
        )
        .expect("write");
        fs::write(claude.join("agents").join("haiku-coder.md"), "old agent").expect("write");
        fs::write(state.join(VERSION_FILE), "0.11.6\n").expect("record");

        assert!(refreshed(&state, &cwd, None, "0.11.7", GUARD_HOOKS).expect("refresh"));
        assert_eq!(
            fs::read(claude.join("hooks").join("main-thread-guard.py")).expect("read"),
            embedded_hook("main-thread-guard.py").expect("embedded"),
            "stale hook not overwritten"
        );
        let (_, agent) = AGENTS
            .iter()
            .find(|(n, _)| *n == "haiku-coder.md")
            .expect("haiku-coder embedded");
        assert_eq!(
            fs::read(claude.join("agents").join("haiku-coder.md")).expect("read"),
            *agent,
            "stale agent not overwritten"
        );
    }

    #[test]
    fn user_extra_files_kept_on_version_change() {
        let root = TempDir::new("refresh-extra");
        let cwd = root.path().join("cwd");
        let state = root.path().join("state");
        let claude = cwd.join(".claude");
        fs::create_dir_all(claude.join("hooks")).expect("mkdir hooks");
        fs::create_dir_all(claude.join("agents")).expect("mkdir agents");
        fs::create_dir_all(&state).expect("mkdir state");
        let my_hook = claude.join("hooks").join("my-hook.py");
        let my_agent = claude.join("agents").join("mine.md");
        fs::write(&my_hook, "mine").expect("write");
        fs::write(&my_agent, "mine").expect("write");
        fs::write(state.join(VERSION_FILE), "0.11.6\n").expect("record");

        assert!(refreshed(&state, &cwd, None, "0.11.7", GUARD_HOOKS).expect("refresh"));
        assert_eq!(fs::read_to_string(&my_hook).expect("read"), "mine");
        assert_eq!(fs::read_to_string(&my_agent).expect("read"), "mine");
    }

    #[test]
    fn same_version_keeps_modified_shipped_file() {
        let root = TempDir::new("refresh-same");
        let cwd = root.path().join("cwd");
        let state = root.path().join("state");
        let agent = cwd.join(".claude").join("agents").join("haiku-coder.md");
        fs::create_dir_all(agent.parent().expect("parent")).expect("mkdir");
        fs::create_dir_all(&state).expect("mkdir state");
        fs::write(&agent, "edited").expect("write");
        fs::write(cwd.join(".claude").join(PROJECT_STAMP), "0.11.7\n").expect("stamp");

        assert!(!refreshed(&state, &cwd, None, "0.11.7", GUARD_HOOKS).expect("refresh"));
        assert_eq!(fs::read_to_string(&agent).expect("read"), "edited");
    }

    #[test]
    fn home_shipped_files_not_refreshed() {
        let root = TempDir::new("refresh-home-files");
        let home = root.path().join("home");
        let state = root.path().join("state");
        let agent = home.join(".claude").join("agents").join("haiku-coder.md");
        fs::create_dir_all(agent.parent().expect("parent")).expect("mkdir");

        fs::write(&agent, "old agent").expect("write");
        assert!(!refreshed(&state, &home, Some(&home), "0.11.7", GUARD_HOOKS).expect("refresh"));
        assert_eq!(fs::read_to_string(&agent).expect("read"), "old agent");
    }

    // A project as an older chaude left it: settings.json, one stale agent, and the older stamp.
    fn stale_project(cwd: &Path) {
        let claude = cwd.join(".claude");
        fs::create_dir_all(claude.join("agents")).expect("mkdir agents");
        fs::write(claude.join("settings.json"), STALE_USER).expect("write settings");
        fs::write(claude.join("agents").join("haiku-coder.md"), "old agent").expect("write agent");
        fs::write(claude.join(PROJECT_STAMP), "0.12.9\n").expect("stamp");
    }

    #[test]
    fn two_projects_both_refresh_and_announce() {
        let root = TempDir::new("refresh-two");
        let state = root.path().join("state");
        let a = root.path().join("a");
        let b = root.path().join("b");
        stale_project(&a);
        stale_project(&b);

        let notice_a = refresh_notice_at(&state, &a, None, "0.12.10", GUARD_HOOKS).expect("a");
        let notice_b = refresh_notice_at(&state, &b, None, "0.12.10", GUARD_HOOKS).expect("b");
        let counts = format!("{} hooks, {} agents", GUARD_FILES.len(), AGENTS.len());
        for notice in [&notice_a, &notice_b] {
            let text = notice.as_deref().expect("project refreshed");
            assert!(text.starts_with("hooks updated to 0.12.10: "), "{text}");
            assert!(text.contains(&counts), "{text}");
        }
        let (_, agent) = AGENTS
            .iter()
            .find(|(n, _)| *n == "haiku-coder.md")
            .expect("haiku-coder embedded");
        assert_eq!(
            fs::read(b.join(".claude").join("agents").join("haiku-coder.md")).expect("read"),
            *agent,
            "second project not refreshed"
        );
    }

    #[test]
    fn second_launch_announces_nothing() {
        let root = TempDir::new("refresh-again");
        let state = root.path().join("state");
        let a = root.path().join("a");
        let b = root.path().join("b");
        stale_project(&a);
        stale_project(&b);
        refresh_notice_at(&state, &a, None, "0.12.10", GUARD_HOOKS).expect("a");
        refresh_notice_at(&state, &b, None, "0.12.10", GUARD_HOOKS).expect("b");

        assert_eq!(
            refresh_notice_at(&state, &a, None, "0.12.10", GUARD_HOOKS).expect("a again"),
            None
        );
        assert_eq!(
            refresh_notice_at(&state, &b, None, "0.12.10", GUARD_HOOKS).expect("b again"),
            None
        );
    }

    #[test]
    fn fresh_project_is_set_up_without_notice() {
        let root = TempDir::new("refresh-fresh");
        let cwd = root.path().join("cwd");
        let state = root.path().join("state");
        fs::create_dir_all(&cwd).expect("mkdir cwd");

        assert_eq!(
            refresh_notice_at(&state, &cwd, None, "0.12.10", GUARD_HOOKS).expect("fresh"),
            None
        );
        assert!(
            cwd.join(".claude")
                .join("agents")
                .join("haiku-coder.md")
                .is_file()
        );
        assert!(cwd.join(".claude").join(PROJECT_STAMP).is_file());
    }

    #[test]
    fn notice_counts_and_names_changed_files() {
        let claude = Path::new("/p/.claude");
        let changed = vec![
            claude.join("hooks").join("_lean.py"),
            claude.join("hooks").join("a.py"),
            claude.join("agents").join("x.md"),
            claude.join("agents").join("y.md"),
            claude.join("settings.json"),
        ];
        assert_eq!(
            refresh_notice("0.12.10", &changed).as_deref(),
            Some(
                "hooks updated to 0.12.10: 2 hooks, 2 agents, settings.json (_lean.py, a.py, x.md, …)"
            )
        );
        assert_eq!(refresh_notice("0.12.10", &[]), None);
    }

    #[test]
    fn hook_python_order() {
        let cases: [(&[&str], &str); 5] = [
            (&["python3", "python", "py"], "py -3"),
            (&["python3", "python"], "python"),
            (&["python3"], "python"),
            (&["py"], "py -3"),
            (&[], "python"),
        ];
        for (have, want) in cases {
            let root = TempDir::new("hook-python");
            for name in have {
                let p = root.path().join(name);
                fs::write(&p, "#!/bin/sh\n").expect("write fake interpreter");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).expect("chmod");
                }
            }
            let dirs = [root.path().to_path_buf()];
            assert_eq!(hook_python_in(&dirs), want, "have {have:?}");
        }
    }

    #[test]
    fn windows_guard_has_no_python3() {
        let root = TempDir::new("win-guard");
        let stub = root.path().join("python3");
        fs::write(&stub, "").expect("write python3 stub");
        let dirs = [root.path().to_path_buf()];
        let py = hook_python_in(&dirs);
        let text = windows(GUARD_HOOKS.as_bytes(), py).expect("convert");
        assert!(
            !text.contains("python3"),
            "python3 left in windows guard:\n{text}"
        );
        let v: Value = serde_json::from_str(&text).expect("valid json");
        let h = &v["hooks"]["PreToolUse"][0]["hooks"][0];
        assert_eq!(h["command"], "python", "only the python3 stub is on PATH");
    }

    /// Runs the embedded bash-py-guard.py on one Bash command; true when it denies.
    fn bash_guard_denies(hook: &Path, command: &str) -> bool {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let input = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": command}})
            .to_string();
        let mut child = Command::new("python3")
            .env("CHAUDE", "1")
            .arg("-I")
            .arg(hook)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("python3 runs");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(input.as_bytes())
            .expect("write stdin");
        let out = child.wait_with_output().expect("hook exits");
        assert!(out.status.success(), "hook failed on {command:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        if text.trim().is_empty() {
            return false;
        }
        assert!(
            text.contains(r#""permissionDecision": "deny""#)
                && (text.contains("Edit files with the Edit/Write tools, not Python.")
                    || text.contains("Unbounded wait loop denied")),
            "unexpected hook output for {command:?}: {text}"
        );
        true
    }

    #[test]
    fn bash_py_guard_samples() {
        let root = TempDir::new("bash-py-guard");
        let hook = root.path().join("bash-py-guard.py");
        fs::write(&hook, embedded_hook("bash-py-guard.py").expect("embedded")).expect("write hook");
        // bash-py-guard imports _lean (is_chaude) like every hook; a shipped project always has it next to the hook.
        fs::write(
            root.path().join("_lean.py"),
            embedded_hook("_lean.py").expect("embedded"),
        )
        .expect("write _lean");
        let deny = [
            "python3 -I - <<'EOF'\nimport json\np = 'a.md'\ns = open(p).read()\nopen(p, 'w').write(s.replace('a', 'b'))\nEOF",
            "python3 -c \"from pathlib import Path; Path('a.md').write_text('x')\"",
            "python3 -c \"import os; os.replace('a.tmp', 'a.md')\"",
            "node -e \"const fs = require('fs'); fs.writeFileSync('a.md', 'x')\"",
            "cat <<'EOF' | python3 -\nopen('a.md', 'w').write('x')\nEOF",
            "until [ -s /tmp/x ]; do sleep 1; done",
            "while true; do sleep 1; done",
        ];
        let allow = [
            "python3 -c \"print(1)\"",
            "python3 -m pytest -q tests/",
            "python3 -I - <<'EOF'\nprint(open('a.json').read())\nEOF",
            "node -e \"console.log(1)\"",
            // heredoc bodies of other commands are data, not code
            "cat <<'EOF' > notes/draft.md\nopen('a.md', 'w').write('x')\nEOF\npython3 -c \"print(1)\"",
            "cat <<EOF > a.md\nPath(p).write_text('x')\nEOF",
            "perl -e 'alarm shift; exec @ARGV' 60 sh -c 'until [ -s /tmp/x ]; do sleep 1; done'",
            "for f in *.md; do echo $f; done",
            "while read l; do echo $l; done < file",
            "i=0; while [ $i -lt 10 ]; do i=$((i+1)); done",
        ];
        for cmd in deny {
            assert!(bash_guard_denies(&hook, cmd), "should deny: {cmd:?}");
        }
        for cmd in allow {
            assert!(!bash_guard_denies(&hook, cmd), "should allow: {cmd:?}");
        }
    }

    /// Runs the embedded main-thread-guard.py on one tool call (JSON text) and returns its stdout.
    fn main_guard_output(root: &Path, payload: &str) -> String {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let hooks = root.join(".claude").join("hooks");
        fs::create_dir_all(&hooks).expect("mkdir hooks");
        for name in ["main-thread-guard.py", "_lean.py"] {
            fs::write(hooks.join(name), embedded_hook(name).expect("embedded"))
                .expect("write hook");
        }
        let mut child = Command::new("python3")
            .env("CHAUDE", "1")
            .arg("-I")
            .arg(hooks.join("main-thread-guard.py"))
            .env("CLAUDE_PROJECT_DIR", root)
            .env_remove("CLAUDE_LEAN")
            .env_remove("CLAUDE_ALLOW_MAIN_TOOLS")
            .env_remove("CHAUDE_ORCH")
            .env_remove("CHAUDE_RESIDENT")
            .env_remove("CHAUDE_LANG")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("python3 runs");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(payload.as_bytes())
            .expect("write stdin");
        let out = child.wait_with_output().expect("hook exits");
        assert!(out.status.success(), "hook failed on {payload}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn main_guard_powershell_main_denied_subagent_allowed() {
        let root = TempDir::new("main-guard-powershell");
        let main = serde_json::json!({"tool_name": "PowerShell", "tool_input": {"command": "Get-ChildItem"}})
            .to_string();
        let out = main_guard_output(root.path(), &main);
        assert!(
            out.contains(r#""permissionDecision": "deny""#)
                && out.contains("Main session blocks ALL of Read/Write/Edit/Bash/Grep/Glob/Web* (this is PowerShell)"),
            "main PowerShell not denied: {out}"
        );
        let sub = serde_json::json!({
            "tool_name": "PowerShell",
            "tool_input": {"command": "Get-ChildItem"},
            "agent_id": "a1",
            "agent_type": "haiku-coder"
        })
        .to_string();
        let out = main_guard_output(root.path(), &sub);
        assert!(
            out.trim().is_empty(),
            "subagent PowerShell not allowed: {out}"
        );
    }

    #[test]
    fn prune_drops_missing_project_hooks_in_every_event() {
        let root = TempDir::new("prune-hooks");
        let cwd = root.path();
        let hooks = cwd.join(".claude").join("hooks");
        fs::create_dir_all(&hooks).expect("mkdir hooks");
        fs::write(hooks.join("present-custom.py"), "x").expect("write present");
        let cmd = |n: &str| format!("python3 \"$CLAUDE_PROJECT_DIR/.claude/hooks/{n}\"");
        let cfg = serde_json::json!({
            "theme": "dark",
            "hooks": {
                "PreToolUse": [
                    {"matcher": "Bash", "hooks": [
                        {"type": "command", "command": cmd("gone-custom.py")},
                        {"type": "command", "command": cmd("main-thread-guard.py")}
                    ]},
                    {"matcher": "Edit", "hooks": [
                        {"type": "command", "command": cmd("gone-custom.py")}
                    ]}
                ],
                "Stop": [
                    {"hooks": [{"type": "command", "command": cmd("present-custom.py")}]}
                ],
                "SessionEnd": [
                    {"hooks": [{"type": "command", "command": "echo not-a-project-hook"}]}
                ]
            }
        });
        let settings = cwd.join(".claude").join("settings.json");
        fs::write(&settings, cfg.to_string()).expect("write settings");

        assert!(prune_missing_hooks(&settings, cwd).expect("prune"));
        let out: Value = serde_json::from_slice(&fs::read(&settings).expect("read")).expect("json");
        assert_eq!(out["theme"], "dark");
        let pre = out["hooks"]["PreToolUse"].as_array().expect("pre");
        assert_eq!(pre.len(), 1, "empty Edit group dropped: {out}");
        assert_eq!(pre[0]["hooks"].as_array().expect("hooks").len(), 1);
        assert!(
            pre[0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .contains("main-thread-guard.py")
        );
        assert_eq!(
            out["hooks"]["Stop"][0]["hooks"][0]["command"],
            cmd("present-custom.py")
        );
        assert_eq!(
            out["hooks"]["SessionEnd"][0]["hooks"][0]["command"],
            "echo not-a-project-hook"
        );
        assert!(!prune_missing_hooks(&settings, cwd).expect("second prune"));
    }

    #[test]
    fn prune_ignores_missing_and_invalid_settings() {
        let root = TempDir::new("prune-absent");
        let cwd = root.path();
        assert!(!prune_missing_hooks(&cwd.join("none.json"), cwd).expect("missing"));
        let bad = cwd.join("bad.json");
        fs::write(&bad, "{not json").expect("write bad");
        assert!(!prune_missing_hooks(&bad, cwd).expect("invalid"));
        assert_eq!(fs::read_to_string(&bad).expect("read"), "{not json");
    }

    #[test]
    fn referenced_hook_name_forms() {
        assert_eq!(
            referenced_project_hook("python3 \"$CLAUDE_PROJECT_DIR/.claude/hooks/a-b.py\"")
                .as_deref(),
            Some("a-b.py")
        );
        assert_eq!(
            referenced_project_hook("${CLAUDE_PROJECT_DIR}/.claude/hooks/x.py --flag").as_deref(),
            Some("x.py")
        );
        assert_eq!(referenced_project_hook("python3 scripts/x.py"), None);
        assert_eq!(
            referenced_project_hook("$CLAUDE_PROJECT_DIR/.claude/hooks/sub/x.py"),
            None
        );
    }

    #[test]
    fn update_refresh_keeps_custom_agent_files() {
        let root = TempDir::new("agent-update-keep");
        let cwd = root.path().join("cwd");
        let agents = cwd.join(".claude").join("agents");
        fs::create_dir_all(&agents).expect("mkdir");
        fs::write(agents.join("haiku-scout.md"), "old builtin").expect("write");
        fs::write(agents.join("sonnet-mine.md"), "my custom").expect("write");
        overwrite_shipped(&cwd).expect("refresh");
        assert_eq!(
            fs::read_to_string(agents.join("sonnet-mine.md")).expect("read"),
            "my custom"
        );
        let scout = AGENTS
            .iter()
            .find(|(n, _)| *n == "haiku-scout.md")
            .expect("scout")
            .1;
        assert_eq!(
            fs::read(agents.join("haiku-scout.md")).expect("read"),
            scout
        );
    }

    #[test]
    fn install_does_not_copy_legacy_global_agents() {
        let root = TempDir::new("agent-install-global");
        let cwd = root.path().join("cwd");
        let home = root.path().join("home");
        let gdir = home.join(".config").join("chaude").join("agents");
        fs::create_dir_all(&cwd).expect("mkdir cwd");
        fs::create_dir_all(&gdir).expect("mkdir global");
        fs::write(gdir.join("opus-plan.md"), "legacy plan").expect("write");
        fs::write(gdir.join("haiku-scout.md"), "not a custom file").expect("write");
        let agents = cwd.join(".claude").join("agents");
        fs::create_dir_all(&agents).expect("mkdir agents");
        fs::write(agents.join("sonnet-tone.md"), "project copy").expect("write");
        ensure_project_settings(&cwd, Some(&home)).expect("ensure");
        assert!(
            !agents.join("opus-plan.md").exists(),
            "legacy global agents are not copied into projects"
        );
        assert_eq!(
            fs::read_to_string(agents.join("sonnet-tone.md")).expect("read"),
            "project copy"
        );
        let scout = AGENTS
            .iter()
            .find(|(n, _)| *n == "haiku-scout.md")
            .expect("scout")
            .1;
        assert_eq!(
            fs::read(agents.join("haiku-scout.md")).expect("read"),
            scout
        );
    }

    #[test]
    fn session_hook_lists_the_same_builtin_agents() {
        let hook = include_str!("hooks/session-context.py");
        let start = hook
            .find("SHIPPED_AGENTS = (")
            .expect("SHIPPED_AGENTS in hook");
        let end = start + hook[start..].find("\n)").expect("close of SHIPPED_AGENTS");
        let block = &hook[start..end];
        for (name, _) in AGENTS {
            assert!(
                block.contains(&format!("\"{name}\"")),
                "hook SHIPPED_AGENTS lacks {name}"
            );
        }
        assert_eq!(
            block.matches(".md\"").count(),
            AGENTS.len(),
            "hook lists a name AGENTS lacks"
        );
    }
}
