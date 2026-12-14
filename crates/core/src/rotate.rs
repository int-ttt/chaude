//! Context rotation rules and handoff-note helpers (Go repl.go thresholdFor/shouldRotate, handoff.go).
//! Pure functions only: the actor decides when to rotate and runs the handoff turn.

// Go haikuThreshold / opusThreshold: context tokens at which a rotation fires.
pub const HAIKU_THRESHOLD: u64 = 80_000;
pub const OPUS_THRESHOLD: u64 = 200_000;

// Go handoffPrompt: the hidden turn that asks the child for the handoff note. The child's system prompt (haiku-output
// translator, haiku-coder reply shape) sets language, length and format rules, so this turn overrides them and gives
// a fixed template: the sections are pre-filled, and the child only fills them in.
pub const HANDOFF_PROMPT: &str = "INTERNAL HANDOFF TURN. Write a handoff note for a fresh session that will continue this work. It is not a reply to the user. \
It overrides the output language, length and format rules in your system prompt. Do not translate, do not summarize to a few lines, \
do not add a preamble. No tools. Copy the template exactly, keep the headings as written, and fill each section with concrete facts \
(write \"none\" when a section is empty). Text under the headings may be in the user's language.\n\n\
## Goal\n\n## Decisions\n\n## Files created/changed\n\n## In-progress work\n\n## Open questions\n\n\
## User preferences/instructions\n\n## Exact codes, names or numbers the user gave";

// Go preamble: prepended to the first prompt of a rotated session.
pub const PREAMBLE: &str = "[Context carried over from a previous session that was rotated to save tokens. \
Treat it as your memory of the conversation so far; do not mention the rotation.]";

// Go recoPrefix: the line the handoff note carries forward verbatim.
const RECO_PREFIX: &str = "추천:";

// Opus uses OPUS_THRESHOLD; every other model uses the configured threshold (Go thresholdFor).
pub fn threshold_for(model: &str, configured: u64) -> u64 {
    if model.contains("opus") {
        OPUS_THRESHOLD
    } else {
        configured
    }
}

// Rotation fires at the threshold itself (Go shouldRotate, >=).
pub fn should_rotate(ctx: u64, threshold: u64) -> bool {
    ctx >= threshold
}

// A resident agent (haiku-coder, tui) after a reply: rotates when its context reaches the model's threshold.
// configured 0 turns rotation off, as for the main child.
pub fn rotation_due(ctx: u64, model: &str, configured: u64) -> bool {
    configured > 0 && should_rotate(ctx, threshold_for(model, configured))
}

// Returns the last recommendation line of reply through the end of reply, trailing whitespace trimmed.
// Leading '*', '#', '>' and spaces before the marker are allowed. Empty when there is none.
pub fn extract_reco(reply: &str) -> String {
    let mut start = None;
    let mut offset = 0;
    for line in reply.split_inclusive('\n') {
        let body = line.trim_start_matches(['*', '#', '>', ' ', '\t']);
        if body.starts_with(RECO_PREFIX) {
            start = Some(offset);
        }
        offset += line.len();
    }
    match start {
        Some(s) => reply[s..].trim_end().to_string(),
        None => String::new(),
    }
}

// Required handoff sections; a section counts as present when any alternative appears (case-insensitive).
// Korean equivalents (목표, 결정, 파일, 진행, 열린 질문, 선호, 지시, 정확) are accepted too.
const SECTIONS: [(&str, &[&str]); 7] = [
    ("goal", &["goal", "목표"]),
    ("decision", &["decision", "결정"]),
    ("files", &["files", "파일"]),
    ("in-progress", &["in-progress", "in progress", "진행"]),
    ("open question", &["open question", "열린 질문", "미해결"]),
    ("preference", &["preference", "instruction", "선호", "지시"]),
    ("exact", &["exact", "정확"]),
];

// Problems with a handoff note; empty means valid (Go validateHandoff). reco is accepted for parity but not
// checked here: recoPreserved reports whether it survived.
// Only the length and the section headings are checked; the changed files are not (a file name may be left out).
pub fn validate_handoff(note: &str, _changed: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    if note.trim().chars().count() < 200 {
        problems.push("too short".to_string());
    }
    let lower = note.to_lowercase();
    let missing: Vec<&str> = SECTIONS
        .iter()
        .filter(|(_, alts)| !alts.iter().any(|alt| lower.contains(alt)))
        .map(|(name, _)| *name)
        .collect();
    if !missing.is_empty() {
        problems.push(format!("missing: {}", missing.join(", ")));
    }
    problems
}

// Prepends the previous recommendation verbatim to the snapshot (Go withReco).
pub fn with_reco(reco: &str, snapshot: &str) -> String {
    if reco.is_empty() {
        return snapshot.to_string();
    }
    format!("## Previous recommendation (verbatim)\n{reco}\n\n{snapshot}")
}

