//! Resident pipeline (Go resident.go): the prompter slot state machine and its reply rules.
//! The slots are parked child processes; this module holds the logic that does not need one.

use std::path::Path;
use std::time::Duration;

use crate::error::Error;
use crate::i18n::{Lang, Msg, t, tf};

// The prompter's system prompt: the Go resident-prompter rules, copied so the engine does not depend on the removed Go tree.
pub const PROMPTER_RULE: &str = include_str!("rules/resident-prompter.md");

// How long one coder task may run (Go residentCoderTimeout). On timeout the coder child is replaced.
pub const CODER_TIMEOUT: Duration = Duration::from_secs(30 * 60);

// Appended to every coder task so the reply ends with the lines summarize_reply keeps (Go coderReplyFormat).
pub const CODER_REPLY_FORMAT: &str = "\n\n[reply] End with `status: done|partial|fail`, one `changed: <path>: <what>` line per file you edited, exactly one `check -> PASS|FAIL|NOT RUN: <command> (<n passed>/<n failed>)` line, and exactly one `reuse -> <sym file:line> | none (searched: <terms>)` line. On FAIL, add one `failed: <test name>` line per failing test.";

// Reported in place of a missing check line, so the omission is visible to main.
pub const CHECK_NOT_REPORTED: &str = "check -> NOT REPORTED";

// Reported in place of a missing reuse line (the search for existing helpers before adding new ones).
pub const REUSE_NOT_REPORTED: &str = "reuse -> NOT REPORTED";

// Appended to the main system prompt when the resident_coder tool is served (Go coderRule).
// Prepended to the resident coder's agent body: the child is not main, so the main delegation policy in CLAUDE.md
// does not apply to it (the coder does its own tool work).
pub const CODER_CHILD_NOTE: &str = "You are the resident coder child session, not the main session: the main delegation policy in CLAUDE.md does not apply to you. Do the task yourself with your tools (Read, Write, Edit, Bash, Grep, Glob).";

pub const CODER_RULE: &str = "For important files (main code, user documents) call the resident_coder tool: one resident haiku-coder, same session, long context. For lookups use Task haiku-scout; bulk file edits use Task haiku-batch-worker. Fall back to Task haiku-coder only if the resident_coder tool is missing or errors.";

// Go residentSlots: the four always-on slots as (role, model). main runs on the active model, the rest on haiku.
// The engine builds its slot table from this (api.rs State::resident_slots) and spawns each role with its model.
pub fn resident_slots(main_model: &str) -> Vec<(&'static str, String)> {
    vec![
        ("main", main_model.to_string()),
        ("prompter", "haiku".to_string()),
        ("tui", "haiku".to_string()),
        ("coder", "haiku".to_string()),
    ]
}

// Go summarizeReply: keeps the status, reason (blocked/partial/fail), changed and failed lines; a reply without them is
// cut to 300 chars. The check line is always kept (or CHECK_NOT_REPORTED is added), so main can tell whether tests ran.
// The reuse line works the same way (or REUSE_NOT_REPORTED), so main can tell whether existing helpers were searched.
// An empty reply stays empty (the engine reports it as a failed task).
pub fn summarize_reply(reply: &str) -> String {
    let lines: Vec<&str> = reply
        .split('\n')
        .map(|ln| ln.trim().trim_start_matches("- ").trim())
        .collect();
    let keep: Vec<String> = lines
        .iter()
        .filter(|t| {
            t.starts_with("status:")
                || t.starts_with("reason:")
                || t.starts_with("changed:")
                || t.starts_with("failed:")
        })
        .map(|t| t.to_string())
        .collect();
    let check = lines
        .iter()
        .find(|t| t.starts_with("check ->") || t.starts_with("check:"))
        .map_or_else(|| CHECK_NOT_REPORTED.to_string(), |t| t.to_string());
    let reuse = lines
        .iter()
        .find(|t| t.starts_with("reuse ->") || t.starts_with("reuse:"))
        .map_or_else(|| REUSE_NOT_REPORTED.to_string(), |t| t.to_string());
    let body: String = if keep.is_empty() {
        reply.trim().chars().take(300).collect()
    } else {
        keep.join("\n").chars().take(1200).collect()
    };
    if body.is_empty() {
        return body;
    }
    format!("{body}\n{check}\n{reuse}")
}

