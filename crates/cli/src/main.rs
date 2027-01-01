//! chaude command line. With no arguments it opens the inline TUI; gen-settings, --version and help are ported.
//! The other commands are not ported yet.

use chaude_cli::{doctor, mcp_resident, repl_args, tui};

use std::env;
use std::path::{Path, PathBuf};
use std::process;

use chaude_core::api::Config;
use chaude_core::import_claude::{self, ClaudeImport};
use chaude_core::rotate;
use chaude_core::{i18n, metrics_report, orch, osenv, settings};

const VERSION: &str = env!("CARGO_PKG_VERSION");

// Read by `chaude doctor` from other binaries (doctor::MARKER_PREFIX). Builds before this marker have none.
#[used]
static VERSION_MARKER: &str = concat!("chaude-version:", env!("CARGO_PKG_VERSION"), "\n");

// Go cmd/chaude/main.go usage, verbatim. The helper-script list is scripts.Names (crates/scripts NAMES).
const USAGE: &str = "usage: chaude <command> [args]
  repl [flags]           terminal REPL over claude -p stream-json with session rotation (default with no command)
  agent new <name> [--model M] [--tools LIST] [--scope project|user]   scaffold a custom agent (project: hidden from git; user: ~/.claude/agents)
  agent list                                  builtin and custom agents with scope and shared y/n
  agent share <name>                          un-hide a project agent when origin matches agents.share_remotes
  agent migrate                               move ~/.config/chaude/agents files to ~/.claude/agents
  metrics [--dir D] [--csv]   summarize per-turn metrics (record/metrics)
  --from-claude ID|latest|PATH [--import-dry-run]   start a repl from a plain Claude Code session
  --version              print version
  lang [ko|en|auto]      print the language, or save it to .chaude/settings.json (same as /lang in the repl)
  gen-settings <os>      print/write OS-specific .claude/settings.json (mac|linux|windows) [--out FILE]
  clean [dir] [--yes] [--dry-run]  remove the claude-lean harness from a project (dry-run; --yes backs up then removes)
  clean --global [--yes] [--dry-run]  remove only chaude's files from the global Claude dir (CLAUDE_CONFIG_DIR or ~/.claude); moved to chaude-clean-archive/, settings.json backed up first
  reset [--yes] [--dry-run]  fully reset this folder: remove .claude/, notes/, record/, logs/, shipped scripts, CLAUDE.md block, .chaude/ except history (asks first)
  update                 check GitHub for a newer release and replace this binary (same as /update in the REPL)
  charcount | claude-history | compress-archive | export-history | extract-transcript | search-history | usage-report   helper scripts (run with -h for flags)";

// Go repl.go:1316 + applyOrchEnv: --orch <mode> (default m0) is normalized and exported as CHAUDE_ORCH for
// child processes and hooks. Runs before any thread starts, so the environment write is sound.
fn apply_orch(raw: &str) -> Result<&'static str, String> {
    let mode = orch::parse(raw).map_err(|e| e.to_string())?;
    // SAFETY: called from main before any other thread is spawned.
    unsafe { env::set_var(orch::ENV_KEY, mode) };
    Ok(mode)
}

// Go repl.go:1316-1334: --model <id> (Go flag -model) wins; otherwise an orch mode with a default main model
// (orchDefaultModel) replaces the settings model; otherwise the project settings main_model is used.
fn resolve_model(mode: &str, flag: Option<String>, settings_model: &str) -> String {
    if let Some(m) = flag {
        return m;
    }
    let default = orch::default_model(mode);
    if default.is_empty() {
        settings_model
    } else {
        default
    }
    .to_string()
}

// Go importFromClaude dry run: prints the report and returns 0 when the recent handoff note survives the
// snapshot the next prompt would start from, 1 otherwise.
fn import_dry_run(path: &Path, imp: &ClaudeImport) -> i32 {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let note = import_claude::import_note(stem);
    let snap = rotate::with_reco(
        &imp.reco,
        &import_claude::import_snapshot(
            imp,
            &note,
            import_claude::DEFAULT_TAIL_TURNS,
            import_claude::DEFAULT_SNAPSHOT_CHARS,
        ),
    );
    let preserved = rotate::reco_preserved(&imp.reco, &snap);
    print!(
        "{}",
        import_claude::dry_run_report(imp, path, &snap, preserved)
    );
    if preserved { 0 } else { 1 }
}

