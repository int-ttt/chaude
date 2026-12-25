//! UI language. Resolved once at startup: settings `language` (set by /lang) > env CHAUDE_LANG > OS locale.
//! Auto maps a Korean locale to ko and anything else to en. The resolved value is exported as
//! CHAUDE_LANG so child claude processes (main, coders, prompter) follow the same language.

use std::fmt::Display;
use std::sync::atomic::{AtomicU8, Ordering};

pub const ENV_KEY: &str = "CHAUDE_LANG";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Ko,
    En,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::Ko => "ko",
            Lang::En => "en",
        }
    }

    // The name Claude Code reads from its `language` setting (passed as --settings to every child, so a user-level
    // "korean" cannot pin the reply language).
    pub fn claude_name(self) -> &'static str {
        match self {
            Lang::Ko => "korean",
            Lang::En => "english",
        }
    }
}

// A user preference: `auto` defers to the next source, a language pins it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pref {
    Auto,
    Fixed(Lang),
}

// Pure: "auto", "ko", "en" (case-insensitive, region suffix allowed like "ko-KR"). Unknown or empty -> None.
pub fn parse_pref(raw: &str) -> Option<Pref> {
    let s = raw.trim().to_ascii_lowercase();
    let base = s.split(['-', '_', '.']).next().unwrap_or_default();
    match base {
        "auto" => Some(Pref::Auto),
        "ko" => Some(Pref::Fixed(Lang::Ko)),
        "en" => Some(Pref::Fixed(Lang::En)),
        _ => None,
    }
}

// Pure: a locale string (e.g. "ko_KR.UTF-8", "ko-KR") to a language. Korean -> ko, everything else -> en.
pub fn lang_from_locale(locale: &str) -> Lang {
    if locale.trim().to_ascii_lowercase().starts_with("ko") {
        Lang::Ko
    } else {
        Lang::En
    }
}

// Pure resolve: config (/lang) > env > locale. An unknown env or config value is skipped, not fatal.
pub fn resolve(env: Option<&str>, config: Option<&str>, locale: Option<&str>) -> Lang {
    for raw in [config, env].into_iter().flatten() {
        match parse_pref(raw) {
            Some(Pref::Fixed(l)) => return l,
            Some(Pref::Auto) | None => {}
        }
    }
    lang_from_locale(locale.unwrap_or_default())
}

// The OS locale string. Unix: LC_ALL, LC_MESSAGES, LANG (first non-empty), then on macOS the first AppleLanguages
// entry. Windows: GetUserDefaultLocaleName.
#[cfg(not(windows))]
pub fn os_locale() -> Option<String> {
    os_locale_with(|k| std::env::var(k).ok(), apple_languages_raw)
}

// The os_locale lookup with the env reader and the macOS command injected, so tests can mock both.
#[cfg(not(windows))]
fn os_locale_with(
    var: impl Fn(&str) -> Option<String>,
    apple: impl FnOnce() -> Option<String>,
) -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| var(k))
        .find(|v| !v.trim().is_empty())
        .or_else(|| apple().and_then(|out| first_apple_language(&out)))
}

// The first quoted entry of `defaults read -g AppleLanguages`, e.g. "(\n    \"ko-KR\",\n    \"en-US\"\n)".
#[cfg(not(windows))]
fn first_apple_language(text: &str) -> Option<String> {
    let rest = &text[text.find('"')? + 1..];
    let v = rest[..rest.find('"')?].trim();
    (!v.is_empty()).then(|| v.to_string())
}

// The AppleLanguages list from macOS defaults. None when the command fails.
#[cfg(target_os = "macos")]
fn apple_languages_raw() -> Option<String> {
    let out = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn apple_languages_raw() -> Option<String> {
    None
}

// Set by chaude next to CHAUDE_LANG when that value is its own export for an auto pref (not a user pin).
pub const SOURCE_KEY: &str = "CHAUDE_LANG_SOURCE";
pub const SOURCE_AUTO: &str = "auto";

// Pure live rule: settings > CHAUDE_LANG > OS locale, except that a CHAUDE_LANG marked as chaude's auto export is
// not a pin, so a nested session follows the OS again. Returns the language and whether it came from auto (the
// caller then exports the marker). A user-set CHAUDE_LANG under auto still wins and stays unmarked.
pub fn live_pure(
    env: Option<&str>,
    marker: Option<&str>,
    config: Option<&str>,
    locale: Option<&str>,
) -> (Lang, bool) {
    let auto = !matches!(config.and_then(parse_pref), Some(Pref::Fixed(_)));
    let env = if auto && marker.map(str::trim) == Some(SOURCE_AUTO) {
        None
    } else {
        env
    };
    let user_pin = auto && matches!(env.and_then(parse_pref), Some(Pref::Fixed(_)));
    (resolve(env, config, locale), auto && !user_pin)
}

// live_pure over the process env and the OS locale.
pub fn live_lang(config: Option<&str>) -> (Lang, bool) {
    let env = std::env::var(ENV_KEY).ok();
    let marker = std::env::var(SOURCE_KEY).ok();
    live_pure(
        env.as_deref(),
        marker.as_deref(),
        config,
        os_locale().as_deref(),
    )
}

// Resolves the live language and publishes it for child processes: CHAUDE_LANG always, and the marker only when the
// value came from auto. The caller sets it as current.
pub fn export_live(config: Option<&str>) -> Lang {
    let (lang, from_auto) = live_lang(config);
    // SAFETY: called on the main thread at startup or at a /lang pick, before any other thread reads these variables.
    unsafe {
        std::env::set_var(ENV_KEY, lang.code());
        if from_auto {
            std::env::set_var(SOURCE_KEY, SOURCE_AUTO);
        } else {
            std::env::remove_var(SOURCE_KEY);
        }
    }
    lang
}

#[cfg(windows)]
pub fn os_locale() -> Option<String> {
    unsafe extern "system" {
        fn GetUserDefaultLocaleName(buf: *mut u16, len: i32) -> i32;
    }
    let mut buf = [0u16; 85];
    // SAFETY: the buffer length is passed exactly; the call writes at most that many UTF-16 units.
    let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 1 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..n as usize - 1]))
}

