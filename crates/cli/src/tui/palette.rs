// The one TUI palette: every SGR the transcript, status rows, ask card, permission prompt and tables emit.
// ANSI 16 named colours only (30-37, 90-97): no RGB, no 256 index, and no background fill under text, so the
// terminal's own light or dark theme sets the shade and Windows consoles and JetBrains render the same roles.
// Names say what a role marks, not which colour it happens to be.

pub const RESET: &str = "\x1b[0m";
pub const FG_OFF: &str = "\x1b[39m";
pub const BOLD_ON: &str = "\x1b[1m";
pub const BOLD_OFF: &str = "\x1b[22m";
pub const DIM_ON: &str = "\x1b[2m";
pub const ITALIC_ON: &str = "\x1b[3m";
pub const ITALIC_OFF: &str = "\x1b[23m";
pub const UNDERLINE_ON: &str = "\x1b[4m";
pub const UNDERLINE_OFF: &str = "\x1b[24m";

// (1) User input: bold text behind a cyan gutter. The gutter's SGR stays in the lead so wrapped rows repeat it.
pub const USER_GUTTER: &str = "\x1b[36m▌ \x1b[39m\x1b[1m";

// (2) Assistant reply: default foreground; headings bold cyan, inline code yellow, table borders dark gray.
pub const HEADING_ON: &str = "\x1b[1;36m";
pub const CODE_ON: &str = "\x1b[33m";
pub const TABLE_ON: &str = "\x1b[90m";
pub const LINK_ON: &str = "\x1b[34m";
pub const LINK_URL_ON: &str = "\x1b[4m\x1b[34m";
pub const LINK_URL_OFF: &str = "\x1b[24m\x1b[39m";

// (3) Questions and choices: yellow box for the ask card and permission prompt, bold yellow labels, yellow gutter.
pub const ASK_ON: &str = "\x1b[33m";
pub const ACCENT_ON: &str = "\x1b[1;33m";
pub const ASK_GUTTER: &str = "\x1b[33m▌ \x1b[39m";

// (4) Tool and agent activity and done lines: dim gray; the agent label inside them is magenta.
pub const MUTED_ON: &str = "\x1b[90m";
pub const AGENT_LABEL_ON: &str = "\x1b[35m";

// (5) Status: success green, error red, warning yellow. The status bar is MUTED_ON.
pub const OK_ON: &str = "\x1b[32m";
pub const ERR_ON: &str = "\x1b[31m";
pub const WARN_ON: &str = "\x1b[33m";

// (6) System notes and hints: dim italic.
pub const NOTE_ON: &str = "\x1b[2m\x1b[3m";
pub const NOTE_OFF: &str = "\x1b[22m\x1b[23m";

// A question or permission box in the ask colour: a bold title on the top rule, each body line behind a yellow
// rail. No right border: a fixed width would break when the terminal wraps a long line.
pub fn card(title: &str, lines: &[String]) -> Vec<String> {
    let mut out = vec![format!(
        "{ASK_ON}╭─ {ACCENT_ON}{title}{BOLD_OFF}{ASK_ON} ─{FG_OFF}"
    )];
    out.extend(lines.iter().map(|l| format!("{ASK_ON}│ {FG_OFF}{l}")));
    out.push(format!("{ASK_ON}╰─{FG_OFF}"));
    out
}