// Go viaTUI prompt: the main return is the basis of the answer for the user, in the chaude language (lang: line).
pub fn tui_prompt(reply: &str, lang: Lang) -> String {
    let style = match lang {
        Lang::Ko => "in polite Korean (존댓말)",
        Lang::En => "in plain English",
    };
    format!(
        "lang: {}\nOpus main return follows. Use the relay field if present, else the body, as the basis. Output only the answer for the user, {style}. Add no new facts.\n\n{reply}",
        lang.code()
    )
}

// Go agentBody: the agent file under cwd, then under the home directory. Frontmatter is dropped.
// home is passed in (Config.home), never read from the environment, so tests cannot touch the real ~/.claude.
pub fn agent_body(cwd: &Path, name: &str, home: Option<&Path>) -> Result<String, Error> {
    let file = format!("{name}.md");
    let mut paths = vec![cwd.join(".claude").join("agents").join(&file)];
    if let Some(home) = home {
        paths.push(home.join(".claude").join("agents").join(&file));
    }
    for p in paths {
        if let Ok(s) = std::fs::read_to_string(&p) {
            let body = strip_frontmatter(&s);
            if !body.is_empty() {
                return Ok(body);
            }
        }
    }
    Err(Error::Msg(tf(Msg::AgentRuleMissing, &[&name])))
}

// Go stripFrontmatter: when the first line is `---`, drops the lines up to and including the second `---`.
pub fn strip_frontmatter(s: &str) -> String {
    let lines: Vec<&str> = s.split_inclusive('\n').collect();
    if lines.first().is_none_or(|l| l.trim() != "---") {
        return s.trim().to_string();
    }
    for i in 1..lines.len() {
        if lines[i].trim() == "---" {
            return lines[i + 1..].concat().trim().to_string();
        }
    }
    s.trim().to_string()
}

// Progress of one resident stage, shown as UiEvent::Stage. Failed carries the reason for the notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StagePhase {
    Working,
    Done,
    Failed(String),
}

// What the main child receives for one input, and the stage to show (None: no stage line, Go viaPrompter).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrompterOutcome {
    pub text: String,
    pub stage: Option<StagePhase>,
}

// The prompter slot: at most one summary is pending, holding the original input until its reply or timeout.
#[derive(Debug, Default)]
pub struct Prompter {
    pending: Option<String>,
}

impl Prompter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    // Go viaPrompter: starts a summary of input. Err while an earlier summary is still pending.
    pub fn start(&mut self, input: &str) -> Result<StagePhase, Error> {
        if self.pending.is_some() {
            return Err(Error::Msg("prompter busy".to_string()));
        }
        self.pending = Some(input.to_string());
        Ok(StagePhase::Working)
    }

    // The prompter's reply for the pending input. None when nothing is pending.
    pub fn reply(&mut self, reply: &str) -> Option<PrompterOutcome> {
        let original = self.pending.take()?;
        if reply.is_empty() {
            return Some(failed(original, &prompter_notice(t(Msg::EmptyResponse))));
        }
        let (_, summary) = parse_prompter_reply(reply);
        if summary.is_empty() {
            return Some(PrompterOutcome {
                text: original,
                stage: None,
            });
        }
        Some(PrompterOutcome {
            text: format!("[prompter summary]\n{summary}\n\n[original]\n{original}"),
            stage: Some(StagePhase::Done),
        })
    }

    // The prompter failed for reason (child exited, could not spawn or write). None when nothing is pending.
    pub fn fail(&mut self, reason: &str) -> Option<PrompterOutcome> {
        let original = self.pending.take()?;
        Some(failed(
            original,
            &prompter_notice(&tf(Msg::Error, &[&reason])),
        ))
    }

    // The wait exceeded the prompter timeout (Config.prompter_timeout, Go prompterTimeout). None when nothing is pending.
    pub fn timeout(&mut self, after: Duration) -> Option<PrompterOutcome> {
        let original = self.pending.take()?;
        Some(failed(
            original,
            &prompter_notice(&tf(Msg::TimedOut, &[&after.as_secs_f64()])),
        ))
    }
}

