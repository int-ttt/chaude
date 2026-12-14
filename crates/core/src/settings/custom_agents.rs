//! Custom agents: `.claude/agents/*.md` files whose name is not a chaude builtin (project.rs AGENTS). Two scopes:
//! project (`<cwd>/.claude/agents`, local: git hides it through .git/info/exclude until `agent share`) and user
//! (`~/.claude/agents`, Claude Code's own user level, never in a repo). `agent migrate` moves the old
//! `~/.config/chaude/agents` files to the user scope. Updates and clean only touch the builtin names.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::chaude_settings;
use super::project::AGENTS;

const AGENT_USAGE: &str = "usage: chaude agent new <name> [--model haiku|sonnet|opus] [--tools LIST] [--scope project|user]
       chaude agent list
       chaude agent share <name>
       chaude agent migrate
  new      writes <name>.md. project (default): .claude/agents here, hidden from git. user: ~/.claude/agents
           the name must start with its model prefix (haiku-, sonnet-, opus-); without --model the prefix picks it
           --tools LIST  comma-separated tool names (default: Read, Grep, Glob, Bash)
  list     builtin and custom agents with scope and shared y/n
  share    un-hides a project agent from git when origin matches agents.share_remotes in .chaude/settings.json
           (a pattern may use * for any run of characters). Never commits or pushes.
  migrate  moves ~/.config/chaude/agents/*.md to ~/.claude/agents (existing files are never overwritten)";

const MODELS: &[&str] = &["haiku", "sonnet", "opus"];
const DEFAULT_TOOLS: &str = "Read, Grep, Glob, Bash";

/// One custom agent file: its file name, name and description from the frontmatter, scope and shared state.
pub struct Custom {
    pub file: String,
    pub name: String,
    pub description: String,
    pub scope: &'static str,
    pub shared: bool,
}

/// The user-level agent folder (Claude Code's own): `~/.claude/agents`.
pub fn user_dir(home: &Path) -> PathBuf {
    home.join(".claude").join("agents")
}

/// The old chaude-global folder `~/.config/chaude/agents`. Its files are not loaded; `agent migrate` moves them.
pub fn legacy_dir(home: &Path) -> PathBuf {
    home.join(".config").join("chaude").join("agents")
}

/// True when `file` (e.g. "haiku-scout.md") is a chaude builtin shipped in AGENTS.
pub fn is_builtin(file: &str) -> bool {
    AGENTS.iter().any(|(n, _)| *n == file)
}

/// The `.md` file names in `dir` that are not builtins, sorted. A missing folder gives none.
fn custom_files(dir: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<String> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|f| f.ends_with(".md") && !is_builtin(f))
        .collect();
    files.sort();
    files
}

/// Custom agents found in `dir`, tagged with `scope` ("project" or "user"). `shared` is left false here.
pub fn in_dir(dir: &Path, scope: &'static str) -> Vec<Custom> {
    custom_files(dir)
        .into_iter()
        .filter_map(|file| {
            let text = fs::read_to_string(dir.join(&file)).ok()?;
            let name =
                field(&text, "name").unwrap_or_else(|| file.trim_end_matches(".md").to_string());
            let description = field(&text, "description").unwrap_or_default();
            Some(Custom {
                file,
                name,
                description,
                scope,
                shared: false,
            })
        })
        .collect()
}

/// A frontmatter value (`key: value`) from the leading `---` block; quotes stripped. None when absent.
pub fn field(text: &str, key: &str) -> Option<String> {
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        if let Some(v) = line.strip_prefix(key).and_then(|r| r.strip_prefix(':')) {
            let v = v.trim().trim_matches(|c| c == '"' || c == '\'').trim();
            return (!v.is_empty()).then(|| v.to_string());
        }
    }
    None
}

/// Name rule: lowercase ascii letters, digits and '-', starting with a letter or digit.
fn check_name(name: &str) -> Result<(), String> {
    let ok = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "chaude: agent name must be lowercase letters, digits and '-': {name}"
        ))
    }
}

/// The model for `name`: `model` when given (the name must carry its prefix), else the model the prefix names.
fn resolve_model(name: &str, model: Option<&str>) -> Result<&'static str, String> {
    match model {
        Some(m) => {
            let known = MODELS
                .iter()
                .copied()
                .find(|x| *x == m)
                .ok_or_else(|| format!("chaude: --model must be haiku, sonnet or opus: {m}"))?;
            if name.starts_with(&format!("{known}-")) {
                Ok(known)
            } else {
                Err(format!("chaude: agent {name} must start with {known}-"))
            }
        }
        None => MODELS
            .iter()
            .copied()
            .find(|m| name.starts_with(&format!("{m}-")))
            .ok_or_else(|| {
                format!("chaude: agent {name} must start with haiku-, sonnet- or opus-")
            }),
    }
}

/// The text of a new agent file: frontmatter (name, description, tools, model) and the standard return lines.
pub fn scaffold_text(name: &str, model: &str, tools: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: TODO one line: when main should route to {name}.\ntools: {tools}\nmodel: {model}\n---\n\n\
Do the brief. Edit only the paths it names. Never claim an unrun check.\n\
Return (<=5 lines):\n\
changed: <path>: <what>\n\
check -> PASS|FAIL|NOT RUN: <command> (<n passed>/<n failed>)\n\
reuse -> <sym file:line> (index|grep) | none (searched: <terms>)\n"
    )
}

/// Writes a new agent file under `dir` as `<name>.md`. Refuses to overwrite an existing file.
fn write_agent(dir: &Path, name: &str, text: &str) -> Result<PathBuf, String> {
    let dst = dir.join(format!("{name}.md"));
    if is_builtin(&format!("{name}.md")) {
        return Err(format!("chaude: {name} is a chaude builtin name"));
    }
    fs::create_dir_all(dir).map_err(|e| format!("chaude: {}: {e}", dir.display()))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dst)
        .map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => format!("chaude: {} already exists", dst.display()),
            _ => format!("chaude: {}: {e}", dst.display()),
        })?;
    file.write_all(text.as_bytes())
        .map_err(|e| format!("chaude: {}: {e}", dst.display()))?;
    Ok(dst)
}

/// Runs git in `cwd`; stdout when it succeeds, None otherwise (not a repo, no git, no such remote).
fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The local ignore list of one project agent: the exclude file git reads and the anchored pattern for `file`.
struct Ignore {
    exclude: PathBuf,
    pattern: String,
}

/// The ignore entry for project agent `file` under `cwd`. None when `cwd` is not inside a git repo.
/// The pattern is anchored at the repo root, so a `cwd` below the root gets its own prefix.
fn ignore_for(cwd: &Path, file: &str) -> Option<Ignore> {
    let out = git(
        cwd,
        &["rev-parse", "--show-prefix", "--git-path", "info/exclude"],
    )?;
    let mut lines = out.lines();
    let prefix = lines.next()?;
    let exclude = cwd.join(lines.next()?);
    Some(Ignore {
        exclude,
        pattern: format!("/{prefix}.claude/agents/{file}"),
    })
}

fn is_hidden(ig: &Ignore) -> bool {
    fs::read_to_string(&ig.exclude).is_ok_and(|t| t.lines().any(|l| l == ig.pattern))
}

/// Adds (`hidden`) or removes the pattern in the exclude file. Other lines are kept as they are.
fn set_hidden(ig: &Ignore, hidden: bool) -> io::Result<()> {
    if is_hidden(ig) == hidden {
        return Ok(());
    }
    let text = fs::read_to_string(&ig.exclude).unwrap_or_default();
    let mut out: String = text
        .lines()
        .filter(|l| *l != ig.pattern)
        .map(|l| format!("{l}\n"))
        .collect();
    if hidden {
        out.push_str(&ig.pattern);
        out.push('\n');
    }
    if let Some(dir) = ig.exclude.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(&ig.exclude, out)
}

/// True when project agent `file` under `cwd` is committable: it is in a repo and not hidden.
fn is_shared(cwd: &Path, file: &str) -> bool {
    ignore_for(cwd, file).is_some_and(|ig| !is_hidden(&ig))
}

/// `pat` matches `url` when the parts between its `*` wildcards appear in order, anchored at both ends.
fn matches_pattern(pat: &str, url: &str) -> bool {
    let parts: Vec<&str> = pat.split('*').collect();
    if parts.len() == 1 {
        return pat == url;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if url.len() < first.len() + last.len() || !url.starts_with(first) || !url.ends_with(last) {
        return false;
    }
    let mut rest = &url[first.len()..url.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

/// `chaude agent <new|list|share|migrate> ...`. Returns the exit code. `cwd` is the project, `home` the user home.
pub fn agent_main(args: &[String], cwd: &Path, home: Option<&Path>) -> i32 {
    match args.first().map(String::as_str) {
        Some("list") => {
            list(cwd, home);
            0
        }
        Some("new") => new_agent(&args[1..], cwd, home),
        Some("share") => share(&args[1..], cwd),
        Some("migrate") => migrate(home),
        Some("-h" | "--help" | "help") => {
            println!("{AGENT_USAGE}");
            0
        }
        _ => {
            eprintln!("{AGENT_USAGE}");
            2
        }
    }
}

fn new_agent(args: &[String], cwd: &Path, home: Option<&Path>) -> i32 {
    let mut name = None;
    let mut model = None;
    let mut tools = None;
    let mut scope = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--model" => model = it.next().cloned(),
            "--tools" => tools = it.next().cloned(),
            "--scope" => scope = it.next().cloned(),
            s if s.starts_with('-') => {
                eprintln!("chaude: unknown flag {s}\n{AGENT_USAGE}");
                return 2;
            }
            s if name.is_none() => name = Some(s.to_string()),
            _ => {
                eprintln!("chaude: one agent name only\n{AGENT_USAGE}");
                return 2;
            }
        }
    }
    let Some(name) = name else {
        eprintln!("chaude: agent new needs a name\n{AGENT_USAGE}");
        return 2;
    };
    let scope = scope.unwrap_or_else(|| "project".to_string());
    let result = (|| -> Result<String, String> {
        check_name(&name)?;
        let model = resolve_model(&name, model.as_deref())?;
        let text = scaffold_text(&name, model, tools.as_deref().unwrap_or(DEFAULT_TOOLS));
        match scope.as_str() {
            "user" => {
                let h = home.ok_or("chaude: no home folder for --scope user")?;
                let path = write_agent(&user_dir(h), &name, &text)?;
                Ok(format!("created {} [user]", path.display()))
            }
            "project" => {
                let file = format!("{name}.md");
                let path = write_agent(&cwd.join(".claude").join("agents"), &name, &text)?;
                match ignore_for(cwd, &file) {
                    Some(ig) => {
                        set_hidden(&ig, true)
                            .map_err(|e| format!("chaude: {}: {e}", ig.exclude.display()))?;
                        Ok(format!(
                            "created {} [project, hidden from git]",
                            path.display()
                        ))
                    }
                    None => Ok(format!(
                        "created {} [project]\nnote: not a git repo, so nothing hides it from git",
                        path.display()
                    )),
                }
            }
            other => Err(format!("chaude: --scope must be project or user: {other}")),
        }
    })();
    match result {
        Ok(line) => {
            println!("{line}");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// `agent share <name>`: un-hides a project agent when origin matches `agents.share_remotes`. Nothing is committed.
fn share(args: &[String], cwd: &Path) -> i32 {
    let [name] = args else {
        eprintln!("chaude: agent share needs one name\n{AGENT_USAGE}");
        return 2;
    };
    let file = format!("{name}.md");
    let result = (|| -> Result<String, String> {
        if !cwd.join(".claude").join("agents").join(&file).is_file() {
            return Err(format!("chaude: no project agent {name} in .claude/agents"));
        }
        let remotes = chaude_settings::share_remotes(Some(cwd));
        if remotes.is_empty() {
            return Err("chaude: sharing is off: add origin URL patterns under agents.share_remotes in .chaude/settings.json".into());
        }
        let url = git(cwd, &["remote", "get-url", "origin"])
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty())
            .ok_or("chaude: no origin remote to match agents.share_remotes")?;
        if !remotes.iter().any(|p| matches_pattern(p, &url)) {
            return Err(format!(
                "chaude: origin {url} matches no agents.share_remotes pattern; {name} stays local"
            ));
        }
        let ig = ignore_for(cwd, &file).ok_or("chaude: not a git repo; nothing to share")?;
        set_hidden(&ig, false).map_err(|e| format!("chaude: {}: {e}", ig.exclude.display()))?;
        Ok(format!(
            "shared {name}: now committable; commit and push are yours"
        ))
    })();
    match result {
        Ok(line) => {
            println!("{line}");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// `agent migrate`: moves each file of the legacy global folder to the user scope. A file whose target exists stays.
fn migrate(home: Option<&Path>) -> i32 {
    let Some(h) = home else {
        eprintln!("chaude: no home folder to migrate to");
        return 1;
    };
    let (from, to) = (legacy_dir(h), user_dir(h));
    let files = custom_files(&from);
    if files.is_empty() {
        println!("nothing to migrate in {}", from.display());
        return 0;
    }
    let mut code = 0;
    for f in files {
        let moved = (|| -> Result<PathBuf, String> {
            let body = fs::read(from.join(&f)).map_err(|e| format!("chaude: {f}: {e}"))?;
            fs::create_dir_all(&to).map_err(|e| format!("chaude: {}: {e}", to.display()))?;
            let dst = to.join(&f);
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&dst)
                .map_err(|e| match e.kind() {
                    io::ErrorKind::AlreadyExists => format!(
                        "chaude: {} exists; left in {}",
                        dst.display(),
                        from.display()
                    ),
                    _ => format!("chaude: {}: {e}", dst.display()),
                })?;
            out.write_all(&body)
                .map_err(|e| format!("chaude: {}: {e}", dst.display()))?;
            fs::remove_file(from.join(&f)).map_err(|e| format!("chaude: {f}: {e}"))?;
            Ok(dst)
        })();
        match moved {
            Ok(dst) => println!("moved {f} -> {}", dst.display()),
            Err(e) => {
                eprintln!("{e}");
                code = 1;
            }
        }
    }
    code
}

fn list(cwd: &Path, home: Option<&Path>) {
    for (file, _) in AGENTS {
        println!("builtin  {}", file.trim_end_matches(".md"));
    }
    let mut custom = in_dir(&cwd.join(".claude").join("agents"), "project");
    for c in custom.iter_mut() {
        c.shared = is_shared(cwd, &c.file);
    }
    if let Some(h) = home {
        custom.extend(in_dir(&user_dir(h), "user"));
    }
    if custom.is_empty() {
        println!("custom   (none)");
    }
    for c in custom {
        let shared = if c.shared { "y" } else { "n" };
        println!(
            "custom   {}  [{}]  shared={shared}  {}",
            c.name, c.scope, c.description
        );
    }
    if let Some(h) = home {
        let legacy = custom_files(&legacy_dir(h)).len();
        if legacy > 0 {
            println!(
                "note     {legacy} file(s) in {} are not loaded; run `chaude agent migrate`",
                legacy_dir(h).display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn init_repo(dir: &Path) {
        fs::create_dir_all(dir).expect("mkdir");
        let ok = Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .expect("git")
            .success();
        assert!(ok, "git init");
    }

    fn ignored(repo: &Path, rel: &str) -> bool {
        Command::new("git")
            .args(["check-ignore", "-q", rel])
            .current_dir(repo)
            .status()
            .expect("git")
            .success()
    }

    #[test]
    fn scaffold_has_frontmatter_and_return_lines() {
        let text = scaffold_text("haiku-lint", "haiku", "Read, Bash");
        assert!(text.starts_with("---\nname: haiku-lint\n"), "{text}");
        assert!(
            text.contains("\ntools: Read, Bash\nmodel: haiku\n---\n"),
            "{text}"
        );
        for line in [
            "changed: <path>",
            "check -> PASS|FAIL|NOT RUN",
            "reuse -> <sym file:line>",
        ] {
            assert!(text.contains(line), "missing {line}: {text}");
        }
        assert_eq!(field(&text, "name").as_deref(), Some("haiku-lint"));
        assert!(field(&text, "description").unwrap().starts_with("TODO"));
    }

    #[test]
    fn model_comes_from_prefix_or_flag() {
        assert_eq!(resolve_model("sonnet-draft", None), Ok("sonnet"));
        assert_eq!(resolve_model("haiku-x", Some("haiku")), Ok("haiku"));
        assert!(resolve_model("haiku-x", Some("opus")).is_err());
        assert!(resolve_model("lint", None).is_err());
        assert!(resolve_model("lint", Some("fable")).is_err());
        assert!(check_name("Bad_Name").is_err());
        assert!(check_name("haiku-ok-1").is_ok());
    }

    #[test]
    fn matches_pattern_uses_star_as_wildcard() {
        assert!(matches_pattern(
            "https://h.example/me/*",
            "https://h.example/me/repo.git"
        ));
        assert!(!matches_pattern(
            "https://h.example/me/*",
            "https://h.example/you/repo.git"
        ));
        assert!(matches_pattern(
            "git@host:me/repo.git",
            "git@host:me/repo.git"
        ));
        assert!(!matches_pattern(
            "git@host:me/repo.git",
            "git@host:me/repo.git2"
        ));
        assert!(matches_pattern("git@*:*/x.git", "git@host:me/x.git"));
        assert!(!matches_pattern("", "https://h.example/x"));
    }

    #[test]
    fn project_scope_writes_file_and_refuses_overwrite() {
        let root = TempDir::new("agent-new");
        let cwd = root.path().join("proj");
        fs::create_dir_all(&cwd).expect("mkdir");
        let code = agent_main(
            &[
                "new".into(),
                "haiku-lint".into(),
                "--tools".into(),
                "Read".into(),
            ],
            &cwd,
            None,
        );
        assert_eq!(code, 0);
        let text = fs::read_to_string(cwd.join(".claude/agents/haiku-lint.md")).expect("read");
        assert!(text.contains("tools: Read\nmodel: haiku\n"), "{text}");
        let again = agent_main(&["new".into(), "haiku-lint".into()], &cwd, None);
        assert_eq!(again, 1, "existing file must not be overwritten");
        assert_eq!(
            agent_main(&["new".into(), "builtin-x".into()], &cwd, None),
            1
        );
        assert_eq!(
            agent_main(&["new".into(), "haiku-scout".into()], &cwd, None),
            1
        );
        assert_eq!(
            agent_main(
                &[
                    "new".into(),
                    "haiku-y".into(),
                    "--scope".into(),
                    "team".into()
                ],
                &cwd,
                None
            ),
            1
        );
    }

    #[test]
    fn project_scope_is_hidden_from_git_below_repo_root() {
        let root = TempDir::new("agent-hide");
        let repo = root.path().join("repo");
        init_repo(&repo);
        let cwd = repo.join("sub");
        fs::create_dir_all(&cwd).expect("mkdir");
        assert_eq!(
            agent_main(&["new".into(), "haiku-lint".into()], &cwd, None),
            0
        );
        assert!(
            ignored(&repo, "sub/.claude/agents/haiku-lint.md"),
            "new project agent must be ignored"
        );
        assert!(
            !repo.join(".gitignore").exists(),
            "tracked .gitignore must not be created"
        );
        assert!(!is_shared(&cwd, "haiku-lint.md"));
    }

    #[test]
    fn share_needs_config_and_a_matching_origin() {
        let root = TempDir::new("agent-share");
        let repo = root.path().join("repo");
        init_repo(&repo);
        let url = "https://h.example/me/repo.git";
        assert!(
            Command::new("git")
                .args(["remote", "add", "origin", url])
                .current_dir(&repo)
                .status()
                .expect("git")
                .success()
        );
        assert_eq!(
            agent_main(&["new".into(), "haiku-lint".into()], &repo, None),
            0
        );

        assert_eq!(
            agent_main(&["share".into(), "haiku-lint".into()], &repo, None),
            1,
            "default is refuse"
        );
        assert!(ignored(&repo, ".claude/agents/haiku-lint.md"));

        chaude_settings::set_key(
            &repo,
            "agents",
            serde_json::json!({"share_remotes": ["https://h.example/you/*"]}),
        )
        .expect("set key");
        assert_eq!(
            agent_main(&["share".into(), "haiku-lint".into()], &repo, None),
            1,
            "no pattern matches"
        );
        assert!(ignored(&repo, ".claude/agents/haiku-lint.md"));

        chaude_settings::set_key(
            &repo,
            "agents",
            serde_json::json!({"share_remotes": ["https://h.example/me/*"]}),
        )
        .expect("set key");
        assert_eq!(
            agent_main(&["share".into(), "haiku-lint".into()], &repo, None),
            0
        );
        assert!(
            !ignored(&repo, ".claude/agents/haiku-lint.md"),
            "shared agent must be committable"
        );
        assert!(is_shared(&repo, "haiku-lint.md"));
    }

    #[test]
    fn user_scope_writes_home_claude_agents() {
        let root = TempDir::new("agent-user");
        let home = root.path().join("home");
        let cwd = root.path().join("proj");
        let code = agent_main(
            &[
                "new".into(),
                "opus-plan".into(),
                "--scope".into(),
                "user".into(),
            ],
            &cwd,
            Some(&home),
        );
        assert_eq!(code, 0);
        assert!(home.join(".claude/agents/opus-plan.md").is_file());
        assert!(
            !cwd.join(".claude").exists(),
            "user scope must not touch the project"
        );
        let listed = in_dir(&user_dir(&home), "user");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "opus-plan");
        assert_eq!(listed[0].scope, "user");
    }

    #[test]
    fn migrate_moves_legacy_files_and_keeps_existing_ones() {
        let root = TempDir::new("agent-migrate");
        let home = root.path().join("home");
        let legacy = legacy_dir(&home);
        let user = user_dir(&home);
        fs::create_dir_all(&legacy).expect("mkdir legacy");
        fs::create_dir_all(&user).expect("mkdir user");
        fs::write(legacy.join("opus-plan.md"), "legacy plan").expect("write");
        fs::write(legacy.join("sonnet-tone.md"), "legacy tone").expect("write");
        fs::write(legacy.join("haiku-scout.md"), "not custom").expect("write");
        fs::write(user.join("sonnet-tone.md"), "user tone").expect("write");

        assert_eq!(
            agent_main(&["migrate".into()], root.path(), Some(&home)),
            1,
            "one conflict"
        );
        assert_eq!(
            fs::read_to_string(user.join("opus-plan.md")).expect("read"),
            "legacy plan"
        );
        assert!(!legacy.join("opus-plan.md").exists());
        assert_eq!(
            fs::read_to_string(user.join("sonnet-tone.md")).expect("read"),
            "user tone"
        );
        assert_eq!(
            fs::read_to_string(legacy.join("sonnet-tone.md")).expect("read"),
            "legacy tone"
        );
        assert_eq!(agent_main(&["list".into()], root.path(), Some(&home)), 0);
    }

    #[test]
    fn list_and_scan_skip_builtins() {
        let root = TempDir::new("agent-list");
        let dir = root.path().join(".claude/agents");
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(dir.join("haiku-scout.md"), "---\nname: haiku-scout\n---\n").expect("write");
        fs::write(
            dir.join("sonnet-tone.md"),
            "---\nname: sonnet-tone\ndescription: \"Sonnet. Tone pass on prose.\"\n---\nbody\n",
        )
        .expect("write");
        let found = in_dir(&dir, "project");
        assert_eq!(found.len(), 1, "builtin must not count as custom");
        assert_eq!(found[0].name, "sonnet-tone");
        assert_eq!(found[0].description, "Sonnet. Tone pass on prose.");
        assert_eq!(agent_main(&["list".into()], root.path(), None), 0);
    }
}
