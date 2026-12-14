//! Text of the status bar, the agent rows and the transcript notices, shared by the TUI (cli tui/bar.rs) and the GUI.
//! Pure and width-free: callers clip to their own display width. Every word comes from core i18n for an explicit
//! language, so the TUI wrappers pass i18n::current() and tests can pin a language.

use std::time::Duration;

use crate::api::{AgentRow, CoderContext};
use crate::i18n::{self, Lang, Msg};
use crate::localtime::{clock_hhmm, clock_hhmmss};
use crate::rotate::HAIKU_THRESHOLD;
use crate::ui_state::{BarInput, TaskRow, TaskState};

// Spinner frames and step from tui.go:259-260 (spinner.Frames, FPS = 1/8 s).
const SPIN_FRAMES: [char; 6] = ['✻', '✽', '✶', '✲', '✢', '·'];
const SPIN_STEP: Duration = Duration::from_millis(125);

// Agent state (tui.go:1498-1501). The dot colour lives in the TUI because it is a terminal palette index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentState {
    Running,
    Done,
    Failed,
    Queued,
    Interrupted,
}

impl AgentState {
    pub fn label(self) -> &'static str {
        self.label_in(i18n::current())
    }

    pub fn label_in(self, lang: Lang) -> &'static str {
        let msg = match self {
            AgentState::Running => Msg::StateRunning,
            AgentState::Done => Msg::StateDone,
            AgentState::Failed => Msg::StateFailed,
            AgentState::Queued => Msg::StateQueued,
            AgentState::Interrupted => Msg::StateInterrupted,
        };
        i18n::text(lang, msg)
    }
}

// Template fill for an explicit language (i18n::tf reads the process language).
fn fill_in(lang: Lang, msg: Msg, args: &[&dyn std::fmt::Display]) -> String {
    i18n::fill(i18n::text(lang, msg), args)
}

// Go fmtK (repl.go:142-162): "0" to "999", then k or M with 2, 1 or 0 decimals by magnitude.
pub fn fmt_k(n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    let (unit, div) = if n >= 1_000_000 {
        ("M", 1_000_000)
    } else {
        ("k", 1_000)
    };
    let x = n / div;
    if x >= 100 {
        format!("{x}{unit}")
    } else if x >= 10 {
        format!("{x}.{}{unit}", (n / (div / 10)) % 10)
    } else {
        format!("{x}.{:02}{unit}", (n / (div / 100)) % 100)
    }
}

// Go fmtLimit (repl.go:164-169): whole thousands as "200k", otherwise fmtK.
pub fn fmt_limit(n: u64) -> String {
    if n >= 1_000 && n.is_multiple_of(1_000) {
        format!("{}k", n / 1_000)
    } else {
        fmt_k(n)
    }
}

pub fn fmt_secs(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m{:02}s", secs / 60, secs % 60)
    }
}

// Token count for the turn and task lines: "999", "12.3k", "1.2M".
pub fn fmt_tokens(n: u64) -> String {
    if n < 1_000 {
        n.to_string()
    } else if n < 1_000_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    }
}

// Spinner glyph for the time since the spinner started. Frames advance every 125 ms.
pub fn spinner_frame(elapsed: Duration) -> char {
    let step = (elapsed.as_millis() / SPIN_STEP.as_millis()) as usize;
    SPIN_FRAMES[step % SPIN_FRAMES.len()]
}

// Main row suffix while a turn runs: " · Mm SSs", then " · <last tool>" when known (mainStatusText tui.go:888-898).
// Unlike fmt_secs, the minutes field is always present.
pub fn elapsed_suffix(secs: u64, last_tool: &str) -> String {
    let mut s = format!(" · {}m{:02}s", secs / 60, secs % 60);
    if !last_tool.is_empty() {
        s.push_str(" · ");
        s.push_str(last_tool);
    }
    s
}

