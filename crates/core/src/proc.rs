// One `claude -p` child in stream-json mode. Argv mirrors sessionArgs, env mirrors cleanEnv and withCacheTTL,
// stderr keeps only its last bytes (exit_note), so a child that exits early says why. The stdin frames match Send, RespondPermission and Interrupt
// in Go tree (v0.11.2) internal/harness/core.go. Owned types only: no lifetimes.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::error::Error;
use crate::tmp_layout;

// Same value as claudePermissionMode in core.go: chaude always launches claude in auto mode.
pub const PERMISSION_MODE: &str = "auto";

// What the stdout reader thread forwards: one trimmed non-empty line, then Eof when the child closes stdout.
#[derive(Debug)]
pub enum ProcMsg {
    Line(String),
    Eof,
}

// Go SessionOpts tool/prompt shape for resident children (sessionArgs). Default = plain main session.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shape {
    // Go Minimal: no tools, no MCP, no slash commands, no setting sources; the rule replaces the system prompt.
    pub minimal: bool,
    // Go Tools: --tools <list> when non-empty and not minimal.
    pub tools: String,
    // Go StrictMCP: --strict-mcp-config when not minimal.
    pub strict_mcp: bool,
    // Go NoSlash: --disable-slash-commands when not minimal.
    pub no_slash: bool,
    // Go Rule body: --system-prompt when minimal, else --append-system-prompt. Empty = none.
    pub rule: String,
    // Go residentMCPConfig: --mcp-config <file> for the main child when the resident coder tool is served.
    pub mcp_config: Option<PathBuf>,
    // /chrome on: --chrome when not minimal.
    pub chrome: bool,
}

#[derive(Debug, Clone)]
pub struct SpawnOpts {
    pub claude_bin: String,
    pub model: String,
    pub resume: Option<String>,
    pub cwd: Option<PathBuf>,
    // "1h" or "5m" pins the prompt cache TTL; anything else leaves the inherited env alone (Go: "" or "auto").
    pub cache_ttl: String,
    // Non-zero sets CLAUDE_CODE_AUTO_COMPACT_WINDOW for the child only.
    pub compact_window: u32,
    // Go --task-budget-usd; zero leaves the child without --max-budget-usd.
    pub max_budget_usd: f64,
    // Resident child shape (prompter/tui/coder). Default for the main session.
    pub shape: Shape,
    // Resident child (prompter, tui, coder): spawn sets CHAUDE_RESIDENT=1 so hooks do not guard it as the main session.
    pub resident: bool,
}

// Go --task-budget-usd also passes --max-budget-usd to the child as a backstop. Zero adds nothing.
pub fn budget_args(cap: f64) -> Vec<String> {
    if cap > 0.0 {
        vec!["--max-budget-usd".to_string(), cap.to_string()]
    } else {
        Vec::new()
    }
}

pub fn build_args(model: &str, resume: Option<&str>, shape: &Shape) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--model",
        model,
        "--permission-mode",
        PERMISSION_MODE,
        "--permission-prompt-tool",
        "stdio",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if let Some(id) = resume
        && !id.is_empty()
    {
        args.push("--resume".to_string());
        args.push(id.to_string());
    }
    // The chaude language wins over the user's Claude Code `language` setting (flag settings outrank user settings).
    args.push("--settings".to_string());
    args.push(format!(
        r#"{{"language":"{}"}}"#,
        crate::i18n::current().claude_name()
    ));
    // Same order as Go sessionArgs: tool/MCP/slash block, then the rule.
    if shape.minimal {
        args.extend(
            [
                "--tools",
                "",
                "--strict-mcp-config",
                "--disable-slash-commands",
                "--setting-sources",
                "",
            ]
            .map(str::to_string),
        );
    } else {
        if let Some(path) = &shape.mcp_config {
            args.push("--mcp-config".to_string());
            args.push(path.display().to_string());
        }
        if !shape.tools.is_empty() {
            args.push("--tools".to_string());
            args.push(shape.tools.clone());
        }
        if shape.strict_mcp {
            args.push("--strict-mcp-config".to_string());
        }
        if shape.no_slash {
            args.push("--disable-slash-commands".to_string());
        }
        if shape.chrome {
            args.push("--chrome".to_string());
        }
    }
    if !shape.rule.is_empty() {
        let flag = if shape.minimal {
            "--system-prompt"
        } else {
            "--append-system-prompt"
        };
        args.push(flag.to_string());
        args.push(shape.rule.clone());
    }
    args
}

