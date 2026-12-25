// Slash commands, shared by the inline TUI and the GUI: parsing, suggestions, help text, and dispatch to an enum of actions.
// Nothing here runs an engine effect. Each side effect comes back as a SlashOutcome variant for the caller to
// execute. Ported from Go tree (v0.11.2) internal/harness/tui.go (slashCmds, busyOK, suggestions,
// runSlash) and mode.go. Plain functions, unit-tested without a terminal.

use crate::i18n::{self, Msg, t};

// tui.go:192-230 (slashCmds). Order and text are the Go source's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashCmd {
    pub name: &'static str,
    pub desc: &'static str,
}

pub const SLASH_CMDS: &[SlashCmd] = &[
    SlashCmd {
        name: "/help",
        desc: "show commands and keys",
    },
    SlashCmd {
        name: "/clear",
        desc: "start a fresh session (handoff note carried over)",
    },
    SlashCmd {
        name: "/status",
        desc: "model, context tokens, session",
    },
    SlashCmd {
        name: "/model",
        desc: "show or switch model: /model <name>",
    },
    SlashCmd {
        name: "/settings",
        desc: "session retention, resident coder slots, main model (saved on esc; applies on next session start)",
    },
    SlashCmd {
        name: "/lang",
        desc: "show or set the reply and screen language: /lang [ko|en|auto]",
    },
    SlashCmd {
        name: "/resume",
        desc: "list record topics, or show one: /resume [n|slug] (/resume claude [q]: Claude Code sessions, filtered by q)",
    },
    SlashCmd {
        name: "/import",
        desc: "import a session: /import [id|latest]",
    },
    SlashCmd {
        name: "/view",
        desc: "browse Claude Code sessions (↑/↓ enter, ←/→ prompts, esc back): /view [id-prefix]",
    },
    SlashCmd {
        name: "/rotate",
        desc: "hand off to a fresh session",
    },
    SlashCmd {
        name: "/usage",
        desc: "plan usage and limits (from claude)",
    },
    SlashCmd {
        name: "/rewind",
        desc: "cut the transcript back to an earlier prompt",
    },
    SlashCmd {
        name: "/cost",
        desc: "usage / cost (from claude)",
    },
    SlashCmd {
        name: "/context",
        desc: "context usage by category (from claude)",
    },
    SlashCmd {
        name: "/compact",
        desc: "compact the child's context (from claude)",
    },
    SlashCmd {
        name: "/config",
        desc: "show/set config: /config key=value (from claude)",
    },
    SlashCmd {
        name: "/mcp",
        desc: "MCP servers: /mcp [list | add NAME COMMAND [ARGS...] | remove NAME]",
    },
    SlashCmd {
        name: "/chrome",
        desc: "toggle Chrome integration (restarts claude): /chrome [on | off]",
    },
    SlashCmd {
        name: "/agents",
        desc: "subagents info (from claude)",
    },
    SlashCmd {
        name: "/init",
        desc: "analyze repo, propose CLAUDE.md (runs a turn)",
    },
    SlashCmd {
        name: "/review",
        desc: "review current changes (runs a turn)",
    },
    SlashCmd {
        name: "/doctor",
        desc: "check installation, PATH, hooks, login and target size",
    },
    SlashCmd {
        name: "/notes-gc",
        desc: "bundle old notes/runs files into notes/archive (--dry-run to preview)",
    },
    SlashCmd {
        name: "/mode",
        desc: "permission mode: default|acceptEdits|plan|auto (shift+tab cycles)",
    },
    SlashCmd {
        name: "/mouse",
        desc: "toggle mouse wheel scroll (off = select text)",
    },
    SlashCmd {
        name: "/version",
        desc: "chaude and Claude Code versions",
    },
    SlashCmd {
        name: "/update",
        desc: "check for a newer chaude and install it (restart chaude to use it)",
    },
    SlashCmd {
        name: "/exit",
        desc: "exit",
    },
    SlashCmd {
        name: "/quit",
        desc: "exit",
    },
];

