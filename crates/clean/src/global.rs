//! `chaude clean --global`: removes what chaude put into the global Claude config dir (CLAUDE_CONFIG_DIR when set, else
//! <home>/.claude). It removes the shipped hooks and agents (byte-identical copies only), chaude/policy.md when it matches
//! the shipped policy byte for byte, and the chaude hook groups in settings.json (other keys kept). Removed files are
//! moved to <dir>/chaude-clean-archive/<stamp>/, never deleted; settings.json is copied to <dir>/settings.json.<stamp>.bak
//! before it changes. Dry-run unless --yes.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chaude_core::settings::project::{AGENTS, POLICY, embedded_hook, global_claude_dir};
use serde_json::{Map, Value};

use super::{PKG_FILES, parent_of, pkg_hook_names, stamp, strip_hooks, write_file};

/// Archive folder under the Claude dir; removed files are moved here, never deleted.
pub const ARCHIVE_DIR: &str = "chaude-clean-archive";
const SETTINGS: &str = "settings.json";

/// The shipped bytes for a slash path relative to the Claude dir ("hooks/x.py", "agents/x.md", "chaude/policy.md"),
/// or None when chaude does not ship it there (skills are project-only and never touched here).
fn shipped(rel: &str) -> Option<&'static [u8]> {
    if rel == "chaude/policy.md" {
        return Some(POLICY);
    }
    if let Some(name) = rel.strip_prefix("hooks/") {
        return embedded_hook(name);
    }
    let name = rel.strip_prefix("agents/")?;
    AGENTS.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
}

/// The settings.json change: the original bytes (backup source), the rewritten text, and the chaude hook entries removed.
#[derive(Debug)]
struct SettingsChange {
    orig: Vec<u8>,
    new: Vec<u8>,
    hooks: usize,
}

/// What `chaude clean --global` would change in one Claude config dir. Nothing is written until apply.
#[derive(Debug, Default)]
pub struct GlobalPlan {
    pub dir: PathBuf,
    /// Slash paths relative to dir: shipped copies that are byte-identical, to be moved to the archive.
    remove: Vec<String>,
    /// Slash paths relative to dir that exist but differ from the shipped copy: left alone.
    kept: Vec<String>,
    settings: Option<SettingsChange>,
}

/// What apply wrote: the archive folder (None when no file moved), the settings backup (None when settings is unchanged).
#[derive(Debug)]
pub struct Applied {
    pub archive: Option<PathBuf>,
    pub backup: Option<PathBuf>,
    pub moved: usize,
}

fn not_json(path: &Path, why: &str) -> io::Error {
    io::Error::other(format!(
        "{} is not valid JSON ({why}); fix it by hand first (nothing changed)",
        path.display()
    ))
}

/// Decides every change in the Claude config dir. It fails (and changes nothing) when settings.json is not a JSON object.
pub fn plan(dir: &Path) -> io::Result<GlobalPlan> {
    let mut p = GlobalPlan {
        dir: dir.to_path_buf(),
        ..GlobalPlan::default()
    };
    for rel in PKG_FILES.iter().filter_map(|r| r.strip_prefix(".claude/")) {
        let Some(want) = shipped(rel) else {
            continue;
        };
        let full = dir.join(rel);
        let Ok(st) = fs::metadata(&full) else {
            continue;
        };
        if st.is_dir() {
            continue;
        }
        if fs::read(&full)? == want {
            p.remove.push(rel.to_string());
        } else {
            p.kept.push(rel.to_string());
        }
    }
    // A hook the user edited keeps its settings entry, the same rule as the project clean.
    let mut names = pkg_hook_names();
    for k in &p.kept {
        if let Some(name) = k.strip_prefix("hooks/") {
            names.remove(name);
        }
    }
    let path = dir.join(SETTINGS);
    let b = match fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(p),
        Err(e) => return Err(e),
    };
    if !b.trim_ascii().is_empty() {
        let mut m: Map<String, Value> = match serde_json::from_slice::<Value>(&b) {
            Ok(Value::Object(o)) => o,
            Ok(_) => return Err(not_json(&path, "expected a JSON object")),
            Err(e) => return Err(not_json(&path, &e.to_string())),
        };
        let hooks = strip_hooks(&mut m, &names);
        if hooks > 0 {
            let mut text =
                serde_json::to_string_pretty(&Value::Object(m)).map_err(io::Error::other)?;
            text.push('\n');
            p.settings = Some(SettingsChange {
                orig: b,
                new: text.into_bytes(),
                hooks,
            });
        }
    }
    Ok(p)
}

impl GlobalPlan {
    /// Hook and agent files that were not removed (slash paths relative to the Claude dir).
    pub fn kept(&self) -> &[String] {
        &self.kept
    }