// The interactive session: --orch and --model are applied, then the TUI runs. Returns the exit code.
fn run_tui(args: &[String]) -> i32 {
    let parsed = match repl_args::parse(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("chaude: {e}\n{USAGE}");
            return 2;
        }
    };
    if parsed.help() {
        println!("{USAGE}");
        return 0;
    }
    let mode = match apply_orch(parsed.orch()) {
        Ok(mode) => mode,
        Err(e) => {
            eprintln!("chaude: {e}\n{USAGE}");
            return 2;
        }
    };
    // Go repl.go: CHAUDE_MAX_WORKERS is read only when --max-workers is absent (resolved in apply).
    let env_workers = env::var("CHAUDE_MAX_WORKERS").unwrap_or_default();
    let mut cfg = Config::default();
    if let Err(e) = parsed.apply(&mut cfg, &env_workers) {
        eprintln!("chaude: {e}\n{USAGE}");
        return 2;
    }
    cfg.model = resolve_model(
        mode,
        parsed.model(),
        settings::chaude_settings::main_model(cfg.cwd.as_deref()),
    );
    cfg.agent_wait = settings::chaude_settings::agent_wait(cfg.cwd.as_deref());
    // Language: project settings `language` (/lang) > env CHAUDE_LANG > OS locale. Exported so child claude processes match.
    let lang =
        i18n::export_live(settings::chaude_settings::language(cfg.cwd.as_deref()).as_deref());
    i18n::set_current(lang);
    let cwd = cfg
        .cwd
        .clone()
        .or_else(|| env::current_dir().ok())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| ".".into());
    let startup = match parsed.claude_source() {
        None => None,
        Some(arg) => match import_claude::load_import_arg(&arg, &cwd) {
            Ok(loaded) => Some(loaded),
            Err(e) => {
                eprintln!("chaude: import failed: {e}");
                return 1;
            }
        },
    };
    if parsed.import_dry_run() {
        return match &startup {
            Some((path, imp)) => import_dry_run(path, imp),
            None => {
                eprintln!("chaude: --import-dry-run needs --from-claude\n{USAGE}");
                2
            }
        };
    }
    let home = osenv::try_home_dir();
    // A new chaude version (or a project with no stamp for it yet) regenerates the chaude guard entries and overwrites
    // the shipped hook, agent and script files once for this project, then stamps it. It runs before ensure, so files
    // the new version added are reported too. The notice goes to the TUI (or stderr in plain mode).
    let notice = match settings::project::startup_refresh(Path::new(&cwd), home.as_deref(), VERSION)
    {
        Ok(notice) => notice,
        Err(e) => {
            eprintln!("project settings refresh: {e}");
            None
        }
    };
    // Go repl.go: project settings are ensured at startup; a failure is reported and startup continues.
    if let Err(e) = settings::project::ensure_project_settings(Path::new(&cwd), home.as_deref()) {
        eprintln!("project settings: {e}");
    }
    // Setup checks (trust, python3, hooks turned off, home folder): each line goes to stderr and joins the TUI notice.
    let preflight = match home.as_deref() {
        Some(h) => settings::preflight::check(Path::new(&cwd), h, &|k| env::var(k).ok()),
        None => Vec::new(),
    };
    for w in &preflight {
        eprintln!("chaude: {w}");
    }
    let notice = match (notice, preflight.is_empty()) {
        (n, true) => n,
        (Some(n), false) => Some(format!("{n} · {}", preflight.join(" · "))),
        (None, false) => Some(preflight.join(" · ")),
    };
    // Go repl.go:1357: the startup prune of old records uses the loaded SessionRetentionDays.
    let set = tui::settings::load(tui::settings::file_for(Some(Path::new(&cwd))).as_deref());
    tui::settings::prune_records_at_startup(Path::new(&cwd), &set, std::time::SystemTime::now());
    // notes/runs GC: only for an interactive launch (stdin is a terminal, no positional word), and only when notes/runs/
    // or notes/ is over its threshold; logs one line when it moved files.
    let interactive =
        !parsed.has_positional() && std::io::IsTerminal::is_terminal(&std::io::stdin());
    let gc =
        chaude_core::notes_gc::startup(Path::new(&cwd), std::time::SystemTime::now(), interactive);
    if let Some(line) = gc {
        eprintln!("{line}");
    }
    match tui::run(cfg, startup.map(|(_, imp)| imp), notice) {
        Ok(()) => 0,
        Err(e) => {
            // Go tui.go:1408-1412: a program error prints "harness: <err>" and exits 1.
            eprintln!("harness: {e}");
            1
        }
    }
}

// Go MetricsMain: `chaude metrics [--dir D] [--csv]`. Prints the summary, or the CSV rows with --csv.
fn metrics_main(args: &[String]) -> i32 {
    let mut dir = "auto".to_string();
    let mut csv = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--csv" => csv = true,
            "--dir" => match it.next() {
                Some(v) => dir = v.clone(),
                None => {
                    eprintln!("chaude metrics: --dir needs a value\n{USAGE}");
                    return 2;
                }
            },
            _ if a.starts_with("--dir=") => dir = a["--dir=".len()..].to_string(),
            _ => {
                eprintln!("chaude metrics: unknown argument {a}\n{USAGE}");
                return 2;
            }
        }
    }
    let dir = if dir == "auto" {
        let cwd = env::current_dir().unwrap_or_else(|_| ".".into());
        chaude_core::record::dir_for(&cwd).join("metrics")
    } else {
        PathBuf::from(dir)
    };
    if csv {
        print!("{}", metrics_report::csv(&dir));
    } else {
        print!("{}", metrics_report::summary(&dir));
    }
    0
}