// tui.go:841 (busyOK). /usage is also allowed while busy, handled before this set in the Go enter path.
// /settings is in the Go map but missing from the parity spec's C26 list.
pub const BUSY_OK: &[&str] = &[
    "/usage",
    "/version",
    "/help",
    "/status",
    "/mode",
    "/mouse",
    "/view",
    "/settings",
    "/lang",
    "/doctor",
];

// tui.go:844 (busySlashMsg).
pub fn busy_slash_msg() -> String {
    t(Msg::BusySlash).to_string()
}

// repl.go:1167-1168 (passthroughCmds). /usage is in the Go map too, but runSlash intercepts it first.
pub const PASSTHROUGH: &[&str] = &[
    "/cost", "/context", "/compact", "/config", "/agents", "/init", "/review",
];

// repl.go:1171 (unsupportedCmds).
pub const UNSUPPORTED: &[&str] = &["/memory", "/permissions"];

// tui.go:1062 (help key line, appended after the command list).
pub const HELP_KEYS: &str = "ctrl+x ctrl+x quit · up/down history · ctrl+c interrupt · y/n permission · pgup/pgdn scroll · tab complete";

// tui.go:1147 region, mode.go:9-10. Names are the Go modeNames order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermMode {
    Default,
    AcceptEdits,
    Plan,
    Auto,
}

impl PermMode {
    pub fn name(self) -> &'static str {
        match self {
            PermMode::Default => "default",
            PermMode::AcceptEdits => "acceptEdits",
            PermMode::Plan => "plan",
            PermMode::Auto => "auto",
        }
    }

    // mode.go Next(): shift+tab cycles default -> acceptEdits -> plan -> auto -> default.
    // Not wired yet: shift+tab is still unhandled in the event loop (C18).
    #[allow(dead_code)]
    pub fn next(self) -> Self {
        match self {
            PermMode::Default => PermMode::AcceptEdits,
            PermMode::AcceptEdits => PermMode::Plan,
            PermMode::Plan => PermMode::Auto,
            PermMode::Auto => PermMode::Default,
        }
    }
}

// mode.go parseMode: case-insensitive; "accept" and "acceptedits" alias AcceptEdits.
pub fn parse_mode(s: &str) -> Option<PermMode> {
    let s = s.trim().to_lowercase();
    if s == "accept" || s == "acceptedits" {
        return Some(PermMode::AcceptEdits);
    }
    [
        PermMode::Default,
        PermMode::AcceptEdits,
        PermMode::Plan,
        PermMode::Auto,
    ]
    .into_iter()
    .find(|m| m.name().to_lowercase() == s)
}

// tui.go:1100-1110 (note text for /update, shown before the off-thread check starts).
pub const UPDATE_START_NOTE: &str = "checking for updates...";

// Runtime values the Go handlers read from the Repl. The caller fills these in.
#[derive(Debug, Clone, Copy)]
pub struct Ctx<'a> {
    pub model: &'a str,
    pub last_ctx: u64,
    pub threshold: u64,
    pub rotations: u64,
    pub session_id: Option<&'a str>,
    pub mode: PermMode,
    pub chaude_version: &'a str,
    pub busy: bool,
}

