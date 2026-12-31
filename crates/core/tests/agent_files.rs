// Agent-file checker. Covers the embedded agents (crates/core/src/settings/agents), their .claude/agents
// copies, and agent-name mentions in CLAUDE.md / README.md / README.ko.md. Hook copies are checked in
// hook_copies.rs. Every check collects all offenders before it fails.
// Frontmatter is read with custom_agents::field, the same parser the agent list uses.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use chaude_core::settings::custom_agents::field;

const KNOWN_TOOLS: &[&str] = &[
    "Agent",
    "AskUserQuestion",
    "Bash",
    "BashOutput",
    "Edit",
    "ExitPlanMode",
    "Glob",
    "Grep",
    "KillShell",
    "LS",
    "MultiEdit",
    "NotebookEdit",
    "NotebookRead",
    "Read",
    "Skill",
    "SlashCommand",
    "Task",
    "TodoWrite",
    "WebFetch",
    "WebSearch",
    "Write",
];
const MODELS: &[&str] = &["haiku", "sonnet", "opus"];
const DOCS: &[&str] = &[
    "CLAUDE.md",
    ".claude/chaude/policy.md",
    "README.md",
    "README.ko.md",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn embedded_dir() -> PathBuf {
    root().join("crates/core/src/settings/agents")
}

fn claude_agents_dir() -> PathBuf {
    root().join(".claude/agents")
}

/// Names of the repo's .claude/agents files that git hides (`/.claude/agents/<name>` in .git/info/exclude): local
/// custom agents that are not shared. They are not checked.
fn local_only_from(exclude: &str) -> BTreeSet<String> {
    exclude
        .lines()
        .filter_map(|l| l.strip_prefix("/.claude/agents/"))
        .filter(|f| f.ends_with(".md") && !f.contains('/'))
        .map(str::to_owned)
        .collect()
}

/// The .md names in the repo's .claude/agents, minus the local-only ones.
fn claude_names() -> BTreeSet<String> {
    let hidden =
        local_only_from(&fs::read_to_string(root().join(".git/info/exclude")).unwrap_or_default());
    names_with_ext(&claude_agents_dir(), "md")
        .into_iter()
        .filter(|f| !hidden.contains(f))
        .collect()
}

fn names_with_ext(dir: &Path, ext: &str) -> BTreeSet<String> {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()));
    entries
        .map(|e| e.expect("dir entry").path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == ext))
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

fn check_agent(label: &str, file: &str, text: &str, problems: &mut Vec<String>) {
    let stem = file.trim_end_matches(".md");
    let opens = text.lines().next().is_some_and(|l| l.trim_end() == "---");
    if !opens || !text.lines().skip(1).any(|l| l.trim_end() == "---") {
        problems.push(format!("{label}/{file}: no closed frontmatter block"));
        return;
    }
    for key in ["name", "description", "tools"] {
        if field(text, key).is_none() {
            problems.push(format!("{label}/{file}: missing `{key}`"));
        }
    }
    if let Some(name) = field(text, "name") {
        if name != stem {
            problems.push(format!(
                "{label}/{file}: name '{name}' != file stem '{stem}'"
            ));
        }
        if let Some(model) = field(text, "model") {
            let prefix = name.split('-').next().unwrap_or("");
            if !MODELS.contains(&model.as_str()) {
                problems.push(format!("{label}/{file}: unknown model '{model}'"));
            }
            if prefix != model {
                problems.push(format!(
                    "{label}/{file}: name prefix '{prefix}' != model '{model}'"
                ));
            }
        }
    }
    if let Some(tools) = field(text, "tools") {
        for t in tools.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            if !(KNOWN_TOOLS.contains(&t) || t.starts_with("mcp__")) {
                problems.push(format!("{label}/{file}: unknown tool '{t}'"));
            }
        }
    }
}

fn assert_no_problems(what: &str, problems: &[String]) {
    assert!(
        problems.is_empty(),
        "{what}: {} offender(s):\n  {}",
        problems.len(),
        problems.join("\n  ")
    );
}

#[test]
fn agent_frontmatter_is_valid() {
    let mut problems = Vec::new();
    for (label, dir) in [
        ("embedded", embedded_dir()),
        ("claude", claude_agents_dir()),
    ] {
        let files = if label == "claude" {
            claude_names()
        } else {
            names_with_ext(&dir, "md")
        };
        if files.is_empty() {
            problems.push(format!("{label}: no .md agents in {}", dir.display()));
        }
        for file in files {
            let text = fs::read_to_string(dir.join(&file))
                .unwrap_or_else(|e| panic!("read {label}/{file}: {e}"));
            check_agent(label, &file, &text, &mut problems);
        }
    }
    assert_no_problems("agent frontmatter", &problems);
}

/// Runs check_agent on `text` written to a temp dir as `file`, the way the real files are read.
fn problems_for(tag: &str, file: &str, text: &str) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!("agent-files-{}-{tag}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir temp");
    fs::write(dir.join(file), text).expect("write agent");
    let read = fs::read_to_string(dir.join(file)).expect("read agent");
    let mut problems = Vec::new();
    check_agent("temp", file, &read, &mut problems);
    let _ = fs::remove_dir_all(&dir);
    problems
}