    /// One line per planned change, with full paths.
    pub fn lines(&self) -> Vec<String> {
        let mut ls: Vec<String> = self
            .remove
            .iter()
            .map(|rel| format!("remove  {}", self.dir.join(rel).display()))
            .collect();
        if let Some(s) = &self.settings {
            ls.push(format!(
                "settings {}: {} chaude hook entries removed (other keys kept; backed up first)",
                self.dir.join(SETTINGS).display(),
                s.hooks
            ));
        }
        ls
    }

    /// Moves the removed files into <dir>/chaude-clean-archive/<stamp>/ and rewrites settings.json after copying its
    /// original to <dir>/settings.json.<stamp>.bak. Existing archive or backup targets are an error, never overwritten.
    pub fn apply(&self, now: SystemTime) -> io::Result<Applied> {
        let st = stamp(now);
        let archive = self.dir.join(ARCHIVE_DIR).join(&st);
        let backup = self.dir.join(format!("{SETTINGS}.{st}.bak"));
        for rel in &self.remove {
            let to = archive.join(rel);
            if to.exists() {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    format!("archive target exists: {}", to.display()),
                ));
            }
        }
        if self.settings.is_some() && backup.exists() {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                format!("backup exists: {}", backup.display()),
            ));
        }
        if let Some(s) = &self.settings {
            write_file(&backup, &s.orig)?;
        }
        for rel in &self.remove {
            let to = archive.join(rel);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::rename(self.dir.join(rel), &to)?;
            prune_empty(&self.dir, rel);
        }
        if let Some(s) = &self.settings {
            write_file(&self.dir.join(SETTINGS), &s.new)?;
        }
        Ok(Applied {
            archive: (!self.remove.is_empty()).then_some(archive),
            backup: self.settings.as_ref().map(|_| backup),
            moved: self.remove.len(),
        })
    }
}

/// Removes the empty folders above rel, up to (not including) root.
fn prune_empty(root: &Path, rel: &str) {
    let mut r = parent_of(rel);
    while r != "." {
        let _ = fs::remove_dir(root.join(r));
        r = parent_of(r);
    }
}

/// The global Claude config dir for this process: CLAUDE_CONFIG_DIR when set, else <home>/.claude (osenv home).
pub fn claude_dir() -> Option<PathBuf> {
    global_claude_dir(std::env::var("CLAUDE_CONFIG_DIR").ok().as_deref(), None)
}