// Process-wide language. Defaults to Ko so unit tests that assert Korean text keep passing.
static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn current() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::En,
        _ => Lang::Ko,
    }
}

pub fn set_current(lang: Lang) {
    CURRENT.store(
        match lang {
            Lang::Ko => 0,
            Lang::En => 1,
        },
        Ordering::Relaxed,
    );
}

// Catalog of user-visible strings. Add a variant, then one arm per language in `text`
// (the matches are exhaustive, so a new language fails to compile until every arm exists).
// Templates use {0}, {1}... filled by `fill`/`tf`; placeholder order may differ per language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Msg {
    StateRunning,
    StateDone,
    StateFailed,
    StateQueued,
    StateInterrupted,
    StateTimeout,
    NewMessage,
    NoAgents,
    Error,
    EmptyResponse,
    TimedOut,
    DefaultSession,
    PrompterFailed,
    TuiFailed,
    AgentRuleMissing,
    AgentDoneTag,
    AgentFailedTag,
    Inherit,
    Measure,
    RecordTitle,
    RecordMatching,
    RecordNoneHere,
    RecordRow,
    WorkerCap,
    BusySlash,
    UsageLoading,
    UsageEmpty,
    UsageFailed,
    InputBusy,
    InputIdle,
    SettingsNoPath,
    SettingsSaved,
    SettingsSaveFailed,
    SettingsNextSession,
    RetainDays,
    ExtraCoders,
    ScrollHint,
    BusyRow,
    QueueMore,
    QueueItem,
    TurnTokens,
    TokensUnit,
    StageStart,
    StageCall,
    StageTranslate,
    StageDone,
    StageFailed,
    CopyDone,
    CopyFailed,
    QuitHint,
    StallNote,
    TasksTitle,
    TaskRunning,
    AgentsWaiting,
    TasksMore,
    NotifyTurnDone,
    LangCurrent,
    LangSet,
    LangInvalid,
    LangPickTitle,
    LangSaveFailed,
    LangHint,
    DoctorTitle,
    DoctorChecking,
    Interjected,
    DoctorOk,
    DoctorWarn,
    DoctorFail,
    DoctorFixLabel,
    DoctorNoFix,
    DoctorSummary,
    DoctorCheckOld,
    DoctorCheckPath,
    DoctorCheckUchg,
    DoctorCheckHooks,
    DoctorCheckLogin,
    DoctorCheckTarget,
    DoctorOldNone,
    DoctorOldClean,
    DoctorOldFound,
    DoctorOldUnknown,
    DoctorOldFix,
    DoctorPathOk,
    DoctorPathNone,
    DoctorPathNoneFix,
    DoctorPathShadow,
    DoctorPathShadowFix,
    DoctorUchgClear,
    DoctorUchgLocked,
    DoctorUchgFix,
    DoctorUchgStatFailed,
    DoctorUchgNa,
    DoctorHooksOk,
    DoctorHooksMissing,
    DoctorHooksNoFile,
    DoctorHooksBad,
    DoctorHooksFix,
    DoctorLoginOk,
    DoctorLoginNo,
    DoctorLoginUnknown,
    DoctorLoginFix,
    DoctorTargetNone,
    DoctorTargetOk,
    DoctorTargetBig,
    DoctorTargetFix,
    BarIdle,
    BarRunning,
    BarTurn,
    BarAgent,
    BarAgentsRunning,
    BarBg,
    BarQueued,
    BarRot,
    BarMode,
    BarCtx,
    BarTok,
    BarAgentsFgBg,
    BarHeld,
    BarLastTokens,
    NoticeOrphan,
    NoticeBudget,
    NoticeRotated,
    NoticeNewSession,
    NoticeQuiet,
    PermTitle,
    QuestionTitle,
    PermAsk,
    PermAllow,
    PermDeny,
}