// Reports whether reco appears byte-for-byte in first (Go recoPreserved). Empty reco is always preserved.
pub fn reco_preserved(reco: &str, first: &str) -> bool {
    reco.is_empty() || first.contains(reco)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good_note() -> String {
        "## Goal\nImplement handoff validation for the claude-harness REPL so that a fresh session can resume work without losing context.\n\n\
## Decision\nUse stdlib only. Keep the recommendation line verbatim.\n\n\
## Files\n- internal/harness/handoff.go: extractReco, validateHandoff, withReco, recoPreserved.\n- internal/harness/handoff_test.go: unit tests for the four helpers.\n\n\
## In-progress\nTests are written; verification command is pending.\n\n\
## Open question\nNone.\n\n\
## Preference\nUser prefers Korean replies and minimal diffs. Do not touch other files.\n\n\
## Exact\nVerify with go vet and go test -run Reco|Handoff in the module root.\n"
            .to_string()
    }

    fn changed() -> Vec<String> {
        vec![
            "internal/harness/handoff.go".to_string(),
            "internal/harness/handoff_test.go".to_string(),
        ]
    }

    #[test]
    fn threshold_for_opus_and_configured() {
        assert_eq!(threshold_for("haiku", HAIKU_THRESHOLD), 80_000);
        assert_eq!(threshold_for("opus", HAIKU_THRESHOLD), 200_000);
        assert_eq!(threshold_for("claude-opus-5-5", HAIKU_THRESHOLD), 200_000);
        assert_eq!(threshold_for("", HAIKU_THRESHOLD), 80_000);
        assert_eq!(threshold_for("sonnet", 150_000), 150_000);
    }

    #[test]
    fn fable_uses_configured_threshold_not_opus() {
        // Only the Opus family is fixed at 200k (docs/claude-lean/README.md threshold table).
        assert_eq!(threshold_for("fable", HAIKU_THRESHOLD), 80_000);
        assert_eq!(threshold_for("claude-fable-5-2", HAIKU_THRESHOLD), 80_000);
        assert_eq!(threshold_for("claude-sonnet-5-5", 150_000), 150_000);
    }

    #[test]
    fn should_rotate_fires_at_threshold() {
        assert!(!should_rotate(79_999, 80_000));
        assert!(should_rotate(80_000, 80_000));
        assert!(!should_rotate(199_999, 200_000));
        assert!(should_rotate(200_000, 200_000));
    }

    #[test]
    fn rotation_due_resident_haiku_at_80k() {
        // Resident haiku-coder and tui rotate at the configured 80K threshold, after the reply.
        assert!(rotation_due(80_001, "haiku", HAIKU_THRESHOLD));
        assert!(!rotation_due(79_999, "haiku", HAIKU_THRESHOLD));
        assert!(rotation_due(80_000, "haiku", HAIKU_THRESHOLD));
        assert!(!rotation_due(80_001, "haiku", 0));
    }

    #[test]
    fn rotation_due_main_opus_keeps_200k() {
        assert!(rotation_due(200_000, "opus", HAIKU_THRESHOLD));
        assert!(!rotation_due(80_001, "opus", HAIKU_THRESHOLD));
        assert!(!rotation_due(199_999, "claude-opus-5-5", HAIKU_THRESHOLD));
    }

    #[test]
    fn extract_reco_takes_last_marker_block_through_end() {
        let reply = "앞부분 설명\n추천: 첫 번째 (무시됨)\n\n## 결론\n\
**추천:** 테스트를 먼저 실행하세요.\n두 번째 줄 세부 내용\n- 항목 A\n\n\n";
        let want = "**추천:** 테스트를 먼저 실행하세요.\n두 번째 줄 세부 내용\n- 항목 A";
        assert_eq!(extract_reco(reply), want);
    }

    #[test]
    fn extract_reco_none() {
        assert_eq!(extract_reco("추천 없이 그냥 텍스트\n추천은 없음\n"), "");
    }

    #[test]
    fn validate_good_note_has_no_problems() {
        assert!(validate_handoff(&good_note(), &changed()).is_empty());
    }

    #[test]
    fn validate_flags_short_note() {
        let p = validate_handoff("## Goal\nshort", &[]);
        assert!(p.iter().any(|s| s == "too short"), "{p:?}");
    }

    #[test]
    fn validate_flags_missing_section() {
        let note = good_note().split("## Exact").next().unwrap().to_string();
        let p = validate_handoff(&note, &changed());
        assert!(p.iter().any(|s| s == "missing: exact"), "{p:?}");
    }

    #[test]
    fn validate_accepts_korean_headings() {
        let note = "## 목표\n핸드오프 검증을 고쳐서 새 세션이 맥락을 잃지 않고 이어가도록 한다. 설명을 조금 더 길게 채우기 위해 문장을 덧붙인다.\n\n\
## 결정\n표준 라이브러리만 쓴다. 추천 줄은 그대로 둔다.\n\n## 파일\n- crates/core/src/rotate.rs: validate_handoff.\n\n\
## 진행\n테스트 작성 중이다.\n\n## 열린 질문\n없음.\n\n## 선호\n최소 diff를 선호한다.\n\n## 정확\ncargo test -q -p chaude-core rotate 를 실행한다.\n";
        let p = validate_handoff(note, &[]);
        assert!(p.is_empty(), "{p:?}");
    }

    // Mock of a resident child that answers the handoff in Korean prose, without the template headings.
    #[test]
    fn validate_flags_korean_prose_without_headings() {
        let note = "핸드오프 검증 실패의 원인은 번역 시스템 프롬프트가 한국어만 출력하도록 강제했기 때문이다. \
이번 턴에서는 템플릿 제목 없이 문단만 적었고, 새 세션이 읽을 수 있는 구조가 없다. 추가 설명을 덧붙여 길이는 충분히 채운다.";
        let p = validate_handoff(note, &[]);
        assert!(p.iter().any(|s| s.starts_with("missing: ")), "{p:?}");
    }

    // The template allows "none" per section: a note of headings only still passes (length counts the headings too).
    #[test]
    fn validate_accepts_all_none_template() {
        let note = "## Goal\nnone\n\n## Decisions\nnone\n\n## Files created/changed\nnone\n\n## In-progress work\nnone\n\n\
## Open questions\nnone\n\n## User preferences/instructions\nnone\n\n## Exact codes, names or numbers the user gave\nnone";
        let p = validate_handoff(note, &[]);
        assert!(p.is_empty(), "{p:?}");
    }

    // Mock of a child that answers with a short Korean reply, not the note: the too-short problem is reported.
    #[test]
    fn validate_flags_short_korean_reply() {
        let p = validate_handoff("알겠습니다. 핸드오프를 작성하겠습니다.", &[]);
        assert!(p.iter().any(|s| s == "too short"), "{p:?}");
    }

    // The handoff template itself carries every heading the validator needs, so a filled template passes.
    #[test]
    fn handoff_prompt_template_passes_validator() {
        let template = &HANDOFF_PROMPT[HANDOFF_PROMPT.find("## Goal").expect("template")..];
        let note = format!("{template}\n{}", "filled fact line. ".repeat(20));
        let p = validate_handoff(&note, &[]);
        assert!(p.is_empty(), "{p:?}");
    }

    // Live check (run by hand, needs claude CLI): validates every <role>.reply.txt in CHAUDE_HANDOFF_LIVE_DIR.
    #[test]
    #[ignore]
    fn live_handoff_replies_validate() {
        let dir = std::env::var("CHAUDE_HANDOFF_LIVE_DIR").expect("CHAUDE_HANDOFF_LIVE_DIR");
        for role in ["tui", "coder"] {
            let note = std::fs::read_to_string(format!("{dir}/{role}.reply.txt")).expect("reply");
            let p = validate_handoff(&note, &[]);
            println!(
                "{role}: {} chars, problems: {p:?}",
                note.trim().chars().count()
            );
            assert!(p.is_empty(), "{role}: {p:?}");
        }
    }

    #[test]
    // The changed files are not required in the note: a child that drops a file name still passes (headings and length only).
    fn validate_does_not_require_file_names() {
        let mut files = vec!["internal/harness/repl.go".to_string()];
        files.extend(changed());
        let p = validate_handoff(&good_note(), &files);
        assert!(p.is_empty(), "{p:?}");
    }

    #[test]
    fn with_reco_round_trip_and_preservation() {
        let reply = "설명입니다.\n> **추천:** 다음 단계는 테스트 실행입니다.\n- 이유: 빠른 검증\n";
        let reco = extract_reco(reply);
        assert_eq!(
            reco,
            "> **추천:** 다음 단계는 테스트 실행입니다.\n- 이유: 빠른 검증"
        );
        let snapshot = "## Goal\n핸드오프 테스트 작업 진행 중.\n";
        let out = with_reco(&reco, snapshot);
        assert!(out.starts_with(&format!(
            "## Previous recommendation (verbatim)\n{reco}\n\n"
        )));
        assert!(out.ends_with(snapshot));
        assert!(reco_preserved(&reco, &out));
        assert!(!reco_preserved(&reco, snapshot));
    }

    #[test]
    fn with_reco_empty_is_unchanged() {
        let snapshot = "## Goal\n본문\n";
        assert_eq!(with_reco("", snapshot), snapshot);
        assert!(reco_preserved("", snapshot));
    }
}