// Effects the caller must run. The Note variant is a transcript line and needs no engine call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashOutcome {
    // Plain text, not a command. The caller sends it to the engine as a turn, or queues it while busy.
    SendPrompt,
    Note(String),
    Quit,
    // Caller flips the mouse state and shows mouse_note(new_state).
    ToggleMouse,
    OpenSettings,
    // No argument: the caller shows the current language and opens the ko/en picker.
    OpenLang,
    // Canonical settings value (ko | en | auto), already validated by i18n::pref_code.
    SetLang(String),
    OpenUsage,
    // /rewind: the caller opens the rewind picker over the prompts (same path the old double Esc took).
    OpenRewind,
    OpenView { arg: String },
    // Raw args after /resume. The record and session lookup happens in the caller.
    Resume { args: Vec<String> },
    // Turn is sent to the engine as the full line, with a user block shown first.
    Import { line: String, arg: String },
    Model { line: String, name: String },
    Rotate { line: String },
    Clear,
    Passthrough { line: String },
    // /mcp and /chrome change the MCP list or --chrome, so the engine (not the child) runs them: the caller submits
    // the raw line. Args are the words after the command.
    Mcp { args: Vec<String> },
    Chrome { arg: String },
    // Caller shows UPDATE_START_NOTE, then runs the check off the UI thread.
    Update,
    // Caller shows the checking note, then runs doctor::checks_now() off the UI thread (render as Wake::Note).
    Doctor,
    SetMode(PermMode),
    // Args after /notes-gc. The caller runs notes_gc::slash_text in the current folder and shows the line.
    NotesGc { args: Vec<String> },
}

pub fn mouse_note(on: bool) -> &'static str {
    if on {
        "mouse wheel scroll ON (shift+drag selects text in most terminals)"
    } else {
        "mouse OFF: text selection works; scroll with pgup/pgdn, shift+up/down"
    }
}

// tui.go:1057-1063 (runSlash /help). One "%-8s %s" row per command, then the key line.
pub fn help_text() -> String {
    let mut rows: Vec<String> = SLASH_CMDS
        .iter()
        .map(|c| format!("{:<8} {}", c.name, c.desc))
        .collect();
    rows.push(HELP_KEYS.to_string());
    rows.join("\n")
}

// tui.go:1071-1079 (/status). Empty session id shows "-". Session id is cut to 8 chars.
pub fn status_line(ctx: &Ctx) -> String {
    let sid = match ctx.session_id {
        Some(s) if !s.is_empty() => s.chars().take(8).collect::<String>(),
        _ => "-".to_string(),
    };
    format!(
        "model {} · ctx {}/{} · rotations {} · session {}",
        ctx.model,
        commas(ctx.last_ctx),
        commas(ctx.threshold),
        ctx.rotations,
        sid
    )
}

// repl.go:122 (commas): thousands separators.
pub fn commas(n: u64) -> String {
    let s = n.to_string();
    let len = s.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// tui.go:1080 (/model with no args).
pub fn model_note(model: &str) -> String {
    format!(
        "model {}  (switch: /model <name>, hands off context to the new session)",
        model
    )
}

// tui.go:1145-1155 (/mode with no args).
pub fn mode_note(mode: PermMode) -> String {
    format!(
        "mode {}  (default | acceptEdits | plan | auto; shift+tab cycles)",
        mode.name()
    )
}

// tui.go:1156 (/version).
pub fn version_note(chaude: &str, claude: &str) -> String {
    format!("chaude {} · Claude Code {}", chaude, claude)
}

// version.go:23-36 claudeVersion: `claude --version`, looked up once, 3s cap, "unknown" when missing,
// failing, or timing out.
pub fn claude_version() -> &'static str {
    static CLAUDE_VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CLAUDE_VERSION.get_or_init(|| {
        let bin = crate::osenv::resolve_bin("claude");
        let Ok(mut child) = std::process::Command::new(bin)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
        else {
            return "unknown".to_string();
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return "unknown".to_string();
                }
            }
        }
        let mut out = String::new();
        if let Some(mut stdout) = child.stdout.take() {
            use std::io::Read;
            let _ = stdout.read_to_string(&mut out);
        }
        let v = out.trim();
        if v.is_empty() {
            "unknown".to_string()
        } else {
            v.to_string()
        }
    })
}

// tui.go:974-986 (suggestions). Empty when the input is not a slash word, has a space or tab,
// or while busy or a permission prompt is open.
pub fn suggestions(input: &str, busy: bool, perm_open: bool) -> Vec<&'static SlashCmd> {
    if !input.starts_with('/') || input.contains([' ', '\t']) || busy || perm_open {
        return Vec::new();
    }
    SLASH_CMDS
        .iter()
        .filter(|c| c.name.starts_with(input))
        .collect()
}