pub fn text(lang: Lang, msg: Msg) -> &'static str {
    match (lang, msg) {
        (Lang::Ko, Msg::StateRunning) => "실행 중",
        (Lang::En, Msg::StateRunning) => "running",
        (Lang::Ko, Msg::StateDone) => "완료",
        (Lang::En, Msg::StateDone) => "done",
        (Lang::Ko, Msg::StateFailed) => "실패",
        (Lang::En, Msg::StateFailed) => "failed",
        (Lang::Ko, Msg::StateQueued) => "대기",
        (Lang::En, Msg::StateQueued) => "queued",
        (Lang::Ko, Msg::StateInterrupted) => "중단",
        (Lang::En, Msg::StateInterrupted) => "interrupted",
        (Lang::Ko, Msg::NewMessage) => "↓ 새 메시지",
        (Lang::En, Msg::NewMessage) => "↓ new message",
        (Lang::Ko, Msg::NoAgents) => "에이전트 없음",
        (Lang::En, Msg::NoAgents) => "no agents yet",
        (Lang::Ko, Msg::StateTimeout) => "타임아웃",
        (Lang::En, Msg::StateTimeout) => "timeout",
        (Lang::Ko, Msg::Error) => "오류: {0}",
        (Lang::En, Msg::Error) => "error: {0}",
        (Lang::Ko, Msg::EmptyResponse) => "빈 응답",
        (Lang::En, Msg::EmptyResponse) => "empty response",
        (Lang::Ko, Msg::TimedOut) => "{0}초 시간초과",
        (Lang::En, Msg::TimedOut) => "timed out after {0}s",
        (Lang::Ko, Msg::DefaultSession) => "{0}: 기본 세션으로 시작",
        (Lang::En, Msg::DefaultSession) => "{0}: starting a default session",
        (Lang::Ko, Msg::PrompterFailed) => "prompter 실패({0}): 원문 그대로 메인에 보냄",
        (Lang::En, Msg::PrompterFailed) => "prompter failed ({0}): original sent to main as is",
        (Lang::Ko, Msg::TuiFailed) => "haiku-output 실패({0}): 메인 원문 표시",
        (Lang::En, Msg::TuiFailed) => "haiku-output failed ({0}): showing main's original",
        (Lang::Ko, Msg::AgentRuleMissing) => "에이전트 규칙 없음({0})",
        (Lang::En, Msg::AgentRuleMissing) => "no agent rule ({0})",
        (Lang::Ko, Msg::AgentDoneTag) => "[agent 완료]",
        (Lang::En, Msg::AgentDoneTag) => "[agent done]",
        (Lang::Ko, Msg::AgentFailedTag) => "[agent 실패]",
        (Lang::En, Msg::AgentFailedTag) => "[agent failed]",
        (Lang::Ko, Msg::Inherit) => "상속",
        (Lang::En, Msg::Inherit) => "inherit",
        (Lang::Ko, Msg::Measure) => "[측정] {0}",
        (Lang::En, Msg::Measure) => "[measure] {0}",
        (Lang::Ko, Msg::RecordTitle) => "record projects (/resume <번호|이름|검색어> opens one):",
        (Lang::En, Msg::RecordTitle) => "record projects (/resume <number|name|search> opens one):",
        (Lang::Ko, Msg::RecordMatching) => {
            "record projects matching {0} (/resume <이름> opens one):"
        }
        (Lang::En, Msg::RecordMatching) => {
            "record projects matching {0} (/resume <name> opens one):"
        }
        (Lang::Ko, Msg::RecordNoneHere) => "이 폴더의 세션이 없습니다 (no sessions in this folder)",
        (Lang::En, Msg::RecordNoneHere) => "no sessions in this folder",
        (Lang::Ko, Msg::RecordRow) => "{0} · 파일 {1}개 · {2}",
        (Lang::En, Msg::RecordRow) => "{0} · {1} files · {2}",
        (Lang::Ko, Msg::WorkerCap) => {
            "워커 세션 상한({0}개)에 도달해 새 세션을 시작하지 않습니다. 기존 세션을 정리하거나 -max-workers 값을 올려 주세요."
        }
        (Lang::En, Msg::WorkerCap) => {
            "Worker session cap ({0}) reached; no new session started. Clean up sessions or raise -max-workers."
        }
        (Lang::Ko, Msg::BusySlash) => {
            "생각 중에는 /usage, /version, /help, /status, /mode, /mouse, /view 만 사용할 수 있습니다. 답변이 끝난 뒤 다시 입력해 주세요."
        }
        (Lang::En, Msg::BusySlash) => {
            "While a reply is in progress only /usage, /version, /help, /status, /mode, /mouse, /view work. Enter it again after the reply."
        }
        (Lang::Ko, Msg::UsageLoading) => "조회 중…",
        (Lang::En, Msg::UsageLoading) => "loading…",
        (Lang::Ko, Msg::UsageEmpty) => "/usage 결과를 읽지 못했습니다.",
        (Lang::En, Msg::UsageEmpty) => "could not read the /usage result.",
        (Lang::Ko, Msg::UsageFailed) => "/usage 조회에 실패했습니다: {0}",
        (Lang::En, Msg::UsageFailed) => "/usage failed: {0}",
        (Lang::Ko, Msg::InputBusy) => "생각중 - 추가 입력은 한 번에 합쳐 처리",
        (Lang::En, Msg::InputBusy) => "thinking - extra input is merged into one",
        (Lang::Ko, Msg::InputIdle) => "대기 - 프롬프트 입력",
        (Lang::En, Msg::InputIdle) => "waiting - enter a prompt",
        (Lang::Ko, Msg::SettingsNoPath) => "설정 경로를 알 수 없음 (작업 폴더 없음)",
        (Lang::En, Msg::SettingsNoPath) => "settings path unknown (no working folder)",
        (Lang::Ko, Msg::SettingsSaved) => {
            "설정 저장: {0} · 보존 기간·추가 coder 수·메인 모델은 다음 세션 시작 시 적용"
        }
        (Lang::En, Msg::SettingsSaved) => {
            "settings saved: {0} · retention, extra coders and main model apply at the next session start"
        }
        (Lang::Ko, Msg::SettingsSaveFailed) => "설정 저장 실패: {0}",
        (Lang::En, Msg::SettingsSaveFailed) => "settings save failed: {0}",
        (Lang::Ko, Msg::SettingsNextSession) => "  변경은 다음 세션 시작 시 적용됩니다.",
        (Lang::En, Msg::SettingsNextSession) => "  Changes apply at the next session start.",
        (Lang::Ko, Msg::RetainDays) => "{0}일 (0 = 영구 보존)",
        (Lang::En, Msg::RetainDays) => "{0} days (0 = keep forever)",
        (Lang::Ko, Msg::ExtraCoders) => "{0} (추가 coder ({1}초) 수, 0-8)",
        (Lang::En, Msg::ExtraCoders) => "{0} (extra coders, idle {1}s, 0-8)",
        (Lang::Ko, Msg::ScrollHint) => "  … {0}-{1}/{2} (마우스 휠로 스크롤)",
        (Lang::En, Msg::ScrollHint) => "  … {0}-{1}/{2} (scroll with mouse wheel)",
        (Lang::Ko, Msg::BusyRow) => "생각중-{0}-메인",
        (Lang::En, Msg::BusyRow) => "thinking-{0}-main",
        (Lang::Ko, Msg::QueueMore) => "  … +{0} 대기",
        (Lang::En, Msg::QueueMore) => "  … +{0} queued",
        (Lang::Ko, Msg::QueueItem) => "  대기 {0}",
        (Lang::En, Msg::QueueItem) => "  queued {0}",
        (Lang::Ko, Msg::TasksTitle) => "작업 목록",
        (Lang::En, Msg::TasksTitle) => "Tasks",
        (Lang::Ko, Msg::TaskRunning) => "진행 중",
        (Lang::En, Msg::TaskRunning) => "in progress",
        (Lang::Ko, Msg::AgentsWaiting) => "에이전트 {0}개 대기 중",
        (Lang::En, Msg::AgentsWaiting) => "{0} agents waiting",
        (Lang::Ko, Msg::TasksMore) => "  … +{0}",
        (Lang::En, Msg::TasksMore) => "  … +{0}",
        (Lang::Ko, Msg::NotifyTurnDone) => "답변 완료",
        (Lang::En, Msg::NotifyTurnDone) => "Reply done",
        (Lang::Ko, Msg::TurnTokens) => "턴: {0} 입력 · {1} 출력 · {2} 캐시",
        (Lang::En, Msg::TurnTokens) => "turn: {0} in · {1} out · {2} cache",
        (Lang::Ko, Msg::TokensUnit) => "토큰",
        (Lang::En, Msg::TokensUnit) => "tok",
        (Lang::Ko, Msg::StageStart) => "· {0} 처리중",
        (Lang::En, Msg::StageStart) => "· {0} working",
        (Lang::Ko, Msg::StageCall) => "· {0} 호출",
        (Lang::En, Msg::StageCall) => "· {0} calling",
        (Lang::Ko, Msg::StageTranslate) => "· {0} 번역중",
        (Lang::En, Msg::StageTranslate) => "· {0} translating",
        (Lang::Ko, Msg::StageDone) => "· {0} 완료",
        (Lang::En, Msg::StageDone) => "· {0} done",
        (Lang::Ko, Msg::StageFailed) => "· {0} 실패: {1}",
        (Lang::En, Msg::StageFailed) => "· {0} failed: {1}",
        (Lang::Ko, Msg::CopyDone) => "복사됨 ({0}자)",
        (Lang::En, Msg::CopyDone) => "copied ({0} chars)",
        (Lang::Ko, Msg::CopyFailed) => "복사 실패: {0}",
        (Lang::En, Msg::CopyFailed) => "copy failed: {0}",
        (Lang::Ko, Msg::QuitHint) => "ctrl+x를 한 번 더 누르면 종료",
        (Lang::En, Msg::QuitHint) => "press ctrl+x again to quit",
        (Lang::Ko, Msg::StallNote) => " · 멈췄을 수 있음 {0}분 무응답",
        (Lang::En, Msg::StallNote) => " · may be stalled, silent for {0} min",
        (Lang::Ko, Msg::LangCurrent) => "언어: {0} (적용 중: {1})",
        (Lang::En, Msg::LangCurrent) => "language: {0} (in use: {1})",
        (Lang::Ko, Msg::LangSet) => {
            "언어 {0} 저장됨. 화면은 바로 바뀌고, 실행 중인 메인과 에이전트는 다음 프롬프트부터 이 언어로 답합니다."
        }
        (Lang::En, Msg::LangSet) => {
            "language {0} saved. The screen switched now; the running main and agents reply in it from the next prompt."
        }
        (Lang::Ko, Msg::LangInvalid) => "알 수 없는 언어 {0} (ko | en | auto)",
        (Lang::En, Msg::LangInvalid) => "unknown language {0} (ko | en | auto)",
        (Lang::Ko, Msg::LangPickTitle) => "언어 선택  (↑/↓ 또는 1-2 · enter 적용 · esc 취소)",
        (Lang::En, Msg::LangPickTitle) => "Language  (↑/↓ or 1-2 · enter apply · esc cancel)",
        (Lang::Ko, Msg::LangSaveFailed) => "언어 저장 실패: {0}",
        (Lang::En, Msg::LangSaveFailed) => "language save failed: {0}",
        (Lang::Ko, Msg::LangHint) => "/lang ko | en | auto 로 바꿉니다",
        (Lang::En, Msg::LangHint) => "change with /lang ko | en | auto",
        (Lang::Ko, Msg::DoctorTitle) => "chaude 점검",
        (Lang::En, Msg::DoctorTitle) => "chaude doctor",
        (Lang::Ko, Msg::DoctorChecking) => "점검 중…",
        (Lang::En, Msg::DoctorChecking) => "checking…",
        (Lang::Ko, Msg::Interjected) => "(답변 중 끼어들기로 전달됨)",
        (Lang::En, Msg::Interjected) => "(interjected mid-turn)",
        (Lang::Ko, Msg::DoctorOk) => "OK",
        (Lang::En, Msg::DoctorOk) => "OK",
        (Lang::Ko, Msg::DoctorWarn) => "경고",
        (Lang::En, Msg::DoctorWarn) => "WARN",
        (Lang::Ko, Msg::DoctorFail) => "실패",
        (Lang::En, Msg::DoctorFail) => "FAIL",
        (Lang::Ko, Msg::DoctorFixLabel) => "조치",
        (Lang::En, Msg::DoctorFixLabel) => "fix",
        (Lang::Ko, Msg::DoctorNoFix) => "조치 없음",
        (Lang::En, Msg::DoctorNoFix) => "nothing to do",
        (Lang::Ko, Msg::DoctorSummary) => "OK {0} · 경고 {1} · 실패 {2}",
        (Lang::En, Msg::DoctorSummary) => "OK {0} · WARN {1} · FAIL {2}",
        (Lang::Ko, Msg::DoctorCheckOld) => "다른 chaude 설치",
        (Lang::En, Msg::DoctorCheckOld) => "other chaude installs",
        (Lang::Ko, Msg::DoctorCheckPath) => "PATH 순서",
        (Lang::En, Msg::DoctorCheckPath) => "PATH order",
        (Lang::Ko, Msg::DoctorCheckUchg) => "설치본 잠금(uchg)",
        (Lang::En, Msg::DoctorCheckUchg) => "install lock (uchg)",
        (Lang::Ko, Msg::DoctorCheckHooks) => "프로젝트 훅 연결",
        (Lang::En, Msg::DoctorCheckHooks) => "project hook wiring",
        (Lang::Ko, Msg::DoctorCheckLogin) => "Claude 로그인",
        (Lang::En, Msg::DoctorCheckLogin) => "claude login",
        (Lang::Ko, Msg::DoctorCheckTarget) => "target/ 크기",
        (Lang::En, Msg::DoctorCheckTarget) => "target/ size",
        (Lang::Ko, Msg::DoctorOldNone) => "0.12.0 미만 chaude 없음",
        (Lang::En, Msg::DoctorOldNone) => "no chaude older than 0.12.0",
        (Lang::Ko, Msg::DoctorOldClean) => "0.12.0 이상: {0} (버전 {1})",
        (Lang::En, Msg::DoctorOldClean) => "0.12.0 or newer: {0} (version {1})",
        (Lang::Ko, Msg::DoctorOldFound) => "0.12.0 미만 설치: {0} (버전 {1})",
        (Lang::En, Msg::DoctorOldFound) => "older install: {0} (version {1})",
        (Lang::Ko, Msg::DoctorOldUnknown) => "버전을 알 수 없는 설치: {0}",
        (Lang::En, Msg::DoctorOldUnknown) => "version unknown: {0}",
        (Lang::Ko, Msg::DoctorOldFix) => "오래된 복사본이면 지우세요: rm {0}",
        (Lang::En, Msg::DoctorOldFix) => "remove it if it is an old copy: rm {0}",
        (Lang::Ko, Msg::DoctorPathOk) => "PATH 첫 항목: {0}",
        (Lang::En, Msg::DoctorPathOk) => "first on PATH: {0}",
        (Lang::Ko, Msg::DoctorPathNone) => "PATH에 chaude가 없습니다",
        (Lang::En, Msg::DoctorPathNone) => "chaude is not on PATH",
        (Lang::Ko, Msg::DoctorPathNoneFix) => {
            "설치 폴더를 PATH에 넣으세요. 예: export PATH=\"$HOME/.local/bin:$PATH\""
        }
        (Lang::En, Msg::DoctorPathNoneFix) => {
            "add the install dir to PATH, e.g. export PATH=\"$HOME/.local/bin:$PATH\""
        }
        (Lang::Ko, Msg::DoctorPathShadow) => "PATH 첫 항목은 {0}, 실행 중인 파일은 {1}",
        (Lang::En, Msg::DoctorPathShadow) => "first on PATH is {0}, this binary is {1}",
        (Lang::Ko, Msg::DoctorPathShadowFix) => {
            "이 설치 폴더를 {0}보다 PATH 앞에 두거나 {0}를 지우세요"
        }
        (Lang::En, Msg::DoctorPathShadowFix) => {
            "put this install dir before {0} in PATH, or remove {0}"
        }
        (Lang::Ko, Msg::DoctorUchgClear) => "uchg 플래그 없음: {0}",
        (Lang::En, Msg::DoctorUchgClear) => "no uchg flag: {0}",
        (Lang::Ko, Msg::DoctorUchgLocked) => "uchg 플래그 있음(잠김): {0}",
        (Lang::En, Msg::DoctorUchgLocked) => "uchg flag set (locked): {0}",
        (Lang::Ko, Msg::DoctorUchgFix) => "업데이트가 막히면 chflags nouchg {0}",
        (Lang::En, Msg::DoctorUchgFix) => "if updates fail: chflags nouchg {0}",
        (Lang::Ko, Msg::DoctorUchgStatFailed) => "stat 실패: {0}",
        (Lang::En, Msg::DoctorUchgStatFailed) => "stat failed: {0}",
        (Lang::Ko, Msg::DoctorUchgNa) => "macOS가 아니라 건너뜀",
        (Lang::En, Msg::DoctorUchgNa) => "not macOS, skipped",
        (Lang::Ko, Msg::DoctorHooksOk) => "생성 훅 {0}개 모두 연결됨 ({1})",
        (Lang::En, Msg::DoctorHooksOk) => "all {0} generated hooks wired in {1}",
        (Lang::Ko, Msg::DoctorHooksMissing) => "생성 훅 {1}개 중 {0}개 없음 ({2})",
        (Lang::En, Msg::DoctorHooksMissing) => "{0} of {1} generated hooks missing in {2}",
        (Lang::Ko, Msg::DoctorHooksNoFile) => "설정 파일 없음: {0}",
        (Lang::En, Msg::DoctorHooksNoFile) => "no settings file: {0}",
        (Lang::Ko, Msg::DoctorHooksBad) => "설정 파일을 읽을 수 없음: {0}",
        (Lang::En, Msg::DoctorHooksBad) => "settings file unreadable: {0}",
        (Lang::Ko, Msg::DoctorHooksFix) => {
            "이 프로젝트에서 chaude를 한 번 실행하면 훅 설정이 복구됩니다"
        }
        (Lang::En, Msg::DoctorHooksFix) => {
            "run chaude once in this project to restore the hook settings"
        }
        (Lang::Ko, Msg::DoctorLoginOk) => "로그인됨 ({0})",
        (Lang::En, Msg::DoctorLoginOk) => "logged in ({0})",
        (Lang::Ko, Msg::DoctorLoginNo) => "claude auth status: 로그인 안 됨",
        (Lang::En, Msg::DoctorLoginNo) => "claude auth status: not logged in",
        (Lang::Ko, Msg::DoctorLoginUnknown) => "로그인 확인 불가 (macOS는 키체인에 보관할 수 있음)",
        (Lang::En, Msg::DoctorLoginUnknown) => {
            "login not confirmed (macOS may keep it in Keychain)"
        }
        (Lang::Ko, Msg::DoctorLoginFix) => "터미널에서 claude login 을 실행하세요",
        (Lang::En, Msg::DoctorLoginFix) => "run claude login in a terminal",
        (Lang::Ko, Msg::DoctorTargetNone) => "target/ 없음 ({0})",
        (Lang::En, Msg::DoctorTargetNone) => "no target/ under {0}",
        (Lang::Ko, Msg::DoctorTargetOk) => "{0} GB",
        (Lang::En, Msg::DoctorTargetOk) => "{0} GB",
        (Lang::Ko, Msg::DoctorTargetBig) => "{0} GB (10 GB 초과)",
        (Lang::En, Msg::DoctorTargetBig) => "{0} GB (over 10 GB)",
        (Lang::Ko, Msg::DoctorTargetFix) => "쓰지 않는 빌드 산출물을 지우세요: rm -rf target/debug",
        (Lang::En, Msg::DoctorTargetFix) => "delete unused build output: rm -rf target/debug",
        (Lang::Ko, Msg::BarIdle) => "idle",
        (Lang::En, Msg::BarIdle) => "idle",
        (Lang::Ko, Msg::BarRunning) => "running {0}",
        (Lang::En, Msg::BarRunning) => "running {0}",
        (Lang::Ko, Msg::BarTurn) => "turn {0}s",
        (Lang::En, Msg::BarTurn) => "turn {0}s",
        (Lang::Ko, Msg::BarAgent) => "agent {0} {1}",
        (Lang::En, Msg::BarAgent) => "agent {0} {1}",
        (Lang::Ko, Msg::BarAgentsRunning) => "agents {0} running",
        (Lang::En, Msg::BarAgentsRunning) => "agents {0} running",
        (Lang::Ko, Msg::BarBg) => "(bg {0})",
        (Lang::En, Msg::BarBg) => "(bg {0})",
        (Lang::Ko, Msg::BarQueued) => "queued {0}",
        (Lang::En, Msg::BarQueued) => "queued {0}",
        (Lang::Ko, Msg::BarRot) => "rot {0}",
        (Lang::En, Msg::BarRot) => "rot {0}",
        (Lang::Ko, Msg::BarMode) => "mode {0}",
        (Lang::En, Msg::BarMode) => "mode {0}",
        (Lang::Ko, Msg::BarCtx) => "ctx {0}%",
        (Lang::En, Msg::BarCtx) => "ctx {0}%",
        (Lang::Ko, Msg::BarTok) => "{0} tok",
        (Lang::En, Msg::BarTok) => "{0} tok",
        (Lang::Ko, Msg::BarAgentsFgBg) => "agents fg {0} bg {1}",
        (Lang::En, Msg::BarAgentsFgBg) => "agents fg {0} bg {1}",
        (Lang::Ko, Msg::BarHeld) => "보류, {0} 대기",
        (Lang::En, Msg::BarHeld) => "held, waiting {0}",
        (Lang::Ko, Msg::BarLastTokens) => "마지막 입력 {0} 출력 {1} 캐시 {2}",
        (Lang::En, Msg::BarLastTokens) => "last in {0} out {1} cache {2}",
        (Lang::Ko, Msg::NoticeOrphan) => {
            "[고아] 하네스가 종료된 뒤에도 실행 중인 claude pid {0} ({1}, {2}); 그대로 둠"
        }
        (Lang::En, Msg::NoticeOrphan) => {
            "[orphan] claude pid {0} ({1}, {2}) still running after its harness died; left running"
        }
        (Lang::Ko, Msg::NoticeBudget) => "[예산] ${0} / ${1} 도달, 작업 중지됨",
        (Lang::En, Msg::NoticeBudget) => "[budget] ${0} / ${1} reached, task stopped",
        (Lang::Ko, Msg::NoticeRotated) => "── 컨텍스트 교체 #{0} ({1}; {2} → 새 세션) ──",
        (Lang::En, Msg::NoticeRotated) => "── context rotated #{0} ({1}; {2} → new) ──",
        (Lang::Ko, Msg::NoticeNewSession) => "── 새 세션 ──",
        (Lang::En, Msg::NoticeNewSession) => "── new session ──",
        (Lang::Ko, Msg::NoticeQuiet) => "[{0} 동안 출력 없음; 대기 중, Ctrl+C로 중단]",
        (Lang::En, Msg::NoticeQuiet) => "[no output for {0}; still waiting, Ctrl+C to interrupt]",
        (Lang::Ko, Msg::PermTitle) => "권한",
        (Lang::En, Msg::PermTitle) => "permission",
        (Lang::Ko, Msg::QuestionTitle) => "질문",
        (Lang::En, Msg::QuestionTitle) => "Question",
        (Lang::Ko, Msg::PermAsk) => "{0} 허용?",
        (Lang::En, Msg::PermAsk) => "Allow {0}?",
        (Lang::Ko, Msg::PermAllow) => "허용 (y)",
        (Lang::En, Msg::PermAllow) => "Allow (y)",
        (Lang::Ko, Msg::PermDeny) => "거부 (n)",
        (Lang::En, Msg::PermDeny) => "Deny (n)",
    }
}