// Status line suffix after the context bar (statusLine tui.go:1193-1210): " · rot N", optional " · mode X"
// (None for the default mode), then " · agents N running" with " (bg M)" when some run in the background.
fn status_suffix(lang: Lang, rot: u32, mode: Option<&str>, fg: usize, bg: usize) -> String {
    let mut s = format!(" · {}", fill_in(lang, Msg::BarRot, &[&rot]));
    if let Some(m) = mode {
        s.push_str(&format!(" · {}", fill_in(lang, Msg::BarMode, &[&m])));
    }
    if fg + bg > 0 {
        s.push_str(&format!(
            " · {}",
            fill_in(lang, Msg::BarAgentsRunning, &[&(fg + bg)])
        ));
        if bg > 0 {
            s.push_str(&format!(" {}", fill_in(lang, Msg::BarBg, &[&bg])));
        }
    }
    s
}

// One running agent segment of the top row: " · agent <desc> <time>". An empty description leaves a double space,
// which the TUI uses to measure the fixed part of the segment.
pub fn agent_segment(lang: Lang, desc: &str, secs: u64) -> String {
    format!(
        " · {}",
        fill_in(lang, Msg::BarAgent, &[&desc, &fmt_secs(secs)])
    )
}

// Top status row before the agent segments: the running state, or held replies, else the idle row with the last
// turn's tokens. The spinner glyph leads the running forms.
pub fn top_text(lang: Lang, b: &BarInput, spinner: char) -> String {
    match (b.turn_secs, b.waiting) {
        (Some(s), Some(n)) => format!(
            "{spinner} {} {}",
            fill_in(lang, Msg::AgentsWaiting, &[&n]),
            fmt_secs(s)
        ),
        (None, Some(n)) => fill_in(lang, Msg::AgentsWaiting, &[&n]),
        (Some(s), None) => format!(
            "{spinner} {}",
            fill_in(lang, Msg::BarRunning, &[&fmt_secs(s)])
        ),
        (None, None) => match b.turn_tokens {
            Some((input, output, cache)) => format!(
                "{} · {}",
                i18n::text(lang, Msg::BarIdle),
                fill_in(
                    lang,
                    Msg::TurnTokens,
                    &[&fmt_tokens(input), &fmt_tokens(output), &fmt_tokens(cache)]
                )
            ),
            None => i18n::text(lang, Msg::BarIdle).to_string(),
        },
    }
}

// Bottom status row: M (main context), P/T/C (role contexts), the rate window, then the status suffix and the queue.
// Go statusLine + ctxBar (tui.go:1193); M from UiEvent::Status, P/T/C from UiEvent::RoleContext.
pub fn bottom_text(lang: Lang, b: &BarInput) -> String {
    let mode = Some(b.mode.as_str()).filter(|m| !m.is_empty() && *m != "default");
    let rate = b
        .rate
        .as_ref()
        .map(|r| format!(" · {r}"))
        .unwrap_or_default();
    let usage = b
        .usage
        .as_ref()
        .map(|u| format!(" · {u}"))
        .unwrap_or_default();
    let role = |k: &str| fmt_k(b.role_tokens.get(k).copied().unwrap_or(0));
    // Each column shows its own role's limit: M the main limit, P/T/C the resident (haiku) limit.
    let role_lim = fmt_limit(if b.role_limit == 0 {
        HAIKU_THRESHOLD
    } else {
        b.role_limit
    });
    let mut bottom = format!(
        " M {}/{} P {}/{r} T {}/{r} C {}/{r}{rate}{usage}{}",
        fmt_k(b.tokens),
        fmt_limit(b.limit),
        role("prompter"),
        role("tui"),
        role("coder"),
        status_suffix(lang, b.rot, mode, b.fg, b.bg),
        r = role_lim
    );
    if b.queued > 0 {
        bottom.push_str(&format!(
            " · {}",
            fill_in(lang, Msg::BarQueued, &[&b.queued])
        ));
    }
    bottom
}

// Session cost for the GUI status row: "$0.50".
pub fn cost_text(cost_usd: f64) -> String {
    format!("${cost_usd:.2}")
}

// Queued prompts above the input box (Go queueLines), oldest first, newlines joined. Past max_show the last row is
// "… +N" with the count still waiting. max_show 0 gives no rows.
pub fn queue_rows(lang: Lang, queue: &[String], max_show: usize) -> Vec<String> {
    if max_show == 0 {
        return Vec::new();
    }
    let total = queue.len();
    let mut out = Vec::new();
    for (i, q) in queue.iter().enumerate() {
        if i + 1 == max_show && total > max_show {
            out.push(fill_in(lang, Msg::QueueMore, &[&(total - i)]));
            break;
        }
        out.push(fill_in(lang, Msg::QueueItem, &[&q.replace('\n', " ")]));
    }
    out
}