// Env delta applied on top of the inherited environment (Go: cleanEnv + withCacheTTL).
fn apply_env(cmd: &mut Command, compact_window: u32, cache_ttl: &str) {
    // ANTHROPIC_API_KEY must be absent: with -p a key silently switches billing to the API.
    cmd.env_remove("ANTHROPIC_API_KEY");
    // chaude marks its claude children: the project hooks exit silently without CHAUDE=1, so a plain `claude` in the
    // same project keeps stock behavior.
    cmd.env("CHAUDE", "1");
    // Moved here from .claude/settings.json "env" for the same reason: plain claude gets none of them.
    for (k, v) in [
        ("CLAUDE_CODE_SUBAGENT_MODEL", "haiku"),
        ("CLAUDE_CODE_FILE_READ_MAX_OUTPUT_TOKENS", "8000"),
        ("BASH_MAX_OUTPUT_LENGTH", "12000"),
        ("MAX_MCP_OUTPUT_TOKENS", "10000"),
        ("LEAN_RESET_AT", "0"),
        ("CLAUDE_CODE_MAX_SUBAGENT_SPAWN_DEPTH", "2"),
    ] {
        cmd.env(k, v);
    }
    if compact_window != 0 {
        cmd.env(
            "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
            compact_window.to_string(),
        );
    }
    if cache_ttl == "1h" || cache_ttl == "5m" {
        cmd.env("CLAUDE_CODE_PROMPT_CACHE_TTL", cache_ttl);
    }
}

// Go /usage (usageRaw): a separate `claude -p /usage --output-format json` run in cwd's notes/tmp/test dir, so it
// never touches the session. Returns the JSON `result` text. Not charged to the budget (Go never calls chargeOneShot).
// The run dir is test/usage-<pid>, removed after the run. Both callers share this pid, so runs take USAGE_RUN in turn.
static USAGE_RUN: Mutex<()> = Mutex::new(());

pub fn one_shot_usage(claude_bin: &str, cwd: &Path) -> Result<String, Error> {
    let _turn = USAGE_RUN.lock().unwrap_or_else(|e| e.into_inner());
    let run_dir = tmp_layout::test_dir(cwd).join(format!("usage-{}", std::process::id()));
    fs::create_dir_all(&run_dir)
        .map_err(|e| Error::Msg(format!("usage: {}: {e}", run_dir.display())))?;
    let mut cmd = Command::new(claude_bin);
    cmd.args([
        "-p",
        "/usage",
        "--output-format",
        "json",
        "--no-session-persistence",
    ])
    .current_dir(&run_dir)
    .stdin(Stdio::null())
    .stderr(Stdio::null());
    apply_env(&mut cmd, 0, "");
    let out = cmd.output();
    let _ = fs::remove_dir_all(&run_dir);
    let out = out.map_err(|e| Error::Msg(format!("usage: {e}")))?;
    let v: Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| Error::Msg(format!("usage: bad json: {e}")))?;
    v.get("result")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| Error::Msg("usage: no result".to_string()))
}

// Last bytes of claude's stderr kept for exit_note.
const STDERR_TAIL: usize = 4096;

pub struct ClaudeProc {
    child: Child,
    // None once finish() has closed the child's stdin.
    stdin: Option<ChildStdin>,
    stderr: Arc<Mutex<Vec<u8>>>,
    // Set by the stderr thread at its EOF, so exit_note reads the tail only once it is complete.
    stderr_done: Arc<AtomicBool>,
}

// Every drop path reaps the child (quit, panic unwind, a dropped slot). After finish() or kill() the child is
// already reaped, so this second kill is a no-op.
impl Drop for ClaudeProc {
    fn drop(&mut self) {
        self.kill();
    }
}