#[test]
fn valid_agent_file_passes_checker() {
    let text = "---\nname: haiku-lint\ndescription: Lint pass.\ntools: Read, Bash\nmodel: haiku\n---\nbody\n";
    assert_eq!(
        problems_for("valid", "haiku-lint.md", text),
        Vec::<String>::new()
    );
}

#[test]
fn checker_fails_when_name_differs_from_file_stem() {
    let text =
        "---\nname: haiku-other\ndescription: Lint pass.\ntools: Read\nmodel: haiku\n---\nbody\n";
    let problems = problems_for("stem", "haiku-lint.md", text);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("name 'haiku-other' != file stem 'haiku-lint'")),
        "{problems:?}"
    );
}

#[test]
fn checker_fails_when_tools_missing() {
    let text = "---\nname: haiku-lint\ndescription: Lint pass.\nmodel: haiku\n---\nbody\n";
    let problems = problems_for("tools", "haiku-lint.md", text);
    assert!(
        problems.iter().any(|p| p.contains("missing `tools`")),
        "{problems:?}"
    );
}

#[test]
fn checker_fails_when_name_prefix_differs_from_model() {
    let text =
        "---\nname: sonnet-lint\ndescription: Lint pass.\ntools: Read\nmodel: haiku\n---\nbody\n";
    let problems = problems_for("prefix", "sonnet-lint.md", text);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("name prefix 'sonnet' != model 'haiku'")),
        "{problems:?}"
    );
}

#[test]
fn local_only_reads_only_root_agent_entries() {
    let text = "# comment\n/.claude/agents/sonnet-mine.md\n/sub/.claude/agents/x.md\n/.claude/agents/nested/y.md\n";
    assert_eq!(
        local_only_from(text),
        BTreeSet::from(["sonnet-mine.md".to_string()])
    );
}

#[test]
fn agent_copies_are_byte_identical() {
    let mut problems = Vec::new();

    let (emb, claude) = (embedded_dir(), claude_agents_dir());
    for file in names_with_ext(&emb, "md") {
        let a = fs::read(emb.join(&file)).unwrap_or_else(|e| panic!("read embedded/{file}: {e}"));
        match fs::read(claude.join(&file)) {
            Err(_) => problems.push(format!("agent {file}: no copy in {}", claude.display())),
            Ok(b) if a != b => problems.push(format!(
                "agent {file}: .claude copy differs ({} vs {} bytes)",
                a.len(),
                b.len()
            )),
            Ok(_) => {}
        }
    }

    assert_no_problems("agent copies", &problems);
}

/// Claude Code refuses subagent Writes of report/summary/findings/analysis .md names. Every agent whose tools include
/// Write must tell the agent so, in both the embedded and the .claude copies.
#[test]
fn write_capable_agents_carry_the_save_rule() {
    const RULE: &str = "Claude Code refuses subagent Writes of .md files whose name starts with report/summary/findings/analysis";
    let mut problems = Vec::new();
    for (label, dir, files) in [
        (
            "embedded",
            embedded_dir(),
            names_with_ext(&embedded_dir(), "md"),
        ),
        ("claude", claude_agents_dir(), claude_names()),
    ] {
        for file in files {
            let text = fs::read_to_string(dir.join(&file))
                .unwrap_or_else(|e| panic!("read {label}/{file}: {e}"));
            let can_write = field(&text, "tools")
                .is_some_and(|t| t.split(',').map(str::trim).any(|t| t == "Write"));
            if can_write && !text.contains(RULE) {
                problems.push(format!(
                    "{label}/{file}: Write-capable agent lacks the save rule"
                ));
            }
        }
    }
    assert_no_problems("save rule", &problems);
}

/// Words that start with a model prefix (`haiku-`, `sonnet-`, `opus-`) and have a non-empty suffix.
fn agent_like_words(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .filter(|w| {
            MODELS.iter().any(|m| {
                w.strip_prefix(m)
                    .and_then(|r| r.strip_prefix('-'))
                    .is_some_and(|s| !s.is_empty())
            })
        })
        .map(|w| w.trim_end_matches('-').to_string())
        .collect()
}

#[test]
fn docs_mention_only_existing_agents() {
    let mut known: BTreeSet<String> = BTreeSet::new();
    for f in names_with_ext(&embedded_dir(), "md")
        .into_iter()
        .chain(claude_names())
    {
        known.insert(f.trim_end_matches(".md").to_string());
    }
    // Hook names are not agents, but docs may refer to them (e.g. haiku-read-guard).
    for f in names_with_ext(&root().join(".claude/hooks"), "py") {
        known.insert(f.trim_end_matches(".py").to_string());
    }

    let mut problems = Vec::new();
    for doc in DOCS {
        let text =
            fs::read_to_string(root().join(doc)).unwrap_or_else(|e| panic!("read {doc}: {e}"));
        let mut seen = BTreeSet::new();
        for w in agent_like_words(&text) {
            if !known.contains(&w) && seen.insert(w.clone()) {
                problems.push(format!("{doc}: mentions unknown agent '{w}'"));
            }
        }
    }
    assert_no_problems("agent name mentions in docs", &problems);
}