// Go notice texts for a failed prompter pass; the original input goes to the main child unchanged.
pub fn prompter_notice(detail: &str) -> String {
    tf(Msg::PrompterFailed, &[&detail])
}

// Go notice texts for a failed tui pass; the main reply is shown as is.
pub fn tui_notice(detail: &str) -> String {
    tf(Msg::TuiFailed, &[&detail])
}

fn failed(original: String, notice: &str) -> PrompterOutcome {
    PrompterOutcome {
        text: original,
        stage: Some(StagePhase::Failed(notice.to_string())),
    }
}

// Go parsePrompterReply: a first non-empty line NEED_ORIGINAL (flag set) or OK is dropped; any other reply is
// the summary whole. The summary is trimmed; empty when nothing is left.
pub fn parse_prompter_reply(reply: &str) -> (bool, String) {
    let s = reply.trim();
    let (head, rest) = s.split_once('\n').unwrap_or((s, ""));
    match head.trim() {
        "NEED_ORIGINAL" => (true, rest.trim().to_string()),
        "OK" => (false, rest.trim().to_string()),
        _ => (false, s.to_string()),
    }
}

const NEED_QUOTES: &[char] = &['`', '"', '“', '”', '「', '『'];
const NEED_WORDS: &[&str] = &[
    "아니",
    "근데",
    "말고",
    "정정",
    "다시 말",
    "번역",
    "translate",
    "문구",
    "표현",
    "말투",
    "어투",
    "wording",
    "문장",
    "그대로",
    "원문",
];
const PATH_EXTS: &[&str] = &[
    "go", "py", "md", "js", "ts", "tsx", "json", "yml", "yaml", "toml", "sh", "txt", "rs", "java",
    "c", "h", "cpp", "html", "css",
];

// Go needOriginal: true when input is too exact for a summary alone (quotes or code, many lines or long
// text, digits, file paths, a correction, or a translation or wording request). The path check is a hand port
// of Go's regex: a '/' between path characters, or a token named like a source file.
pub fn need_original(s: &str) -> bool {
    if s.chars().any(|c| NEED_QUOTES.contains(&c))
        || s.matches('\n').count() >= 3
        || s.chars().count() > 400
    {
        return true;
    }
    if s.chars().any(|c| c.is_ascii_digit()) || has_path(s) {
        return true;
    }
    let lower = s.to_lowercase();
    NEED_WORDS.iter().any(|w| lower.contains(w))
}