// Pure: a user argument (ko, en, auto, ko-KR, ...) to the settings value auto | ko | en. Unknown -> None.
pub fn pref_code(raw: &str) -> Option<&'static str> {
    match parse_pref(raw)? {
        Pref::Auto => Some("auto"),
        Pref::Fixed(Lang::Ko) => Some("ko"),
        Pref::Fixed(Lang::En) => Some("en"),
    }
}

// The catalog string in the current language.
pub fn t(msg: Msg) -> &'static str {
    text(current(), msg)
}

// Fills {0}, {1}... in one pass; argument text is never rescanned for placeholders.
// An index with no matching arg is kept as written.
pub fn fill(template: &str, args: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            rest = &rest[open..];
            break;
        };
        match after[..close]
            .parse::<usize>()
            .ok()
            .and_then(|i| args.get(i))
        {
            Some(v) => out.push_str(&v.to_string()),
            None => out.push_str(&rest[open..open + close + 2]),
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

// The catalog template in the current language, filled with args.
pub fn tf(msg: Msg, args: &[&dyn Display]) -> String {
    fill(t(msg), args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_beats_env_beats_locale() {
        assert_eq!(
            resolve(Some("en"), Some("ko"), Some("en_US.UTF-8")),
            Lang::Ko
        );
        assert_eq!(
            resolve(Some("ko"), Some("en"), Some("ko_KR.UTF-8")),
            Lang::En
        );
        assert_eq!(resolve(Some("en"), None, Some("ko_KR.UTF-8")), Lang::En);
        assert_eq!(resolve(None, Some("en"), Some("ko_KR.UTF-8")), Lang::En);
        assert_eq!(resolve(None, Some("ko"), Some("en_US.UTF-8")), Lang::Ko);
    }

    #[test]
    fn auto_defers_to_locale() {
        assert_eq!(
            resolve(Some("auto"), Some("auto"), Some("ko_KR.UTF-8")),
            Lang::Ko
        );
        assert_eq!(resolve(None, Some("auto"), Some("en_US.UTF-8")), Lang::En);
        assert_eq!(resolve(None, None, Some("ja_JP.UTF-8")), Lang::En);
        assert_eq!(resolve(None, None, None), Lang::En);
    }

    #[test]
    fn auto_marker_env_is_not_a_pin() {
        // chaude's own auto export (marker set) does not pin a nested session: it follows the OS locale.
        assert_eq!(
            live_pure(Some("en"), Some("auto"), Some("auto"), Some("ko_KR.UTF-8")),
            (Lang::Ko, true)
        );
        // A user-set CHAUDE_LANG without the marker still wins under auto, and is not re-marked.
        assert_eq!(
            live_pure(Some("en"), None, Some("auto"), Some("ko_KR.UTF-8")),
            (Lang::En, false)
        );
        assert_eq!(
            live_pure(None, None, Some("auto"), Some("ko_KR.UTF-8")),
            (Lang::Ko, true)
        );
        // A fixed pref ignores the marker: the setting wins and nothing is marked.
        assert_eq!(
            live_pure(Some("en"), Some("auto"), Some("ko"), Some("en_US.UTF-8")),
            (Lang::Ko, false)
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn os_locale_falls_back_to_apple_languages() {
        let none = |_: &str| None;
        let apple = || Some("(\n    \"ko-KR\",\n    \"en-US\"\n)\n".to_string());
        assert_eq!(os_locale_with(none, apple).as_deref(), Some("ko-KR"));
        // An env locale wins, so the command is not consulted.
        let lang = |k: &str| (k == "LANG").then(|| "en_US.UTF-8".to_string());
        assert_eq!(
            os_locale_with(lang, || panic!("command not needed")).as_deref(),
            Some("en_US.UTF-8")
        );
        assert_eq!(os_locale_with(none, || None), None);
        assert_eq!(first_apple_language("(\n)"), None);
    }

    #[test]
    fn unknown_values_are_skipped() {
        assert_eq!(resolve(Some("fr"), Some("ko"), Some("en_US")), Lang::Ko);
        assert_eq!(resolve(Some(""), None, Some("ko-KR")), Lang::Ko);
        assert_eq!(parse_pref("EN"), Some(Pref::Fixed(Lang::En)));
        assert_eq!(parse_pref("ko-KR"), Some(Pref::Fixed(Lang::Ko)));
        assert_eq!(parse_pref("fr"), None);
    }

    #[test]
    fn pref_code_maps_user_input_to_settings_value() {
        assert_eq!(pref_code("EN"), Some("en"));
        assert_eq!(pref_code("ko-KR"), Some("ko"));
        assert_eq!(pref_code("auto"), Some("auto"));
        assert_eq!(pref_code("fr"), None);
        assert_eq!(pref_code(""), None);
    }

    #[test]
    fn locale_maps_korean_only() {
        assert_eq!(lang_from_locale("ko_KR.UTF-8"), Lang::Ko);
        assert_eq!(lang_from_locale("C"), Lang::En);
        assert_eq!(lang_from_locale("POSIX"), Lang::En);
    }

    #[test]
    fn catalog_renders_per_language() {
        assert_eq!(text(Lang::Ko, Msg::StateDone), "완료");
        assert_eq!(text(Lang::En, Msg::StateDone), "done");
        assert_eq!(text(Lang::En, Msg::NewMessage), "↓ new message");
        assert_eq!(text(Lang::En, Msg::NoAgents), "no agents yet");
        assert_eq!(text(Lang::Ko, Msg::DoctorSummary).matches("{").count(), 3);
        assert_eq!(
            text(Lang::En, Msg::DoctorSummary),
            "OK {0} · WARN {1} · FAIL {2}"
        );
    }

    #[test]
    fn fill_substitutes_once_without_rescanning_args() {
        assert_eq!(fill("{0}초 시간초과", &[&30]), "30초 시간초과");
        assert_eq!(fill("· {0} 실패: {1}", &[&"{1}", &"x"]), "· {1} 실패: x");
        assert_eq!(fill("a {9} b {", &[&1]), "a {9} b {");
    }
}