// Task rows grouped 대기 / 진행 중 / 완료 / 실패 (Timeout under 실패 with its own label, Go taskLines). Past max_rows
// the last row is "… +N" with the count still hidden.
pub fn task_rows(lang: Lang, tasks: &[TaskRow], max_rows: usize) -> Vec<String> {
    let mut rows = Vec::new();
    for state in [
        TaskState::Queued,
        TaskState::Running,
        TaskState::Done,
        TaskState::Failed,
        TaskState::Timeout,
    ] {
        for t in tasks.iter().filter(|t| t.state == state) {
            let label = match state {
                TaskState::Queued => i18n::text(lang, Msg::StateQueued).to_string(),
                TaskState::Running => i18n::text(lang, Msg::TaskRunning).to_string(),
                TaskState::Done => i18n::text(lang, Msg::StateDone).to_string(),
                TaskState::Failed => i18n::text(lang, Msg::StateFailed).to_string(),
                TaskState::Timeout => format!(
                    "{} · {}",
                    i18n::text(lang, Msg::StateFailed),
                    i18n::text(lang, Msg::StateTimeout)
                ),
            };
            let mut text = format!("  {label} {}", t.desc.replace('\n', " "));
            if let Some(stats) = task_stats_text(lang, t) {
                text.push_str(&format!(" · {stats}"));
            }
            rows.push(text);
        }
    }
    let total = rows.len();
    if total <= max_rows {
        return rows;
    }
    let keep = max_rows.saturating_sub(1);
    let mut out: Vec<String> = rows.into_iter().take(keep).collect();
    out.push(fill_in(lang, Msg::TasksMore, &[&(total - keep)]));
    out
}

// "12.3k tok · 45s" for a task row; only the figures that are known. None when neither is.
fn task_stats_text(lang: Lang, task: &TaskRow) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(n) = task.tokens {
        parts.push(format!(
            "{} {}",
            fmt_tokens(n),
            i18n::text(lang, Msg::TokensUnit)
        ));
    }
    if let Some(ms) = task.duration_ms {
        parts.push(fmt_secs(ms / 1_000));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

// Silence after which a running agent row says it may be stalled (10 minutes).
const STALL_SECS: u64 = 600;

// The state an agent row is shown in (its dot colour and label).
pub fn agent_state(r: &AgentRow) -> AgentState {
    if r.failed {
        AgentState::Failed
    } else if r.interrupted {
        AgentState::Interrupted
    } else if r.done {
        AgentState::Done
    } else {
        AgentState::Running
    }
}

// An agent's shown name: its stable number alone ("coder-01", the type is implied), else the name.
pub fn label_name(name: &str, label: &str) -> String {
    if label.is_empty() {
        name.to_string()
    } else {
        label.to_string()
    }
}

// One agent row's text without the dot: "HH:MM:SS <state> · <name> · <model> (<task>) (<elapsed>)". Finished rows
// take their saved status and model only. Elapsed runs to now for a running agent, else to its last activity.
pub fn agent_row_text(lang: Lang, r: &AgentRow, now: u64) -> String {
    let summary = if r.task.is_empty() {
        &r.prompt
    } else {
        &r.task
    };
    let state = agent_state(r);
    let name = label_name(&r.name, &r.label);
    let mut text = agent_status_text(lang, state, &r.model, &name, summary);
    let end = if matches!(state, AgentState::Running) {
        now
    } else {
        r.last_active
    };
    if r.started_at > 0 && end > r.started_at {
        text.push_str(&format!(" ({})", fmt_secs(end - r.started_at)));
    }
    // A running agent with no output or tool activity for STALL_SECS is flagged with its silence.
    if matches!(state, AgentState::Running) && r.last_active > 0 {
        let silent = now.saturating_sub(r.last_active);
        if silent >= STALL_SECS {
            text.push_str(&fill_in(lang, Msg::StallNote, &[&(silent / 60)]));
        }
    }
    // The local start time leads the row, so clipping at a narrow width cuts the end first.
    if r.started_at > 0 {
        text = format!("{} {text}", clock_hhmmss(r.started_at as i64));
    }
    text
}

// The coder line under the input box: "C1 12k/80k  C2 3.1k/80k", one entry per live coder in spawn order (used
// context tokens over the rotation limit). A coder with no context tokens yet (the resident one, idle at start)
// is not listed; with none listed the line is None.
pub fn coder_text(coders: &[CoderContext]) -> Option<String> {
    let shown: Vec<&CoderContext> = coders.iter().filter(|c| c.tokens > 0).collect();
    if shown.is_empty() {
        return None;
    }
    Some(
        shown
            .iter()
            .map(|c| format!("C{} {}/{}", c.slot, fmt_limit(c.tokens), fmt_limit(c.limit)))
            .collect::<Vec<_>>()
            .join("  "),
    )
}

// The agent's model as the row shows it: "claude-haiku-5-5" → "haiku 5.5", "claude-3-5-sonnet-20241022" →
// "sonnet 3.5", "haiku" → "haiku". Empty stays empty, so the caller omits the segment (no session-model fallback).
pub fn short_model(model: &str) -> String {
    let parts: Vec<&str> = model
        .trim_start_matches("claude-")
        .split('-')
        .filter(|p| !p.is_empty())
        .collect();
    let Some(family) = parts
        .iter()
        .find(|p| p.chars().all(|c| c.is_ascii_alphabetic()))
    else {
        return String::new();
    };
    let versions: Vec<&str> = parts
        .iter()
        .filter(|p| p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit()))
        .take(2)
        .copied()
        .collect();
    if versions.is_empty() {
        family.to_string()
    } else {
        format!("{family} {}", versions.join("."))
    }
}