// tui.go:712-716 (tab key): the selected suggestion (clamped) plus a trailing space.
pub fn complete(input: &str, sel: usize, busy: bool, perm_open: bool) -> Option<String> {
    let sg = suggestions(input, busy, perm_open);
    if sg.is_empty() {
        return None;
    }
    Some(format!("{} ", sg[sel.min(sg.len() - 1)].name))
}

// tui.go:796 (busy gate) and runSlash (tui.go:1051). None means plain text, not a command.
pub fn dispatch(line: &str, ctx: &Ctx) -> SlashOutcome {
    let line = line.trim();
    if !line.starts_with('/') {
        return SlashOutcome::SendPrompt;
    }
    let f: Vec<&str> = line.split_whitespace().collect();
    let name = f[0];
    let args = &f[1..];
    let first = args.first().copied();

    if ctx.busy && name != "/usage" && !BUSY_OK.contains(&name) {
        return SlashOutcome::Note(busy_slash_msg());
    }

    match name {
        "/quit" | "/exit" => SlashOutcome::Quit,
        "/help" => SlashOutcome::Note(help_text()),
        "/mouse" => SlashOutcome::ToggleMouse,
        "/status" => SlashOutcome::Note(status_line(ctx)),
        "/model" => match first {
            None => SlashOutcome::Note(model_note(ctx.model)),
            Some(name) => SlashOutcome::Model {
                line: line.to_string(),
                name: name.to_string(),
            },
        },
        "/settings" => SlashOutcome::OpenSettings,
        "/lang" => match first {
            None => SlashOutcome::OpenLang,
            Some(s) => match i18n::pref_code(s) {
                Some(code) => SlashOutcome::SetLang(code.to_string()),
                None => SlashOutcome::Note(i18n::tf(Msg::LangInvalid, &[&s])),
            },
        },
        "/resume" => SlashOutcome::Resume {
            args: args.iter().map(|s| s.to_string()).collect(),
        },
        "/view" => SlashOutcome::OpenView {
            arg: first.unwrap_or("").to_string(),
        },
        // repl.go:1399-1401: the engine side defaults to "latest".
        "/import" => SlashOutcome::Import {
            line: line.to_string(),
            arg: first.unwrap_or("latest").to_string(),
        },
        "/mode" => match first {
            None => SlashOutcome::Note(mode_note(ctx.mode)),
            Some(s) => match parse_mode(s) {
                Some(p) => SlashOutcome::SetMode(p),
                None => SlashOutcome::Note(format!(
                    "unknown mode {} (default | acceptEdits | plan | auto)",
                    s
                )),
            },
        },
        "/version" => SlashOutcome::Note(version_note(ctx.chaude_version, claude_version())),
        "/update" => SlashOutcome::Update,
        "/doctor" => SlashOutcome::Doctor,
        "/notes-gc" => SlashOutcome::NotesGc {
            args: args.iter().map(|s| s.to_string()).collect(),
        },
        "/usage" => SlashOutcome::OpenUsage,
        "/rewind" => SlashOutcome::OpenRewind,
        "/clear" => SlashOutcome::Clear,
        "/rotate" => SlashOutcome::Rotate {
            line: line.to_string(),
        },
        "/mcp" => SlashOutcome::Mcp {
            args: args.iter().map(|s| s.to_string()).collect(),
        },
        "/chrome" => SlashOutcome::Chrome {
            arg: first.unwrap_or("").to_string(),
        },
        n if PASSTHROUGH.contains(&n) => SlashOutcome::Passthrough {
            line: line.to_string(),
        },
        n if UNSUPPORTED.contains(&n) => SlashOutcome::Note(format!(
            "{} is interactive-only in claude and not supported in this REPL",
            n
        )),
        n => SlashOutcome::Note(format!("unknown command {} (try /help)", n)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(busy: bool) -> Ctx<'static> {
        Ctx {
            model: "opus",
            last_ctx: 12345,
            threshold: 150000,
            rotations: 2,
            session_id: Some("abcdef0123456789"),
            mode: PermMode::Default,
            chaude_version: "9.9.9",
            busy,
        }
    }

    // Port of busyslash_test.go TestBusySlashAllowedAndRefused.
    #[test]
    fn busy_allows_read_only_and_refuses_conversation_commands() {
        for c in ["/version", "/usage", "/help", "/mode"] {
            let d = dispatch(c, &ctx(true));
            assert_ne!(
                d,
                SlashOutcome::Note(busy_slash_msg()),
                "{c} refused while busy"
            );
        }
        for c in ["/resume", "/clear", "/rotate", "/model sonnet", "/cost"] {
            assert_eq!(
                dispatch(c, &ctx(true)),
                SlashOutcome::Note(busy_slash_msg()),
                "{c} not refused while busy"
            );
        }
    }

    // Port of busyslash_test.go TestVersionNoteShowsChaudeVersion.
    #[test]
    fn version_note_shows_chaude_version() {
        assert_eq!(
            version_note("9.9.9", "1.2.3"),
            "chaude 9.9.9 · Claude Code 1.2.3"
        );
        let SlashOutcome::Note(s) = dispatch("/version", &ctx(false)) else {
            panic!("/version must be a local Note");
        };
        assert!(s.starts_with("chaude 9.9.9 · Claude Code "), "{s}");
        assert!(!claude_version().is_empty());
    }

    // Port of usagebusy_test.go TestUsageSlashAcceptedWhileBusy.
    #[test]
    fn usage_is_accepted_while_busy() {
        assert_eq!(dispatch("/usage", &ctx(true)), SlashOutcome::OpenUsage);
    }

    // Port of usagebusy_test.go TestUsageAllowedWhileBusy: /exit is refused while busy, and the Go literal matches.
    #[test]
    fn exit_is_refused_while_busy_and_message_matches_go() {
        assert_eq!(
            dispatch("/exit", &ctx(true)),
            SlashOutcome::Note(busy_slash_msg())
        );
        assert_eq!(
            busy_slash_msg(),
            "생각 중에는 /usage, /version, /help, /status, /mode, /mouse, /view 만 사용할 수 있습니다. 답변이 끝난 뒤 다시 입력해 주세요."
        );
    }

    #[test]
    fn plain_text_is_not_a_command() {
        assert_eq!(
            dispatch("hello /help", &ctx(false)),
            SlashOutcome::SendPrompt
        );
        assert_eq!(dispatch("  ", &ctx(false)), SlashOutcome::SendPrompt);
    }

    #[test]
    fn exit_and_quit_quit() {
        assert_eq!(dispatch("/exit", &ctx(false)), SlashOutcome::Quit);
        assert_eq!(dispatch(" /quit ", &ctx(false)), SlashOutcome::Quit);
    }

    #[test]
    fn status_shows_commas_and_truncated_session() {
        assert_eq!(
            dispatch("/status", &ctx(false)),
            SlashOutcome::Note(
                "model opus · ctx 12,345/150,000 · rotations 2 · session abcdef01".to_string()
            )
        );
        let mut c = ctx(false);
        c.session_id = None;
        assert!(status_line(&c).ends_with("session -"));
    }

    #[test]
    fn model_without_args_shows_note_and_with_args_switches() {
        assert_eq!(
            dispatch("/model", &ctx(false)),
            SlashOutcome::Note(
                "model opus  (switch: /model <name>, hands off context to the new session)"
                    .to_string()
            )
        );
        assert_eq!(
            dispatch("/model sonnet", &ctx(false)),
            SlashOutcome::Model {
                line: "/model sonnet".to_string(),
                name: "sonnet".to_string()
            }
        );
    }

    #[test]
    fn lang_without_args_opens_picker_and_with_args_sets_or_refuses() {
        assert_eq!(dispatch("/lang", &ctx(false)), SlashOutcome::OpenLang);
        assert_eq!(
            dispatch("/lang EN", &ctx(false)),
            SlashOutcome::SetLang("en".into())
        );
        assert_eq!(
            dispatch("/lang ko-KR", &ctx(false)),
            SlashOutcome::SetLang("ko".into())
        );
        assert_eq!(
            dispatch("/lang auto", &ctx(false)),
            SlashOutcome::SetLang("auto".into())
        );
        assert_eq!(
            dispatch("/lang fr", &ctx(false)),
            SlashOutcome::Note(i18n::tf(Msg::LangInvalid, &[&"fr"]))
        );
        assert_eq!(
            dispatch("/lang en", &ctx(true)),
            SlashOutcome::SetLang("en".into())
        );
    }

    #[test]
    fn view_and_import_default_args() {
        assert_eq!(
            dispatch("/view", &ctx(false)),
            SlashOutcome::OpenView { arg: String::new() }
        );
        assert_eq!(
            dispatch("/view ab12", &ctx(false)),
            SlashOutcome::OpenView {
                arg: "ab12".to_string()
            }
        );
        assert_eq!(
            dispatch("/import", &ctx(false)),
            SlashOutcome::Import {
                line: "/import".to_string(),
                arg: "latest".to_string()
            }
        );
    }

    #[test]
    fn resume_passes_raw_args() {
        assert_eq!(
            dispatch("/resume claude foo bar", &ctx(false)),
            SlashOutcome::Resume {
                args: vec!["claude".into(), "foo".into(), "bar".into()]
            }
        );
    }

    #[test]
    fn mode_no_args_set_and_unknown() {
        assert_eq!(
            dispatch("/mode", &ctx(false)),
            SlashOutcome::Note(
                "mode default  (default | acceptEdits | plan | auto; shift+tab cycles)".to_string()
            )
        );
        assert_eq!(
            dispatch("/mode PLAN", &ctx(false)),
            SlashOutcome::SetMode(PermMode::Plan)
        );
        assert_eq!(
            dispatch("/mode accept", &ctx(false)),
            SlashOutcome::SetMode(PermMode::AcceptEdits)
        );
        assert_eq!(
            dispatch("/mode nope", &ctx(false)),
            SlashOutcome::Note(
                "unknown mode nope (default | acceptEdits | plan | auto)".to_string()
            )
        );
    }

    #[test]
    fn mode_cycles_like_go_next() {
        let mut m = PermMode::Default;
        let names: Vec<&str> = (0..5)
            .map(|_| {
                m = m.next();
                m.name()
            })
            .collect();
        assert_eq!(
            names,
            ["acceptEdits", "plan", "auto", "default", "acceptEdits"]
        );
    }

    #[test]
    fn passthrough_and_turn_commands_map_to_effects() {
        for c in [
            "/cost", "/context", "/compact", "/config", "/agents", "/init", "/review",
        ] {
            assert_eq!(
                dispatch(c, &ctx(false)),
                SlashOutcome::Passthrough {
                    line: c.to_string()
                },
                "{c}"
            );
        }
        assert_eq!(
            dispatch("/mcp add fs npx -y srv", &ctx(false)),
            SlashOutcome::Mcp {
                args: ["add", "fs", "npx", "-y", "srv"]
                    .map(str::to_string)
                    .to_vec()
            }
        );
        assert_eq!(
            dispatch("/mcp", &ctx(false)),
            SlashOutcome::Mcp { args: vec![] }
        );
        assert_eq!(
            dispatch("/chrome on", &ctx(false)),
            SlashOutcome::Chrome {
                arg: "on".to_string()
            }
        );
        assert_eq!(
            dispatch("/chrome", &ctx(false)),
            SlashOutcome::Chrome { arg: String::new() }
        );
        assert!(
            SLASH_CMDS.iter().any(|c| c.name == "/chrome"),
            "/chrome is listed"
        );
        assert_eq!(dispatch("/clear", &ctx(false)), SlashOutcome::Clear);
        assert_eq!(
            dispatch("/rotate", &ctx(false)),
            SlashOutcome::Rotate {
                line: "/rotate".to_string()
            }
        );
        assert_eq!(dispatch("/update", &ctx(false)), SlashOutcome::Update);
        assert_eq!(dispatch("/doctor", &ctx(false)), SlashOutcome::Doctor);
        assert_eq!(dispatch("/doctor", &ctx(true)), SlashOutcome::Doctor);
        assert_eq!(
            dispatch("/settings", &ctx(false)),
            SlashOutcome::OpenSettings
        );
        assert_eq!(dispatch("/usage", &ctx(false)), SlashOutcome::OpenUsage);
        // /rewind opens the picker when idle, is listed for completion, and is refused while a turn runs.
        assert_eq!(dispatch("/rewind", &ctx(false)), SlashOutcome::OpenRewind);
        assert!(SLASH_CMDS.iter().any(|c| c.name == "/rewind"));
        assert_eq!(
            dispatch("/rewind", &ctx(true)),
            SlashOutcome::Note(busy_slash_msg())
        );
        assert_eq!(dispatch("/mouse", &ctx(false)), SlashOutcome::ToggleMouse);
    }

    #[test]
    fn unknown_and_unsupported_commands_note() {
        assert_eq!(
            dispatch("/nope", &ctx(false)),
            SlashOutcome::Note("unknown command /nope (try /help)".to_string())
        );
        assert_eq!(
            dispatch("/memory", &ctx(false)),
            SlashOutcome::Note(
                "/memory is interactive-only in claude and not supported in this REPL".to_string()
            )
        );
    }

    #[test]
    fn suggestions_filter_by_prefix_and_hide_when_blocked() {
        let names: Vec<&str> = suggestions("/re", false, false)
            .iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["/resume", "/rewind", "/review"]);
        let names: Vec<&str> = suggestions("/ro", false, false)
            .iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["/rotate"]);
        assert_eq!(suggestions("/", false, false).len(), SLASH_CMDS.len());
        assert!(suggestions("/mo ", false, false).is_empty());
        assert!(suggestions("hi", false, false).is_empty());
        assert!(suggestions("/", true, false).is_empty());
        assert!(suggestions("/", false, true).is_empty());
    }

    #[test]
    fn tab_completes_selected_suggestion_with_space() {
        assert_eq!(
            complete("/mo", 0, false, false),
            Some("/model ".to_string())
        );
        assert_eq!(complete("/mo", 1, false, false), Some("/mode ".to_string()));
        assert_eq!(
            complete("/mo", 9, false, false),
            Some("/mouse ".to_string())
        );
        assert_eq!(complete("/zz", 0, false, false), None);
    }

    #[test]
    fn help_text_lists_every_command_then_keys() {
        let h = help_text();
        let lines: Vec<&str> = h.split('\n').collect();
        assert_eq!(lines.len(), SLASH_CMDS.len() + 1);
        assert_eq!(lines[0], "/help    show commands and keys");
        assert_eq!(lines[SLASH_CMDS.len()], HELP_KEYS);
    }

    #[test]
    fn mouse_notes_match_go() {
        assert_eq!(
            mouse_note(true),
            "mouse wheel scroll ON (shift+drag selects text in most terminals)"
        );
        assert_eq!(
            mouse_note(false),
            "mouse OFF: text selection works; scroll with pgup/pgdn, shift+up/down"
        );
    }

    #[test]
    fn commas_groups_thousands() {
        assert_eq!(commas(0), "0");
        assert_eq!(commas(999), "999");
        assert_eq!(commas(1000), "1,000");
        assert_eq!(commas(1234567), "1,234,567");
    }
}