// Spawns claude and a thread that forwards each stdout line as wrap(ProcMsg::Line), then wrap(ProcMsg::Eof).
// The caller picks T so the forwarded messages can share the engine's input channel.
pub fn spawn<T: Send + 'static>(
    opts: &SpawnOpts,
    tx: Sender<T>,
    wrap: impl Fn(ProcMsg) -> T + Send + 'static,
) -> io::Result<ClaudeProc> {
    let mut cmd = Command::new(&opts.claude_bin);
    cmd.args(build_args(&opts.model, opts.resume.as_deref(), &opts.shape))
        .args(budget_args(opts.max_budget_usd))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = &opts.cwd {
        cmd.current_dir(dir);
    }
    apply_env(&mut cmd, opts.compact_window, &opts.cache_ttl);
    if opts.resident {
        cmd.env("CHAUDE_RESIDENT", "1");
    }
    let mut child = cmd.spawn()?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("claude stdin not piped"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("claude stdout not piped"))?;
    let mut err = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("claude stderr not piped"))?;
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let stderr_done = Arc::new(AtomicBool::new(false));
    let (tail, done) = (stderr.clone(), stderr_done.clone());
    thread::spawn(move || {
        let mut buf = [0u8; 1024];
        while let Ok(n) = err.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut t = tail.lock().unwrap_or_else(|e| e.into_inner());
            t.extend_from_slice(&buf[..n]);
            let over = t.len().saturating_sub(STDERR_TAIL);
            t.drain(..over);
        }
        done.store(true, Ordering::SeqCst);
    });
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            if tx.send(wrap(ProcMsg::Line(t.to_string()))).is_err() {
                return;
            }
        }
        let _ = tx.send(wrap(ProcMsg::Eof));
    });
    Ok(ClaudeProc {
        child,
        stdin: Some(stdin),
        stderr,
        stderr_done,
    })
}

impl ClaudeProc {
    // One user message frame (Go: sendFrame).
    pub fn write_user(&mut self, text: &str) -> io::Result<()> {
        self.write_frame(&json!({"type": "user", "message": {"role": "user", "content": text}}))
    }

    // Answer to a can_use_tool control_request (Go: RespondPermission). Empty message becomes "denied by user".
    pub fn write_permission(
        &mut self,
        request_id: &str,
        allow: bool,
        input: Value,
        message: &str,
    ) -> io::Result<()> {
        let body = if allow {
            let input = if input.is_null() { json!({}) } else { input };
            json!({"behavior": "allow", "updatedInput": input})
        } else {
            let msg = if message.is_empty() {
                "denied by user"
            } else {
                message
            };
            json!({"behavior": "deny", "message": msg})
        };
        self.write_frame(&json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": request_id, "response": body}
        }))
    }

    // Error reply to a control_request chaude does not handle, so the child does not wait for it.
    pub fn write_error(&mut self, request_id: &str, error: &str) -> io::Result<()> {
        self.write_frame(&json!({
            "type": "control_response",
            "response": {"subtype": "error", "request_id": request_id, "error": error}
        }))
    }

    // Interrupt control_request (Go: Interrupt). Returns the request_id that was sent.
    pub fn write_interrupt(&mut self) -> io::Result<String> {
        let id = new_request_id();
        self.write_frame(&json!({
            "type": "control_request",
            "request_id": id,
            "request": {"subtype": "interrupt"}
        }))?;
        Ok(id)
    }

    // OS pid of the claude child (handoff child_pids).
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    // Quit path: closes stdin (EOF lets claude flush its transcript), waits up to `wait` for a clean exit,
    // then kills and reaps the child.
    pub fn finish(&mut self, wait: Duration) {
        self.stdin = None;
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        self.kill();
    }

    // Why the child ended: its exit status and the last stderr bytes. Reaps the child, so call it after the
    // child's stdout hit EOF and before kill().
    pub fn exit_note(&mut self) -> String {
        let status = match self.child.wait() {
            Ok(s) => s.to_string(),
            Err(e) => format!("wait failed: {e}"),
        };
        let deadline = Instant::now() + Duration::from_millis(200);
        while !self.stderr_done.load(Ordering::SeqCst) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        let tail = {
            let t = self.stderr.lock().unwrap_or_else(|e| e.into_inner());
            String::from_utf8_lossy(&t).trim().to_string()
        };
        if tail.is_empty() {
            status
        } else {
            format!("{status}: {tail}")
        }
    }

    // Kills the child and reaps it. Errors are ignored: the child may already have exited.
    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn write_frame(&mut self, v: &Value) -> io::Result<()> {
        let mut s = serde_json::to_string(v).map_err(io::Error::other)?;
        s.push('\n');
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::other("claude stdin closed"))?;
        stdin.write_all(s.as_bytes())?;
        stdin.flush()
    }
}