// Agent row text after its time: "<state> · <agent type> · <short model> (<summary>)". Empty name becomes "agent";
// an empty model drops its segment. The caller passes the prompt line as summary when no task is set.
pub fn agent_status_text(
    lang: Lang,
    state: AgentState,
    model: &str,
    name: &str,
    summary: &str,
) -> String {
    let name = if name.is_empty() { "agent" } else { name };
    let label = state.label_in(lang);
    let short = short_model(model);
    if short.is_empty() {
        format!("{label} · {name} ({summary})")
    } else {
        format!("{label} · {name} · {short} ({summary})")
    }
}

// doneLine (drain.go:39-55): the one-line completion notice of a finished agent. Whitespace is collapsed and
// the result is capped at 120 characters (trunc counts runes in Go).
pub fn done_line(lang: Lang, failed: bool, model: &str, name: &str, what: &str) -> String {
    let kind = if failed {
        i18n::text(lang, Msg::AgentFailedTag)
    } else {
        i18n::text(lang, Msg::AgentDoneTag)
    };
    let model = if model.is_empty() {
        i18n::text(lang, Msg::Inherit)
    } else {
        model
    };
    let joined = format!("{kind} {model} {name} · {what}");
    joined
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect()
}

// Notice for a claude process left over from a dead harness (repl.go:1435).
pub fn orphan_notice(lang: Lang, pid: u32, model: &str, cwd: &str) -> String {
    fill_in(lang, Msg::NoticeOrphan, &[&pid, &model, &cwd])
}

// Budget stop line (repl.go:839). Both amounts use four decimals, as in Go's %.4f.
pub fn budget_notice(lang: Lang, spent: f64, cap: f64) -> String {
    fill_in(
        lang,
        Msg::NoticeBudget,
        &[&format!("{spent:.4}"), &format!("{cap:.4}")],
    )
}

// Context rotation line (repl.go:1019). The old session id is cut to 8 characters, or shown as "None".
pub fn rotated_notice(lang: Lang, rotations: u32, reason: &str, old_session: &str) -> String {
    let old: String = if old_session.is_empty() {
        "None".to_string()
    } else {
        old_session.chars().take(8).collect()
    };
    fill_in(lang, Msg::NoticeRotated, &[&rotations, &reason, &old])
}

// Shown after /clear starts a new session (repl.go:1412).
pub fn new_session_notice(lang: Lang) -> String {
    i18n::text(lang, Msg::NoticeNewSession).to_string()
}

// Quiet-wait notice (repl.go:788). The duration is written the way Go's time.Duration prints it.
pub fn quiet_notice(lang: Lang, idle: Duration) -> String {
    fill_in(lang, Msg::NoticeQuiet, &[&go_duration(idle)])
}