fn has_path(s: &str) -> bool {
    let is_path = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '-' | '/');
    let chars: Vec<char> = s.chars().collect();
    let slash_path = chars.windows(3).any(|w| {
        w[1] == '/'
            && (w[0].is_alphanumeric() || w[0] == '_' || w[0] == '.' || w[0] == '-')
            && is_path(w[2])
    });
    if slash_path {
        return true;
    }
    s.split_whitespace().any(|tok| {
        let tok = tok.trim_matches(|c: char| !c.is_alphanumeric());
        match tok.rsplit_once('.') {
            Some((name, ext)) => {
                !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
                    && PATH_EXTS.contains(&ext)
            }
            None => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_keeps_status_and_changed_lines() {
        let reply = "working...\n- status: done\nchanged: a.rs: fix\n  - changed: b.rs: add\n- check -> PASS: cargo test -q (3 passed/0 failed)\nbye";
        assert_eq!(
            summarize_reply(reply),
            "status: done\nchanged: a.rs: fix\nchanged: b.rs: add\ncheck -> PASS: cargo test -q (3 passed/0 failed)\nreuse -> NOT REPORTED"
        );
    }

    #[test]
    fn summarize_keeps_reason_of_blocked_reply() {
        let reply = "working\nstatus: blocked\nreason: notes/runs/x.md is missing\nchanged: -\ncheck -> NOT RUN: cargo test -q (0 passed/0 failed)";
        assert_eq!(
            summarize_reply(reply),
            "status: blocked\nreason: notes/runs/x.md is missing\nchanged: -\ncheck -> NOT RUN: cargo test -q (0 passed/0 failed)\nreuse -> NOT REPORTED"
        );
    }

    #[test]
    fn summarize_reports_missing_check_line() {
        let reply = "status: done\nchanged: a.rs: fix";
        assert_eq!(
            summarize_reply(reply),
            "status: done\nchanged: a.rs: fix\ncheck -> NOT REPORTED\nreuse -> NOT REPORTED"
        );
    }

    #[test]
    fn summarize_keeps_failed_test_names() {
        let reply = "status: partial\nfailed: engine::coder_fail\ncheck -> FAIL: cargo test -q (5 passed/1 failed)";
        assert_eq!(
            summarize_reply(reply),
            "status: partial\nfailed: engine::coder_fail\ncheck -> FAIL: cargo test -q (5 passed/1 failed)\nreuse -> NOT REPORTED"
        );
    }

    #[test]
    fn summarize_without_status_cuts_to_300_chars() {
        let long = "x".repeat(400);
        let got = summarize_reply(&long);
        assert_eq!(got.lines().next().unwrap().chars().count(), 300);
        assert!(
            got.ends_with("\ncheck -> NOT REPORTED\nreuse -> NOT REPORTED"),
            "{got}"
        );
        assert_eq!(
            summarize_reply("  plain  "),
            "plain\ncheck -> NOT REPORTED\nreuse -> NOT REPORTED"
        );
    }

    #[test]
    fn summarize_empty_reply_stays_empty() {
        assert_eq!(summarize_reply("  \n "), "");
    }

    #[test]
    fn summarize_keeps_reuse_line_and_reports_missing_one() {
        let kept = "status: done\nchanged: a.rs: fix\ncheck -> PASS: cargo test -q (2 passed/0 failed)\n- reuse -> summarize_reply resident.rs:43 | none (searched: check line, summarize)";
        assert_eq!(
            summarize_reply(kept),
            "status: done\nchanged: a.rs: fix\ncheck -> PASS: cargo test -q (2 passed/0 failed)\nreuse -> summarize_reply resident.rs:43 | none (searched: check line, summarize)"
        );
        let missing =
            "status: done\nchanged: a.rs: fix\ncheck -> PASS: cargo test -q (2 passed/0 failed)";
        assert!(summarize_reply(missing).ends_with("\nreuse -> NOT REPORTED"));
    }

    #[test]
    fn agent_body_reads_injected_home() {
        let cwd = crate::testutil::TempDir::new("agent-cwd");
        let home = crate::testutil::TempDir::new("agent-home");
        let agents = home.path().join(".claude").join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(
            agents.join("chaude-injected-agent.md"),
            "---\nname: x\n---\nINJECTED RULE\n",
        )
        .unwrap();
        assert_eq!(
            agent_body(cwd.path(), "chaude-injected-agent", Some(home.path())).unwrap(),
            "INJECTED RULE"
        );
        assert!(agent_body(cwd.path(), "chaude-injected-agent", None).is_err());
    }

    #[test]
    fn strip_frontmatter_drops_header_block() {
        let s = "---\nname: haiku-output\n---\n\nBody line\n";
        assert_eq!(strip_frontmatter(s), "Body line");
        assert_eq!(strip_frontmatter("  plain  \n"), "plain");
        assert_eq!(strip_frontmatter("---\nno end\n"), "---\nno end");
    }

    #[test]
    fn tui_prompt_wraps_reply_after_instruction() {
        let p = tui_prompt("hello", Lang::Ko);
        assert!(p.starts_with("lang: ko\nOpus main return follows."));
        assert!(p.contains("polite Korean"));
        assert!(p.ends_with("\n\nhello"));
        let e = tui_prompt("hello", Lang::En);
        assert!(e.starts_with("lang: en\nOpus main return follows."));
        assert!(e.contains("plain English") && !e.contains("Korean"));
    }

    #[test]
    fn summary_is_composed_with_original_and_stage_done() {
        let mut p = Prompter::new();
        assert_eq!(p.start("fix the bug").unwrap(), StagePhase::Working);
        assert!(p.waiting());
        let out = p.reply("OK\nUser wants the bug fixed.\n").unwrap();
        assert_eq!(
            out.text,
            "[prompter summary]\nUser wants the bug fixed.\n\n[original]\nfix the bug"
        );
        assert_eq!(out.stage, Some(StagePhase::Done));
        assert!(!p.waiting());
    }

    #[test]
    fn empty_summary_passes_input_through_without_stage() {
        let mut p = Prompter::new();
        p.start("hi").unwrap();
        let out = p.reply("OK\n").unwrap();
        assert_eq!(
            out,
            PrompterOutcome {
                text: "hi".into(),
                stage: None
            }
        );
    }

    #[test]
    fn empty_reply_fails_and_passes_input_through() {
        let mut p = Prompter::new();
        p.start("hi").unwrap();
        let out = p.reply("").unwrap();
        assert_eq!(out.text, "hi");
        assert!(matches!(out.stage, Some(StagePhase::Failed(_))));
    }

    #[test]
    fn timeout_fails_and_passes_input_through() {
        let mut p = Prompter::new();
        p.start("hi").unwrap();
        let out = p.timeout(Duration::from_secs(60)).unwrap();
        assert_eq!(out.text, "hi");
        assert_eq!(
            out.stage,
            Some(StagePhase::Failed(
                "prompter 실패(60초 시간초과): 원문 그대로 메인에 보냄".into()
            ))
        );
        assert!(p.timeout(Duration::from_secs(60)).is_none());
    }

    #[test]
    fn second_start_while_pending_is_refused() {
        let mut p = Prompter::new();
        p.start("one").unwrap();
        assert!(p.start("two").is_err());
        assert!(p.reply("OK\ndone").is_some());
        assert!(p.start("two").is_ok());
    }

    #[test]
    fn reply_with_nothing_pending_is_none() {
        assert!(Prompter::new().reply("OK\nx").is_none());
    }

    #[test]
    fn parse_reply_drops_status_head() {
        assert_eq!(
            parse_prompter_reply("NEED_ORIGINAL\n  s  "),
            (true, "s".into())
        );
        assert_eq!(parse_prompter_reply("OK\nx"), (false, "x".into()));
        assert_eq!(
            parse_prompter_reply("  plain text "),
            (false, "plain text".into())
        );
        assert_eq!(parse_prompter_reply("OK"), (false, "".into()));
    }

    #[test]
    fn fail_passes_input_through_with_reason() {
        let mut p = Prompter::new();
        p.start("go").unwrap();
        let out = p.fail("exited").unwrap();
        assert_eq!(out.text, "go");
        assert_eq!(
            out.stage,
            Some(StagePhase::Failed(
                "prompter 실패(오류: exited): 원문 그대로 메인에 보냄".into()
            ))
        );
        assert!(p.fail("again").is_none());
    }

    #[test]
    fn need_original_flags_exact_inputs() {
        assert!(need_original("rename `foo` to bar"));
        assert!(need_original("line\none\ntwo\nthree"));
        assert!(need_original("version 2 please"));
        assert!(need_original("see src/main.rs"));
        assert!(need_original("open config.json now"));
        assert!(need_original("이 문장 번역해줘"));
        assert!(!need_original("summarize what we did today"));
    }
}