// `chaude lang [ko|en|auto]`: no argument prints the language in use; with one, saves it to the project settings.
// The language resolves the same way as at TUI startup (settings > env > OS locale) so the printed name matches.
fn lang_main(args: &[String]) -> i32 {
    let cwd = env::current_dir().unwrap_or_else(|_| ".".into());
    let (resolved, _) = i18n::live_lang(settings::chaude_settings::language(Some(&cwd)).as_deref());
    i18n::set_current(resolved);
    match args {
        [] => {
            println!("{}", tui::lang::current_note(Some(&cwd)));
            0
        }
        [raw] => match i18n::pref_code(raw) {
            None => {
                eprintln!(
                    "chaude lang: {}\n{USAGE}",
                    i18n::tf(i18n::Msg::LangInvalid, &[&raw])
                );
                2
            }
            Some(code) => match settings::chaude_settings::save_language(&cwd, code) {
                Ok(()) => {
                    println!("{}", i18n::tf(i18n::Msg::LangSet, &[&code]));
                    0
                }
                Err(e) => {
                    eprintln!(
                        "chaude lang: {}",
                        i18n::tf(i18n::Msg::LangSaveFailed, &[&e])
                    );
                    1
                }
            },
        },
        _ => {
            eprintln!("chaude lang: expects at most one argument\n{USAGE}");
            2
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    // Go main.go: update.CleanupOld() runs before dispatch. mcp-resident is an internal helper that coder spawns
    // per call from the running exe, so it must not run the startup cleanup.
    if args.first().map(String::as_str) != Some("mcp-resident") {
        chaude_update::cleanup_old();
    }
    // Scratch under <cwd>/notes/tmp: migrate old digests, drop expired entries. Errors are ignored.
    if let Ok(cwd) = env::current_dir() {
        let _ = chaude_core::tmp_layout::startup(&cwd);
    }
    let code = match args.first().map(String::as_str) {
        Some("gen-settings") => settings::gen_settings_main(&args[1..]),
        Some("mcp-resident") => mcp_resident::main(&args[1..]),
        // Go main.go: `repl` runs the session with the flags after it.
        Some("repl") => run_tui(&args[1..]),
        Some("--version" | "-v" | "version") => {
            println!("chaude {VERSION}");
            0
        }
        Some("-h" | "--help" | "help") => {
            println!("{USAGE}");
            0
        }
        // Go main.go default branch: any leading -flag runs the repl (flags are parsed by run_tui).
        None => run_tui(&args),
        Some(a) if a.starts_with('-') => run_tui(&args),
        Some("metrics") => metrics_main(&args[1..]),
        Some("lang") => lang_main(&args[1..]),
        Some("clean") => chaude_clean::main(&args[1..]),
        Some("reset") => chaude_clean::reset::main(&args[1..]),
        Some("update") => chaude_update::run_cli(VERSION, &args[1..]),
        Some("doctor") => doctor::run(),
        Some("agent") => settings::custom_agents::agent_main(
            &args[1..],
            &env::current_dir().unwrap_or_default(),
            osenv::try_home_dir().as_deref(),
        ),
        Some(cmd) if chaude_scripts::has(cmd) => chaude_scripts::run(cmd, &args[1..]),
        Some(cmd) => {
            eprintln!("chaude: {cmd}: not ported to Rust yet\n{USAGE}");
            2
        }
    };
    process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_flag_given_wins_over_orch_and_settings() {
        assert_eq!(resolve_model("b", Some("sonnet".into()), "fable"), "sonnet");
        assert_eq!(resolve_model("e", Some("opus".into()), "sonnet"), "opus");
    }

    #[test]
    fn model_flag_absent_orch_default_overrides_settings() {
        assert_eq!(resolve_model("b", None, "sonnet"), "opus");
        assert_eq!(resolve_model("e", None, "opus"), "haiku");
    }

    #[test]
    fn model_flag_absent_m0_uses_settings_value() {
        assert_eq!(resolve_model("m0", None, "sonnet"), "sonnet");
        assert_eq!(resolve_model("m0", None, "opus"), "opus");
    }

    #[test]
    fn usage_lists_the_helper_scripts() {
        assert!(USAGE.contains(chaude_scripts::NAMES));
    }
}