/// `chaude clean --global` for the Claude config dir `dir`: lists the plan, and applies it when `yes`.
pub fn run(dir: &Path, yes: bool, now: SystemTime) -> i32 {
    if !dir.is_dir() {
        println!(
            "nothing to remove: no Claude config dir at {}",
            dir.display()
        );
        return 0;
    }
    let plan = match plan(dir) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("clean: {e}");
            return 1;
        }
    };
    for k in plan.kept() {
        println!(
            "keep    {} (differs from the shipped copy, or no shipped copy)",
            dir.join(k).display()
        );
    }
    let lines = plan.lines();
    if lines.is_empty() {
        println!("nothing to remove: no chaude files in {}", dir.display());
        return 0;
    }
    for l in &lines {
        println!("{l}");
    }
    if !yes {
        println!(
            "dry-run: {} targets listed, nothing changed. Run with --yes to move them to {ARCHIVE_DIR}/<time>/ (settings.json is backed up first)",
            lines.len()
        );
        return 0;
    }
    match plan.apply(now) {
        Ok(a) => {
            if let Some(p) = &a.archive {
                println!("archive {} ({} files)", p.display(), a.moved);
            }
            if let Some(b) = &a.backup {
                println!("backup  {}", b.display());
            }
            println!("done    {} targets applied", lines.len());
            0
        }
        Err(e) => {
            eprintln!("clean: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    /// 2026-11-01 09:30:00 UTC (same instant as the project clean tests).
    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_793_525_400)
    }

    /// A fresh scratch root; the Claude dir inside it is named .claude so hook commands match the real layout.
    fn scratch(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let root = std::env::temp_dir().join(format!(
            "chaude-clean-global-{name}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    /// Every shipped hook, agent and the policy, a user hook, and settings.json with a chaude group and a user group.
    fn install(dir: &Path) -> Vec<u8> {
        for rel in PKG_FILES.iter().filter_map(|r| r.strip_prefix(".claude/")) {
            if let Some(b) = shipped(rel) {
                write_file(&dir.join(rel), b).unwrap();
            }
        }
        write_file(&dir.join("hooks").join("user.py"), b"print('mine')\n").unwrap();
        let ledger = dir.join("hooks").join("ledger.py");
        let settings = serde_json::json!({
            "model": "opus",
            "hooks": {"PreToolUse": [
                {"matcher": "Bash", "hooks": [{"type": "command",
                    "command": format!("python3 \"{}\"", ledger.display())}]},
                {"matcher": "Bash", "hooks": [{"type": "command", "command": "echo user"}]}
            ]}
        });
        let bytes = serde_json::to_vec_pretty(&settings).unwrap();
        write_file(&dir.join(SETTINGS), &bytes).unwrap();
        bytes
    }

    /// Every file under dir with its bytes, sorted, for before/after comparison.
    fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(d: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            let Ok(rd) = fs::read_dir(d) else {
                return;
            };
            for e in rd {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(&p, out);
                } else {
                    out.push((p.clone(), fs::read(&p).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, &mut out);
        out.sort();
        out
    }

    #[test]
    fn dry_run_changes_nothing() {
        let root = scratch("dry");
        let dir = root.join(".claude");
        install(&dir);
        let before = snapshot(&dir);
        assert_eq!(run(&dir, false, now()), 0);
        assert_eq!(snapshot(&dir), before, "dry-run must not change any file");
        assert!(!dir.join(ARCHIVE_DIR).exists());
        let lines = plan(&dir).unwrap().lines();
        assert!(
            lines.iter().any(|l| l.starts_with("settings ")),
            "{lines:?}"
        );
        assert!(lines.iter().any(|l| l.contains("_lean.py")), "{lines:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn edited_policy_and_hook_are_kept() {
        let root = scratch("kept");
        let dir = root.join(".claude");
        install(&dir);
        write_file(&dir.join("chaude").join("policy.md"), b"my own policy\n").unwrap();
        write_file(&dir.join("hooks").join("ledger.py"), b"edited\n").unwrap();
        assert_eq!(run(&dir, true, now()), 0);
        assert_eq!(
            fs::read(dir.join("chaude").join("policy.md")).unwrap(),
            b"my own policy\n"
        );
        assert_eq!(
            fs::read(dir.join("hooks").join("ledger.py")).unwrap(),
            b"edited\n"
        );
        assert!(!dir.join("hooks").join("_lean.py").exists());
        // The edited hook keeps its settings entry.
        let s: Value = serde_json::from_slice(&fs::read(dir.join(SETTINGS)).unwrap()).unwrap();
        assert_eq!(s["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn settings_other_keys_and_user_hooks_survive() {
        let root = scratch("keys");
        let dir = root.join(".claude");
        install(&dir);
        assert_eq!(run(&dir, true, now()), 0);
        let s: Value = serde_json::from_slice(&fs::read(dir.join(SETTINGS)).unwrap()).unwrap();
        assert_eq!(s["model"], "opus");
        let groups = s["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(groups.len(), 1, "{groups:?}");
        assert_eq!(groups[0]["hooks"][0]["command"], "echo user");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn backup_created_before_settings_change() {
        let root = scratch("backup");
        let dir = root.join(".claude");
        let original = install(&dir);
        assert_eq!(run(&dir, true, now()), 0);
        let backup = dir.join(format!("{SETTINGS}.{}.bak", stamp(now())));
        assert_eq!(fs::read(&backup).unwrap(), original);
        assert_ne!(fs::read(dir.join(SETTINGS)).unwrap(), original);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn removed_files_are_archived_not_deleted() {
        let root = scratch("archive");
        let dir = root.join(".claude");
        install(&dir);
        assert_eq!(run(&dir, true, now()), 0);
        assert!(!dir.join("hooks").join("_lean.py").exists());
        let archived = dir
            .join(ARCHIVE_DIR)
            .join(stamp(now()))
            .join("hooks")
            .join("_lean.py");
        assert_eq!(
            fs::read(&archived).unwrap(),
            shipped("hooks/_lean.py").unwrap()
        );
        // Files that are not chaude's stay where they are.
        assert!(dir.join("hooks").join("user.py").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn claude_config_dir_is_honored() {
        let root = scratch("cfg");
        let home = root.join("home");
        let cfg = root.join("cfg");
        assert_eq!(
            global_claude_dir(Some(cfg.to_str().unwrap()), Some(&home)),
            Some(cfg.clone())
        );
        assert_eq!(
            global_claude_dir(Some(""), Some(&home)),
            Some(home.join(".claude"))
        );
        install(&cfg);
        install(&home.join(".claude"));
        let home_before = snapshot(&home.join(".claude"));
        assert_eq!(run(&cfg, true, now()), 0);
        assert!(cfg.join(ARCHIVE_DIR).exists());
        assert_eq!(snapshot(&home.join(".claude")), home_before);
        let _ = fs::remove_dir_all(&root);
    }
}