static REQUEST_SEQ: AtomicU64 = AtomicU64::new(0);

// UUID-shaped id like newUUID in core.go. Uniqueness per process is all the protocol needs.
fn new_request_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = REQUEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let mix = nanos ^ seq.rotate_left(17) ^ u64::from(std::process::id()).rotate_left(41);
    format!(
        "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
        (mix >> 32) as u32,
        mix & 0xffff,
        seq & 0xfff,
        (seq >> 12) & 0xfff,
        mix & 0xffff_ffff_ffff
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_args_only_when_cap_is_set() {
        assert!(budget_args(0.0).is_empty());
        assert_eq!(budget_args(0.5), ["--max-budget-usd", "0.5"]);
    }

    #[test]
    fn budget_args_append_after_rule_flag() {
        // Go TestBudgetExtraAppends: rule args come first, then the budget cap is appended.
        let shape = Shape {
            rule: "be brief".to_string(),
            ..Shape::default()
        };
        let mut a = build_args("opus", None, &shape);
        a.extend(budget_args(0.5));
        let n = a.len();
        assert_eq!(
            a[n - 4..],
            [
                "--append-system-prompt",
                "be brief",
                "--max-budget-usd",
                "0.5"
            ]
        );

        let mut off = build_args("opus", None, &shape);
        off.extend(budget_args(0.0));
        assert!(!off.iter().any(|s| s == "--max-budget-usd"));
        assert_eq!(off[off.len() - 2..], ["--append-system-prompt", "be brief"]);
    }

    #[test]
    fn args_match_go_session_defaults() {
        let a = build_args("opus", None, &Shape::default());
        let want = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--model",
            "opus",
            "--permission-mode",
            "auto",
            "--permission-prompt-tool",
            "stdio",
            "--settings",
            r#"{"language":"korean"}"#,
        ];
        assert_eq!(a, want);
    }

    #[test]
    fn resume_is_appended_only_when_set() {
        let a = build_args("opus", Some("abc"), &Shape::default());
        let at = a.iter().position(|s| s == "--resume").unwrap();
        assert_eq!(a[at..at + 2], ["--resume".to_string(), "abc".to_string()]);
        assert_eq!(
            build_args("opus", Some(""), &Shape::default()).len(),
            build_args("opus", None, &Shape::default()).len()
        );
    }

    // /chrome on adds --chrome to a plain main child, and never to a minimal (resident) one.
    #[test]
    fn chrome_flag_only_on_non_minimal_child() {
        let on = Shape {
            chrome: true,
            ..Shape::default()
        };
        assert!(build_args("opus", None, &on).contains(&"--chrome".to_string()));
        assert!(!build_args("opus", None, &Shape::default()).contains(&"--chrome".to_string()));
        let minimal = Shape {
            minimal: true,
            chrome: true,
            ..Shape::default()
        };
        assert!(!build_args("haiku", None, &minimal).contains(&"--chrome".to_string()));
    }

    #[test]
    fn resident_shape_args_match_go_session_args() {
        let minimal = Shape {
            minimal: true,
            rule: "RULE".into(),
            ..Shape::default()
        };
        let a = build_args("haiku", None, &minimal);
        assert_eq!(
            a[a.len() - 8..],
            [
                "--tools",
                "",
                "--strict-mcp-config",
                "--disable-slash-commands",
                "--setting-sources",
                "",
                "--system-prompt",
                "RULE",
            ]
        );
        let coder = Shape {
            tools: "Read,Edit".into(),
            strict_mcp: true,
            no_slash: true,
            rule: "AGENT".into(),
            ..Shape::default()
        };
        let a = build_args("haiku", None, &coder);
        let tail = [
            "--tools",
            "Read,Edit",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--append-system-prompt",
            "AGENT",
        ];
        assert_eq!(a[a.len() - tail.len()..], tail);
    }

    #[test]
    fn mcp_config_flag_only_when_set() {
        let main = Shape {
            strict_mcp: true,
            mcp_config: Some(PathBuf::from("/tmp/mcp.json")),
            rule: "RULE".into(),
            ..Shape::default()
        };
        let a = build_args("haiku", None, &main);
        let at = a.iter().position(|x| x == "--mcp-config").expect("flag");
        assert_eq!(a[at + 1], "/tmp/mcp.json");
        let plain = build_args("haiku", None, &Shape::default());
        assert!(!plain.iter().any(|x| x == "--mcp-config"));
        let minimal = Shape {
            minimal: true,
            mcp_config: Some(PathBuf::from("/tmp/mcp.json")),
            ..Shape::default()
        };
        assert!(
            !build_args("haiku", None, &minimal)
                .iter()
                .any(|x| x == "--mcp-config")
        );
    }

    #[test]
    fn request_ids_are_unique_and_uuid_shaped() {
        let a = new_request_id();
        let b = new_request_id();
        assert_ne!(a, b);
        assert_eq!(a.len(), 36);
        assert_eq!(a.matches('-').count(), 4);
    }

    // Go drain.consume (drain_test.go TestDrainConsumeDenies): the deny answer reaches the child's stdin as a
    // control_response. Proxy: runs `cat` as the child and reads the frame back. The drain_deny/drain_event log is
    // covered end to end by drained_child_prompt_is_denied_and_lines_are_logged (tests/engine.rs).
    #[test]
    fn drain_deny_frame_reaches_child_stdin() {
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut p = ClaudeProc {
            child,
            stdin: Some(stdin),
            stderr: Arc::new(Mutex::new(Vec::new())),
            stderr_done: Arc::new(AtomicBool::new(true)),
        };
        p.write_permission("r1", false, Value::Null, "denied: session is draining")
            .unwrap();
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["type"], "control_response");
        assert_eq!(v["response"]["request_id"], "r1");
        assert_eq!(v["response"]["response"]["behavior"], "deny");
        assert_eq!(
            v["response"]["response"]["message"],
            "denied: session is draining"
        );
        p.kill();
    }

    // Mid-turn interjection: the typed text reaches the running child's stdin as one user frame (proxy: `cat`).
    #[test]
    fn interjection_frame_reaches_child_stdin() {
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut p = ClaudeProc {
            child,
            stdin: Some(stdin),
            stderr: Arc::new(Mutex::new(Vec::new())),
            stderr_done: Arc::new(AtomicBool::new(true)),
        };
        p.write_user("use the other file").unwrap();
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["type"], "user");
        assert_eq!(v["message"]["role"], "user");
        assert_eq!(v["message"]["content"], "use the other file");
        p.kill();
    }

    // S14: a ClaudeProc dropped during a panic unwind still reaps its child.
    #[cfg(unix)]
    #[test]
    fn drop_during_panic_reaps_child() {
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let stdin = child.stdin.take().unwrap();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _p = ClaudeProc {
                child,
                stdin: Some(stdin),
                stderr: Arc::new(Mutex::new(Vec::new())),
                stderr_done: Arc::new(AtomicBool::new(true)),
            };
            panic!("unwind with a live child");
        }));
        assert!(res.is_err());
        assert!(
            !crate::handoff::pid_alive(pid),
            "child {pid} outlived its ClaudeProc"
        );
    }

    // Quit path: finish() closes stdin so a child that flushes on EOF writes its transcript before it is killed.
    // Fake child: `cat` drains stdin until EOF, then the shell appends one line to the file passed as $1.
    #[cfg(unix)]
    #[test]
    fn finish_lets_child_flush_on_stdin_eof() {
        let dir = std::env::temp_dir().join(format!("chaude-finish-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("transcript.jsonl");
        let mut child = Command::new("sh")
            .arg("-c")
            .arg("cat > /dev/null; echo flushed >> \"$1\"")
            .arg("sh")
            .arg(&out)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut p = ClaudeProc {
            child,
            stdin: Some(stdin),
            stderr: Arc::new(Mutex::new(Vec::new())),
            stderr_done: Arc::new(AtomicBool::new(true)),
        };
        p.finish(Duration::from_secs(10));
        let body = std::fs::read_to_string(&out).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(body.trim(), "flushed");
    }

    // Parity with Go harness cleanenv_test.go: TestCleanEnvDropsAPIKey. Checks the recorded env delta, not the
    // inherited environment, so it does not depend on the test runner's own env.
    #[test]
    fn apply_env_drops_api_key_and_sets_only_valid_ttl() {
        let mut cmd = Command::new("true");
        apply_env(&mut cmd, 0, "1h");
        let envs: Vec<(String, Option<String>)> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert!(envs.contains(&("ANTHROPIC_API_KEY".to_string(), None)));
        assert!(envs.contains(&(
            "CLAUDE_CODE_PROMPT_CACHE_TTL".to_string(),
            Some("1h".to_string())
        )));
        assert!(
            !envs
                .iter()
                .any(|(k, _)| k == "CLAUDE_CODE_AUTO_COMPACT_WINDOW")
        );

        // Go TestCleanEnv: the window entry carries the exact value; "auto" adds no TTL entry.
        let mut cmd = Command::new("true");
        apply_env(&mut cmd, 300_000, "auto");
        let envs: Vec<(String, Option<String>)> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert!(envs.contains(&(
            "CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_string(),
            Some("300000".to_string())
        )));
        assert!(
            !envs
                .iter()
                .any(|(k, _)| k == "CLAUDE_CODE_PROMPT_CACHE_TTL")
        );
    }

    #[cfg(unix)]
    #[test]
    fn one_shot_usage_runs_in_its_own_dir_and_removes_it() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = crate::testutil::TempDir::new("proc-usage");
        let cwd = tmp.path();
        let bin = cwd.join("fake-claude");
        let seen = cwd.join("seen.txt");
        let script = format!(
            "#!/bin/sh\npwd > '{}'\necho '{{\"result\":\"ok\"}}'\n",
            seen.display()
        );
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();

        let got = one_shot_usage(bin.to_str().unwrap(), cwd);

        assert_eq!(got.as_deref().ok(), Some("ok"));
        let dir = format!("usage-{}", std::process::id());
        let ran_in = fs::read_to_string(&seen).unwrap();
        assert!(
            ran_in.trim_end().ends_with(&format!("test/{dir}")),
            "ran in {ran_in}"
        );
        assert!(!tmp_layout::test_dir(cwd).join(&dir).exists());
    }

    // A child that exits before answering (bad --resume) must say why: exit status and its stderr, not a bare
    // "claude exited".
    #[cfg(unix)]
    #[test]
    fn exit_note_carries_the_exit_status_and_stderr() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = crate::testutil::TempDir::new("proc-exit-note");
        let bin = tmp.path().join("fake-claude");
        let script = "#!/bin/sh\necho 'No conversation found with session ID: s1' >&2\nexit 1\n";
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let opts = SpawnOpts {
            claude_bin: bin.to_string_lossy().into_owned(),
            model: "opus".to_string(),
            resume: Some("s1".to_string()),
            cwd: Some(tmp.path().to_path_buf()),
            cache_ttl: String::new(),
            compact_window: 0,
            max_budget_usd: 0.0,
            shape: Shape::default(),
            resident: false,
        };
        let (tx, rx) = std::sync::mpsc::channel::<ProcMsg>();
        let mut p = spawn(&opts, tx, |m| m).unwrap();
        assert!(matches!(rx.recv().unwrap(), ProcMsg::Eof));

        let note = p.exit_note();
        p.kill();

        assert!(note.contains("exit status: 1"), "{note}");
        assert!(
            note.contains("No conversation found with session ID: s1"),
            "{note}"
        );
    }
}