// Agent list scroll indicator (tui.go:1490). `off` is the 0-based first shown row, `shown` the rows in the
// window, `total` all agents. Shows 1-based bounds, e.g. "  … 3-5/12 (마우스 휠로 스크롤)".
pub fn scroll_range_text(lang: Lang, off: usize, shown: usize, total: usize) -> String {
    fill_in(lang, Msg::ScrollHint, &[&(off + 1), &(off + shown), &total])
}

// Go ratestatus.go rateNum: a JSON number, or a numeric string.
fn rate_num(v: &serde_json::Value) -> Option<f64> {
    match v {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

// Go ratestatus.go fmtRateStatus: "now/reset · N%" from the five-hour window; None when no percent is known.
// Top-level fields only count for the five_hour window (rateLimitType is "" or "five_hour").
pub fn rate_status(info: &serde_json::Value, now: i64) -> Option<String> {
    let w = &info["unifiedWindows"]["five_hour"];
    let top = info["rateLimitType"].as_str().unwrap_or("");
    let top_is_5h = top.is_empty() || top == "five_hour";
    let mut v = rate_num(&w["utilization"]).or_else(|| {
        if top_is_5h {
            rate_num(&info["utilization"])
        } else {
            None
        }
    })?;
    if v < 1.0 {
        v *= 100.0; // fraction scale (0.37 -> 37%)
    }
    let mut reset = rate_num(&w["resetsAt"]);
    if reset.is_none() && top_is_5h {
        reset = rate_num(&info["resetsAt"]);
    }
    let reset = match reset {
        Some(r) if r > 1e12 => (r / 1000.0) as i64, // milliseconds
        Some(r) => r as i64,
        None => now,
    };
    Some(format!(
        "{}/{} · {}%",
        clock_hhmm(now),
        clock_hhmm(reset),
        v.round() as i64
    ))
}

// Busy row text (Go mainStatusText tui.go:888-898): "thinking-<model>-main(<prompt>) · Mm SSs · <last tool>
// (esc to interrupt)". The TUI adds the spinner and colours; turn_secs is None when no turn has started.
pub fn busy_text(
    lang: Lang,
    model: &str,
    prompt: &str,
    turn_secs: Option<u64>,
    last_tool: &str,
    esc: bool,
) -> String {
    let mut text = fill_in(lang, Msg::BusyRow, &[&model]);
    if !prompt.is_empty() {
        text.push_str(&format!("({prompt})"));
    }
    if let Some(secs) = turn_secs {
        text.push_str(&elapsed_suffix(secs, last_tool));
    }
    if esc {
        text.push_str(" (ctrl+c to interrupt)");
    }
    text
}

// Go time.Duration.String for whole seconds: "30s", "1m0s", "1h0m0s". Sub-second parts are dropped.
pub fn go_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m{}s", s / 60, s % 60)
    } else {
        format!("{}h{}m{}s", s / 3600, (s % 3600) / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Moved from gui app.rs (deleted in b41d445) so the status bar text keeps its test in core.
    #[test]
    fn fmt_k_keeps_small_and_shortens_large() {
        assert_eq!(fmt_k(999), "999");
        assert_eq!(fmt_k(1500), "1.50k");
    }

    #[test]
    fn scroll_range_text_is_one_based() {
        assert_eq!(
            scroll_range_text(Lang::Ko, 2, 3, 12),
            "  … 3-5/12 (마우스 휠로 스크롤)"
        );
    }

    #[test]
    fn durations_and_token_counts_are_short() {
        assert_eq!(fmt_secs(5), "5s");
        assert_eq!(fmt_secs(125), "2m05s");
        assert_eq!(fmt_tokens(950), "950");
        assert_eq!(fmt_tokens(12_345), "12.3k");
        assert_eq!(fmt_tokens(2_500_000), "2.5M");
    }

    #[test]
    fn fmt_k_matches_go_fmt_k() {
        // Go TestFmtK (unit_test.go:133); fmtLimit cases included.
        let cases = [
            (0, "0"),
            (999, "999"),
            (1_000, "1.00k"),
            (1_234, "1.23k"),
            (1_999, "1.99k"),
            (12_345, "12.3k"),
            (123_456, "123k"),
            (999_999, "999k"),
            (1_234_567, "1.23M"),
            (200_000, "200k"),
            (80_000, "80.0k"),
        ];
        for (n, want) in cases {
            assert_eq!(fmt_k(n), want, "fmt_k({n})");
        }
        assert_eq!(fmt_limit(200_000), "200k");
        assert_eq!(fmt_limit(80_000), "80k");
    }

    // Row text: "<state> · <agent type> · <short model> (<summary>)"; the model is the agent's own, else omitted.
    #[test]
    fn agent_status_text_uses_state_model_and_name() {
        let running = AgentState::Running;
        assert_eq!(
            agent_status_text(Lang::Ko, running, "claude-haiku-5-5", "haiku-scout", "scan"),
            "실행 중 · haiku-scout · haiku 5.5 (scan)"
        );
        assert_eq!(
            agent_status_text(Lang::Ko, running, "", "fixer", "버그 수정"),
            "실행 중 · fixer (버그 수정)"
        );
        assert_eq!(
            agent_status_text(Lang::Ko, AgentState::Done, "", "", "t"),
            "완료 · agent (t)"
        );
        assert_eq!(
            agent_status_text(Lang::En, running, "claude-haiku-5-5", "haiku-scout", "scan"),
            "running · haiku-scout · haiku 5.5 (scan)"
        );
        assert_eq!(
            agent_status_text(Lang::En, AgentState::Interrupted, "", "fixer", "stop"),
            "interrupted · fixer (stop)"
        );
    }

    // The model segment is the agent's own model, shortened to family and version.
    #[test]
    fn short_model_reads_family_and_version() {
        assert_eq!(short_model("claude-haiku-5-5"), "haiku 5.5");
        assert_eq!(short_model("claude-opus-5-5"), "opus 5.5");
        assert_eq!(short_model("claude-3-5-sonnet-20241022"), "sonnet 3.5");
        assert_eq!(short_model("haiku"), "haiku");
        assert_eq!(short_model("claude-haiku-test"), "haiku");
        assert_eq!(short_model(""), "");
        // A restored agent that ran on opus keeps opus even when its name says haiku.
        assert_eq!(
            agent_status_text(
                Lang::Ko,
                AgentState::Interrupted,
                "claude-opus-5-5",
                "haiku-runner",
                "t"
            ),
            "중단 · haiku-runner · opus 5.5 (t)"
        );
    }

    #[test]
    fn spinner_steps_every_125_ms() {
        assert_eq!(spinner_frame(Duration::from_millis(0)), '✻');
        assert_eq!(spinner_frame(Duration::from_millis(124)), '✻');
        assert_eq!(spinner_frame(Duration::from_millis(125)), '✽');
        assert_eq!(spinner_frame(Duration::from_millis(625)), '·');
        assert_eq!(spinner_frame(Duration::from_millis(750)), '✻');
    }

    #[test]
    fn main_elapsed_suffix_always_shows_minutes() {
        assert_eq!(elapsed_suffix(5, ""), " · 0m05s");
        assert_eq!(elapsed_suffix(125, "Bash"), " · 2m05s · Bash");
    }

    #[test]
    fn bottom_row_limits_are_per_role() {
        let mut b = BarInput {
            limit: 200_000,
            role_limit: 90_000,
            ..Default::default()
        };
        let row = bottom_text(Lang::En, &b);
        assert!(
            row.contains(" M 0/200k ") && row.contains(" T 0/90k ") && row.contains(" C 0/90k "),
            "{row}"
        );
        b.role_limit = 0;
        let row = bottom_text(Lang::En, &b);
        assert!(
            row.contains(" T 0/80k ") && row.contains(" C 0/80k "),
            "{row}"
        );
    }

    #[test]
    fn status_suffix_lists_rotation_mode_and_agents() {
        assert_eq!(status_suffix(Lang::En, 0, None, 0, 0), " · rot 0");
        assert_eq!(
            status_suffix(Lang::En, 2, Some("plan"), 1, 2),
            " · rot 2 · mode plan · agents 3 running (bg 2)"
        );
        assert_eq!(
            status_suffix(Lang::En, 1, None, 2, 0),
            " · rot 1 · agents 2 running"
        );
    }

    #[test]
    fn done_line_collapses_whitespace_and_caps_length() {
        assert_eq!(
            done_line(Lang::Ko, false, "", "fixer", "  버그\n수정 "),
            "[agent 완료] 상속 fixer · 버그 수정"
        );
        assert_eq!(
            done_line(Lang::Ko, true, "haiku", "x", "y"),
            "[agent 실패] haiku x · y"
        );
        let long = "가".repeat(200);
        assert_eq!(
            done_line(Lang::Ko, false, "m", "n", &long).chars().count(),
            120
        );
    }

    #[test]
    fn stage_and_fixed_notices_have_go_text() {
        assert_eq!(new_session_notice(Lang::En), "── new session ──");
    }

    #[test]
    fn orphan_budget_and_rotation_notices() {
        assert_eq!(
            orphan_notice(Lang::En, 4242, "opus", "/w"),
            "[orphan] claude pid 4242 (opus, /w) still running after its harness died; left running"
        );
        assert_eq!(
            budget_notice(Lang::En, 1.5, 2.0),
            "[budget] $1.5000 / $2.0000 reached, task stopped"
        );
        assert_eq!(
            rotated_notice(Lang::En, 3, "tokens", "abcdefghijkl"),
            "── context rotated #3 (tokens; abcdefgh → new) ──"
        );
        assert_eq!(
            rotated_notice(Lang::En, 1, "manual", ""),
            "── context rotated #1 (manual; None → new) ──"
        );
    }

    #[test]
    fn quiet_notice_uses_go_duration_text() {
        assert_eq!(go_duration(Duration::from_secs(30)), "30s");
        assert_eq!(go_duration(Duration::from_secs(60)), "1m0s");
        assert_eq!(go_duration(Duration::from_secs(65)), "1m5s");
        assert_eq!(go_duration(Duration::from_secs(30 * 60)), "30m0s");
        assert_eq!(go_duration(Duration::from_secs(3661)), "1h1m1s");
        assert_eq!(
            quiet_notice(Lang::En, Duration::from_secs(30 * 60)),
            "[no output for 30m0s; still waiting, Ctrl+C to interrupt]"
        );
    }

    // Moved back from the GUI status_line (deleted in 9794e16 with its cost segment).
    #[test]
    fn cost_text_has_two_decimals() {
        assert_eq!(cost_text(0.5), "$0.50");
        assert_eq!(cost_text(0.0), "$0.00");
    }

    // Moved back from the deleted activity_line test: the queue shows its cap as "… +N".
    #[test]
    fn queue_rows_cap_with_more_count() {
        let q: Vec<String> = vec!["one".into(), "two\nlines".into(), "three".into()];
        assert!(queue_rows(Lang::En, &q, 0).is_empty());
        assert_eq!(
            queue_rows(Lang::En, &q[..2], 2),
            vec![
                fill_in(Lang::En, Msg::QueueItem, &[&"one"]),
                fill_in(Lang::En, Msg::QueueItem, &[&"two lines"]),
            ]
        );
        let capped = queue_rows(Lang::En, &q, 2);
        assert_eq!(capped.len(), 2);
        assert_eq!(capped[1], fill_in(Lang::En, Msg::QueueMore, &[&2usize]));
    }

    #[test]
    fn task_rows_group_by_state_and_cap() {
        let task = |desc: &str, state| TaskRow {
            id: desc.into(),
            desc: desc.into(),
            state,
            tokens: Some(1500),
            duration_ms: Some(45_000),
        };
        let tasks = vec![
            task("b", TaskState::Done),
            task("a", TaskState::Queued),
            task("c", TaskState::Timeout),
        ];
        let rows = task_rows(Lang::En, &tasks, 8);
        assert_eq!(rows.len(), 3);
        let stats = format!(
            "· {} {} · 45s",
            fmt_tokens(1500),
            i18n::text(Lang::En, Msg::TokensUnit)
        );
        assert!(rows[0].contains(" a ") && rows[0].ends_with(&stats));
        assert!(rows[2].ends_with(&stats));
        let capped = task_rows(Lang::En, &tasks, 2);
        assert_eq!(capped.len(), 2);
        assert_eq!(capped[1], fill_in(Lang::En, Msg::TasksMore, &[&2usize]));
    }
}
