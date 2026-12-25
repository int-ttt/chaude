//! Pure rendering helpers ported from the Go TUI (tui.go, links.go, usagebar.go, input.go, repl.go).
//! Nothing here touches the terminal. Each item cites the Go source it mirrors. The event loop does not
//! call these yet, so the items not wired are marked with a targeted #[allow(dead_code)] and a reason.

use std::sync::OnceLock;

use unicode_width::UnicodeWidthChar;

pub use chaude_core::usage_text::{CTX_BAR_MAX, decorate_usage, pct_value, render_bar};
pub use chaude_core::width::char_width_ea;

// The SGR roles live in palette.rs (ANSI 16 only); re-exported here so the helpers keep their paths.
pub use super::palette::{
    BOLD_OFF, BOLD_ON, DIM_ON, FG_OFF, LINK_ON as LINK_COLOR_ON, LINK_URL_OFF, LINK_URL_ON, RESET,
};
use super::palette::{CODE_ON, TABLE_ON};
// Private SGR marks (links.go:23-26): zero-width to wrap, turned into link styling by restyle.
const MARK_URL_ON: &str = "\x1b[9001m";
const MARK_PATH_ON: &str = "\x1b[9002m";
const MARK_OFF: &str = "\x1b[9003m";

type LinkFn = fn(&[u8], usize) -> Option<usize>;

// Length of the CSI escape at b[i] (ESC [ params intermediates final), or None.
// Same shape as links.go linkSGRRe: \x1b\[[0-9;:?]*[ -/]*[@-~].
pub fn csi_len(b: &[u8], i: usize) -> Option<usize> {
    if b.get(i) != Some(&0x1b) || b.get(i + 1) != Some(&b'[') {
        return None;
    }
    let mut j = i + 2;
    while j < b.len() && (b[j].is_ascii_digit() || matches!(b[j], b';' | b':' | b'?')) {
        j += 1;
    }
    while j < b.len() && (0x20..=0x2f).contains(&b[j]) {
        j += 1;
    }
    (j < b.len() && (0x40..=0x7e).contains(&b[j])).then_some(j + 1 - i)
}

// The char starting at byte i (i must be a char boundary).
fn cur_char(s: &str, i: usize) -> char {
    s[i..].chars().next().unwrap_or('\0')
}

// Plain text with CSI escapes removed.
pub fn strip_sgr(s: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < s.len() {
        match csi_len(s.as_bytes(), i) {
            Some(n) => i += n,
            None => {
                let c = cur_char(s, i);
                out.push(c);
                i += c.len_utf8();
            }
        }
    }
    out
}

// ---- Display width: go-runewidth v0.0.16 StringWidth/RuneWidth, which the Go TUI uses ----

// runewidth.go handleEnv: RUNEWIDTH_EASTASIAN ("1" = on) wins when set, else the locale decides.
pub fn east_asian() -> bool {
    static EA: OnceLock<bool> = OnceLock::new();
    *EA.get_or_init(|| match std::env::var("RUNEWIDTH_EASTASIAN") {
        Ok(v) if !v.is_empty() => v == "1",
        _ => {
            let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
                .iter()
                .filter_map(|k| std::env::var(k).ok())
                .find(|v| !v.is_empty())
                .unwrap_or_default();
            is_east_asian_locale(&locale)
        }
    })
}

// reLoc in runewidth_posix.go: ^[a-z][a-z][a-z]?(?:_[A-Z][A-Z])?\.(.+) ; returns the charset part.
fn locale_charset(locale: &str) -> Option<&str> {
    let b = locale.as_bytes();
    let mut i = 0;
    while i < b.len() && i < 3 && b[i].is_ascii_lowercase() {
        i += 1;
    }
    if !(2..=3).contains(&i) {
        return None;
    }
    if b.len() >= i + 3
        && b[i] == b'_'
        && b[i + 1].is_ascii_uppercase()
        && b[i + 2].is_ascii_uppercase()
    {
        i += 3;
    }
    if b.get(i) != Some(&b'.') || i + 1 >= b.len() {
        return None;
    }
    Some(&locale[i + 1..])
}

// runewidth_posix.go IsEastAsian/isEastAsian: C/POSIX are off; a legacy CJK charset (mblenTable) is on;
// utf-8 is on only for ja/ko/zh locales. "euc-kr" (with a dash) is not in the table, so it stays off.
pub fn is_east_asian_locale(locale: &str) -> bool {
    if locale == "POSIX" || locale == "C" {
        return false;
    }
    let b = locale.as_bytes();
    if b.len() > 1 && b[0] == b'C' && (b[1] == b'.' || b[1] == b'-') {
        return false;
    }
    let mut charset = match locale_charset(locale) {
        Some(c) => c.to_ascii_lowercase(),
        None => locale.to_ascii_lowercase(),
    };
    if charset.ends_with("@cjk_narrow") {
        return false;
    }
    if let Some(p) = charset.find('@') {
        charset.truncate(p);
    }
    const MBLEN_CJK: [&str; 15] = [
        "utf-8", "utf8", "jis", "eucjp", "euckr", "euccn", "sjis", "cp932", "cp51932", "cp936",
        "cp949", "cp950", "big5", "gbk", "gb2312",
    ];
    MBLEN_CJK.contains(&charset.as_str())
        && (!charset.starts_with('u') || ["ja", "ko", "zh"].iter().any(|p| locale.starts_with(p)))
}

// Width of one rune under the process EastAsianWidth setting (input.go rw).
pub fn char_width(c: char) -> usize {
    char_width_ea(c, east_asian())
}

fn is_ri(c: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
}

fn hangul_syllable(c: char) -> bool {
    ('\u{AC00}'..='\u{D7A3}').contains(&c)
}

// Hangul syllable with no trailing consonant (LV). Such a syllable takes V or T after it.
fn hangul_lv(c: char) -> bool {
    hangul_syllable(c) && (c as u32 - 0xAC00).is_multiple_of(28)
}

// UAX29 GB6-GB8: L x (L|V|LV|LVT); (LV|V) x (V|T); (LVT|T) x T. Decomposed jamo are L 1100-115F, V 1160-11A7, T 11A8-11FF.
fn hangul_joins(prev: char, next: char) -> bool {
    let (p, n) = (prev as u32, next as u32);
    let l = matches!(p, 0x1100..=0x115F | 0xA960..=0xA97C);
    let v = matches!(p, 0x1160..=0x11A7 | 0xD7B0..=0xD7C6);
    let t = matches!(p, 0x11A8..=0x11FF | 0xD7CB..=0xD7FB);
    let nl = matches!(n, 0x1100..=0x115F | 0xA960..=0xA97C);
    let nv = matches!(n, 0x1160..=0x11A7 | 0xD7B0..=0xD7C6);
    let nt = matches!(n, 0x11A8..=0x11FF | 0xD7CB..=0xD7FB);
    (l && (nl || nv || hangul_syllable(next)))
        || ((hangul_lv(prev) || v) && (nv || nt))
        || (((hangul_syllable(prev) && !hangul_lv(prev)) || t) && nt)
}

// Chars that attach to the cluster before them (Extend/SpacingMark, approximated by zero width).
// ZWJ, the Hangul jamo block and the format controls are handled elsewhere.
fn is_extend(c: char) -> bool {
    match c as u32 {
        0xFE0E | 0xFE0F | 0x1F3FB..=0x1F3FF => true,
        0x1160..=0x11FF | 0xD7B0..=0xD7FB => false,
        0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF => false,
        _ => c.width() == Some(0) && !c.is_control(),
    }
}

// Splits s into extended grapheme clusters, approximating UAX29 (go-runewidth uses uniseg for StringWidth).
pub fn grapheme_clusters(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut prev: Option<char> = None;
    let mut ri_run = 0usize;
    for (i, c) in s.char_indices() {
        if let Some(p) = prev {
            let join = c == '\u{200D}'
                || p == '\u{200D}'
                || is_extend(c)
                || hangul_joins(p, c)
                || (is_ri(p) && is_ri(c) && ri_run % 2 == 1);
            if !join {
                out.push(&s[start..i]);
                start = i;
            }
        }
        ri_run = if is_ri(c) { ri_run + 1 } else { 0 };
        prev = Some(c);
    }
    if prev.is_some() {
        out.push(&s[start..]);
    }
    out
}

// StringWidth per cluster: the first rune with a nonzero width decides (runewidth.go:177-190).
pub fn cluster_width_ea(cluster: &str, ea: bool) -> usize {
    cluster
        .chars()
        .map(|c| char_width_ea(c, ea))
        .find(|&w| w > 0)
        .unwrap_or(0)
}

pub fn cluster_width(cluster: &str) -> usize {
    cluster_width_ea(cluster, east_asian())
}

pub fn display_width_ea(s: &str, ea: bool) -> usize {
    grapheme_clusters(s)
        .iter()
        .map(|g| cluster_width_ea(g, ea))
        .sum()
}

// Display width of s in cells (go-runewidth StringWidth). Escapes are not counted.
pub fn display_width(s: &str) -> usize {
    display_width_ea(s, east_asian())
}

// Pieces of s: each CSI escape is one piece of width 0, plain text is split into clusters.
// The pieces cover s in order, so their byte lengths add up to s.len().
fn width_pieces(s: &str) -> Vec<(&str, usize)> {
    width_pieces_ea(s, east_asian())
}

fn width_pieces_ea(s: &str, ea: bool) -> Vec<(&str, usize)> {
    let mut out = Vec::new();
    let mut run = 0;
    let mut i = 0;
    while i < s.len() {
        match csi_len(s.as_bytes(), i) {
            Some(n) => {
                out.extend(
                    grapheme_clusters(&s[run..i])
                        .into_iter()
                        .map(|g| (g, cluster_width_ea(g, ea))),
                );
                out.push((&s[i..i + n], 0));
                i += n;
                run = i;
            }
            None => i += cur_char(s, i).len_utf8(),
        }
    }
    out.extend(
        grapheme_clusters(&s[run..])
            .into_iter()
            .map(|g| (g, cluster_width_ea(g, ea))),
    );
    out
}

// Ambiguous-width characters (·, →, …) in table layout: in a JetBrains terminal they count as 1 cell, since its run
// windows draw them 1 wide and counting 2 pushed the right border out of line. Elsewhere the locale decides, as before.
pub fn table_ea_for(jetbrains: bool, locale_ea: bool) -> bool {
    if jetbrains { false } else { locale_ea }
}

fn table_ea() -> bool {
    table_ea_for(crate::tui::is_jetbrains(), east_asian())
}

fn table_width(s: &str) -> usize {
    display_width_ea(&strip_sgr(s), table_ea())
}

// R13 display width in cells: CSI escapes are 0, the rest is the StringWidth of the plain text.
pub fn cell_width(s: &str) -> usize {
    display_width(&strip_sgr(s))
}

// R14 ansi.Truncate(s, w, "…") (tui.go:1429): unchanged when it fits, else cut to w-1 cells plus "…".
pub fn trunc_ellipsis(s: &str, w: usize) -> String {
    if cell_width(s) <= w {
        return s.to_string();
    }
    if w == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for (piece, pw) in width_pieces(s) {
        if pw > 0 && used + pw > w - 1 {
            break;
        }
        out.push_str(piece);
        used += pw;
    }
    out.push('…');
    out
}

// Folds one SGR escape into `state`, the SGR active at a point in the text. A reset (`\x1b[m`, `\x1b[0m`)
// clears it. Link marks are not screen styles, so they are left out.
fn sgr_push(state: &mut String, seq: &str) {
    if [MARK_URL_ON, MARK_PATH_ON, MARK_OFF].contains(&seq) || !seq.ends_with('m') {
        return;
    }
    let params = &seq[2..seq.len() - 1];
    let first = params.split(';').next().unwrap_or("");
    if first.is_empty() || first == "0" {
        state.clear();
        if let Some(rest) = params.strip_prefix(first).and_then(|r| r.strip_prefix(';')) {
            state.push_str(&format!("\x1b[{rest}m"));
        }
    } else {
        state.push_str(seq);
    }
}

// The SGR active at the end of `s`, to re-open a row that starts after `s` (a wrapped continuation row).
pub fn sgr_state(s: &str) -> String {
    let mut state = String::new();
    let mut i = 0;
    while i < s.len() {
        match csi_len(s.as_bytes(), i) {
            Some(n) => {
                sgr_push(&mut state, &s[i..i + n]);
                i += n;
            }
            None => i += cur_char(s, i).len_utf8(),
        }
    }
    state
}

// R12 hard wrap by cell width (input.go rows(): a row breaks before a char that would pass the width,
// unless the row is still empty). Newlines in `s` are kept. Width is at least 2 (input.go:150).
// A row that starts after a break (wrapped or a newline) re-opens the SGR style active there, so a colored
// span keeps its color on every row.
// Doubt: the Go output pane uses lipgloss word wrap; this is the input-box rule only.
pub fn wrap_cells(s: &str, width: usize) -> String {
    let w = width.max(2);
    let mut out = String::new();
    let mut sgr = String::new();
    for (li, line) in s.split('\n').enumerate() {
        if li > 0 {
            out.push('\n');
            out.push_str(&sgr);
        }
        let mut cur = 0;
        let mut row_empty = true;
        let mut i = 0;
        while i < line.len() {
            if let Some(n) = csi_len(line.as_bytes(), i) {
                sgr_push(&mut sgr, &line[i..i + n]);
                out.push_str(&line[i..i + n]);
                i += n;
                continue;
            }
            let c = cur_char(line, i);
            let cw = char_width(c);
            if cur + cw > w && !row_empty {
                out.push('\n');
                out.push_str(&sgr);
                cur = 0;
            }
            out.push(c);
            cur += cw;
            row_empty = false;
            i += c.len_utf8();
        }
    }
    out
}

// R03 mdBold (tui.go:316): paired **x** on one line becomes bold; unpaired markers and ``` fences stay.
pub fn md_bold(s: &str) -> String {
    let mut fence = false;
    let mut lines: Vec<String> = Vec::new();
    for ln in s.split('\n') {
        if ln.trim().starts_with("```") {
            fence = !fence;
            lines.push(ln.to_string());
            continue;
        }
        if fence || !ln.contains("**") {
            lines.push(ln.to_string());
            continue;
        }
        let mut out = String::new();
        let mut rest = ln;
        while let Some(a) = rest.find("**") {
            let after = &rest[a + 2..];
            let Some(b) = after.find("**") else {
                break;
            };
            if b == 0 {
                break;
            }
            out.push_str(&rest[..a]);
            out.push_str(BOLD_ON);
            out.push_str(&after[..b]);
            out.push_str(BOLD_OFF);
            rest = &after[b + 2..];
        }
        out.push_str(rest);
        lines.push(out);
    }
    lines.join("\n")
}

// Inline `code` spans on one line take CODE_ON (yellow). An unpaired backtick stays as it is.
pub fn md_code(s: &str) -> String {
    if !s.contains('`') {
        return s.to_string();
    }
    let mut out = String::new();
    let mut rest = s;
    while let Some(a) = rest.find('`') {
        let after = &rest[a + 1..];
        let Some(b) = after.find('`') else {
            break;
        };
        out.push_str(&rest[..a]);
        out.push('`');
        out.push_str(CODE_ON);
        out.push_str(&after[..b]);
        out.push_str(FG_OFF);
        out.push('`');
        rest = &after[b + 1..];
    }
    out.push_str(rest);
    out
}

// GFM table layout. `rows` are the candidate rows after their lead, each with a pipe and outside fences: the
// header, the delimiter row, then the body rows. Returns the table as lines of at most `width` cells (top border,
// header, header rule, body rows, bottom border), or None when the rows are not a table. Cells split on pipes
// outside backtick spans; `\|` is a literal pipe. Columns shrink to fit (widest first, to COL_MIN) and a cell that
// does not fit its column wraps onto more lines of its row.
const COL_MIN: usize = 6;

pub fn md_table(rows: &[&str], width: usize) -> Option<Vec<String>> {
    if rows.len() < 2 || width < 4 || !rows[0].contains('|') {
        return None;
    }
    let aligns = delimiter_aligns(rows[1])?;
    let n = aligns.len();
    let mut grid = vec![table_cells(rows[0])];
    if grid[0].len() != n {
        return None;
    }
    for r in &rows[2..] {
        let mut cells = table_cells(r);
        cells.resize(n, String::new());
        grid.push(cells);
    }
    let mut cols: Vec<usize> = (0..n)
        .map(|j| {
            grid.iter()
                .map(|r| table_width(&r[j]))
                .max()
                .unwrap_or(0)
                .max(1)
        })
        .collect();
    // Each column costs its text plus 3 cells (" " and " │"), and the row starts with one "│".
    let budget = width.saturating_sub(1 + 3 * n);
    // Pass 1 shrinks the widest columns down to COL_MIN; pass 2 goes below it only when the budget still needs it.
    for floor in [COL_MIN, 1] {
        while cols.iter().sum::<usize>() > budget {
            let Some(j) = (0..n).filter(|&j| cols[j] > floor).max_by_key(|&j| cols[j]) else {
                break;
            };
            cols[j] -= 1;
        }
    }
    // Even one cell per column does not fit: not a layout we can draw, so the caller shows the rows as text.
    if cols.iter().sum::<usize>() > budget {
        return None;
    }
    let wrapped: Vec<Vec<Vec<String>>> = grid
        .iter()
        .map(|cells| {
            cells
                .iter()
                .zip(&cols)
                .map(|(c, &w)| wrap_cell(c, w))
                .collect()
        })
        .collect();
    let mut out = Vec::with_capacity(grid.len() * 2 + 2);
    out.push(table_edge(&cols, '┌', '┬', '┐'));
    for (k, cells) in wrapped.iter().enumerate() {
        let height = cells.iter().map(Vec::len).max().unwrap_or(1);
        for r in 0..height {
            out.push(table_row(cells, r, &cols, &aligns));
        }
        if k == 0 {
            out.push(table_edge(&cols, '├', '┼', '┤'));
        }
    }
    out.push(table_edge(&cols, '└', '┴', '┘'));
    Some(out)
}

// True when bold is open at the end of `s`: a BOLD_ON after the last BOLD_OFF.
fn bold_open(s: &str) -> bool {
    match s.rfind(BOLD_ON) {
        Some(on) => s.rfind(BOLD_OFF).is_none_or(|off| off < on),
        None => false,
    }
}

// Word-wraps one cell into lines of at most `w` cells. Breaks fall after a space (the space is dropped) or before a
// wide (CJK) character; a narrow run with no break point is cut where it overflows. A bold run is closed at each
// line end and reopened on the next line. An empty cell is one empty line.
fn wrap_cell(cell: &str, w: usize) -> Vec<String> {
    let w = w.max(1);
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut lw = 0;
    // The last space in `line`: where the text before it ends, and where the text after it starts. Words are
    // broken only at spaces, so a Hangul word moves whole to the next line unless it is wider than the column.
    let mut brk: Option<(usize, usize)> = None;
    for (piece, pw) in width_pieces_ea(cell, table_ea()) {
        if pw == 0 {
            line.push_str(piece);
            continue;
        }
        let space = piece == " ";
        if lw + pw > w && lw > 0 {
            // A space overflowing ends its line here. Other pieces go back to the last space, or else cut here.
            let (end, start) = match brk {
                Some((end, start)) if end > 0 && !space => (end, start),
                _ => (line.len(), line.len()),
            };
            let carry = bold_open(&line[..end]);
            lines.push(close_bold(&line[..end]));
            let rest = &line[start..];
            line = format!("{}{rest}", if carry { BOLD_ON } else { "" });
            lw = table_width(&line);
            brk = None;
            if space {
                continue;
            }
        }
        if space {
            brk = Some((line.len(), line.len() + 1));
        }
        line.push_str(piece);
        lw += pw;
    }
    lines.push(close_bold(&line));
    lines
}

// `s` with an open bold run closed.
fn close_bold(s: &str) -> String {
    if bold_open(s) {
        format!("{s}{BOLD_OFF}")
    } else {
        s.to_string()
    }
}

#[derive(Clone, Copy)]
enum Align {
    Left,
    Center,
    Right,
}

// Cells of one table row. The outer pipes are optional; a pipe inside a backtick span does not split.
fn table_cells(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = match t.strip_suffix('|') {
        Some(s) if !s.ends_with('\\') => s,
        _ => t,
    };
    let mut cells = Vec::new();
    let mut cur = String::new();
    // Length of the open backtick run, 0 outside a code span.
    let mut ticks = 0;
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '`' => {
                let mut n = 1;
                while chars.peek() == Some(&'`') {
                    chars.next();
                    n += 1;
                }
                if ticks == 0 {
                    ticks = n;
                } else if ticks == n {
                    ticks = 0;
                }
                cur.extend(std::iter::repeat_n('`', n));
            }
            '\\' if chars.peek() == Some(&'|') => {
                chars.next();
                cur.push('|');
            }
            '|' if ticks == 0 => {
                cells.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

// The delimiter row (`---`, `:--`, `--:`, `:-:`): one alignment per cell, or None.
fn delimiter_aligns(line: &str) -> Option<Vec<Align>> {
    if !line.contains('|') {
        return None;
    }
    table_cells(line)
        .iter()
        .map(|c| {
            let body = c.trim_start_matches(':').trim_end_matches(':');
            if body.is_empty() || !body.chars().all(|ch| ch == '-') {
                return None;
            }
            Some(match (c.starts_with(':'), c.ends_with(':')) {
                (true, true) => Align::Center,
                (false, true) => Align::Right,
                _ => Align::Left,
            })
        })
        .collect()
}

// Line `r` of a row: each cell's r-th wrapped line, or blank past its last line.
fn table_row(cells: &[Vec<String>], r: usize, cols: &[usize], aligns: &[Align]) -> String {
    let mut out = format!("{TABLE_ON}│{FG_OFF}");
    for (j, lines) in cells.iter().enumerate() {
        // wrap_cell already fits each line in its column, so the text is never cut here.
        let text = lines.get(r).map_or("", String::as_str);
        let pad = cols[j].saturating_sub(table_width(text));
        let (l, r) = match aligns[j] {
            Align::Right => (pad, 0),
            Align::Center => (pad / 2, pad - pad / 2),
            Align::Left => (0, pad),
        };
        out.push_str(&format!(
            " {}{text}{} {TABLE_ON}│{FG_OFF}",
            " ".repeat(l),
            " ".repeat(r)
        ));
    }
    out
}

// A horizontal border across the columns: the top ("┌┬┐"), the header rule ("├┼┤") or the bottom ("└┴┘").
fn table_edge(cols: &[usize], left: char, mid: char, right: char) -> String {
    let segs: Vec<String> = cols.iter().map(|c| "─".repeat(c + 2)).collect();
    format!(
        "{TABLE_ON}{left}{}{right}{FG_OFF}",
        segs.join(&mid.to_string())
    )
}

// Shared with the GUI: the tool summary and the cut helper live in core ui_state.
pub use chaude_core::ui_state::{tool_summary, trunc_chars};

// R07 permission note (tui.go:499).
pub fn perm_note(tool: &str, arg: &str) -> String {
    format!("Allow {tool}({arg})?  [y] yes  [n] no")
}

// R16 commas (repl.go:122) for an integer.
pub fn commas(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

// R15 barWidth (usagebar.go:35): display width of a rendered bar.
#[allow(dead_code)] // unwired: usage bar width (usagebar.go barWidth) not drawn on this path
pub fn bar_width(pct: f64) -> usize {
    cell_width(&render_bar(pct))
}

// ---- Links (links.go) ----

// One link in visible text: byte range [start, end) and whether it is a URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkSpan {
    pub start: usize,
    pub end: usize,
    pub url: bool,
}

fn run_while(b: &[u8], mut j: usize, ok: impl Fn(u8) -> bool) -> usize {
    while j < b.len() && ok(b[j]) {
        j += 1;
    }
    j
}

// [\w.\-+@~%]
fn is_tok(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-' | b'+' | b'@' | b'~' | b'%')
}

// [^\s<>"'\x60\x{80}-\x{10FFFF}]
fn is_url_ch(c: u8) -> bool {
    c < 0x80
        && !matches!(
            c,
            b' ' | b'\t' | b'\n' | b'\x0c' | b'\r' | b'<' | b'>' | b'"' | b'\'' | b'`'
        )
}

// [^\s<>"'|?*\x60\x{80}-\x{10FFFF}]
fn is_win_ch(c: u8) -> bool {
    is_url_ch(c) && !matches!(c, b'|' | b'?' | b'*')
}

fn digits_end(b: &[u8], j: usize) -> usize {
    run_while(b, j, |c| c.is_ascii_digit())
}

// (?::\d+(?::\d+)?)? at j; returns j when absent.
fn line_suffix(b: &[u8], j: usize) -> usize {
    if b.get(j) != Some(&b':') || !b.get(j + 1).is_some_and(u8::is_ascii_digit) {
        return j;
    }
    let k = digits_end(b, j + 1);
    if b.get(k) == Some(&b':') && b.get(k + 1).is_some_and(u8::is_ascii_digit) {
        digits_end(b, k + 1)
    } else {
        k
    }
}

// (?::\d+(?::\d+)?|#L\d+(?:C\d+)?)? at j; returns j when absent.
fn rel_suffix(b: &[u8], j: usize) -> usize {
    let k = line_suffix(b, j);
    if k > j
        || b.get(j) != Some(&b'#')
        || b.get(j + 1) != Some(&b'L')
        || !b.get(j + 2).is_some_and(u8::is_ascii_digit)
    {
        return k;
    }
    let k = digits_end(b, j + 2);
    if b.get(k) == Some(&b'C') && b.get(k + 1).is_some_and(u8::is_ascii_digit) {
        digits_end(b, k + 1)
    } else {
        k
    }
}

// (?:/[\w.\-+@~%]+)* from j; returns the end of the last complete segment.
fn segments(b: &[u8], mut j: usize) -> usize {
    while b.get(j) == Some(&b'/') && b.get(j + 1).copied().is_some_and(is_tok) {
        j = run_while(b, j + 1, is_tok);
    }
    j
}

// https?://[^\s<>"'\x60\x{80}-\x{10FFFF}]+
fn url_end(b: &[u8], i: usize) -> Option<usize> {
    let pre = if b[i..].starts_with(b"https://") {
        8
    } else if b[i..].starts_with(b"http://") {
        7
    } else {
        return None;
    };
    let j = run_while(b, i + pre, is_url_ch);
    (j > i + pre).then_some(j)
}

// [A-Za-z]:[\\/][^\s<>"'|?*\x60\x{80}-\x{10FFFF}]+
fn win_end(b: &[u8], i: usize) -> Option<usize> {
    let drive = b.get(i).is_some_and(u8::is_ascii_alphabetic);
    let sep = matches!(b.get(i + 2).copied(), Some(b'\\' | b'/'));
    if !drive || b.get(i + 1) != Some(&b':') || !sep {
        return None;
    }
    let j = run_while(b, i + 3, is_win_ch);
    (j > i + 3).then_some(j)
}

// (?:\.{1,2}|~)/[\w.\-+@~%]+(?:/[\w.\-+@~%]+)*(?::\d+(?::\d+)?)?
fn dot_end(b: &[u8], i: usize) -> Option<usize> {
    let slash = if b[i..].starts_with(b"../") {
        i + 2
    } else if b[i..].starts_with(b"./") || b[i..].starts_with(b"~/") {
        i + 1
    } else {
        return None;
    };
    let seg = run_while(b, slash + 1, is_tok);
    if seg == slash + 1 {
        return None;
    }
    Some(line_suffix(b, segments(b, seg)))
}

// /[\w.\-+@~%]+(?:/[\w.\-+@~%]+)+(?::\d+(?::\d+)?)?
fn abs_end(b: &[u8], i: usize) -> Option<usize> {
    if b[i] != b'/' {
        return None;
    }
    let p1 = run_while(b, i + 1, is_tok);
    if p1 == i + 1 || b.get(p1) != Some(&b'/') {
        return None;
    }
    let end = segments(b, p1);
    if end == p1 {
        return None;
    }
    Some(line_suffix(b, end))
}

// [\w.\-+@~%]+(?:/[\w.\-+@~%]+)+\.[A-Za-z0-9]+(?::\d+(?::\d+)?|#L\d+(?:C\d+)?)?
// Backtracking is done by hand: the dot that ends the path is the last valid one (greedy preference).
fn rel_end(b: &[u8], i: usize) -> Option<usize> {
    let p1 = run_while(b, i, is_tok);
    if p1 == i || b.get(p1) != Some(&b'/') {
        return None;
    }
    let region = run_while(b, p1, |c| is_tok(c) || c == b'/');
    // A '/' not followed by a token char would make a segment empty, so no dot may come after it.
    let bad = (p1..region)
        .find(|&k| b[k] == b'/' && !b.get(k + 1).copied().is_some_and(is_tok))
        .unwrap_or(region);
    let mut d = bad.min(region);
    while d > p1 + 2 {
        d -= 1;
        if b[d] == b'.' && is_tok(b[d - 1]) && b.get(d + 1).is_some_and(u8::is_ascii_alphanumeric) {
            let end = run_while(b, d + 1, |c| c.is_ascii_alphanumeric());
            return Some(rel_suffix(b, end));
        }
    }
    None
}

// Leftmost non-overlapping matches of one pattern, scanning like Go FindAllStringIndex.
fn find_all(b: &[u8], f: LinkFn) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match f(b, i) {
            Some(e) if e > i => {
                out.push((i, e));
                i = e;
            }
            _ => i += 1,
        }
    }
    out
}

// linkTrimTail (links.go:34): drop sentence punctuation that closed over a link.
fn trim_tail(s: &[u8]) -> &[u8] {
    let mut n = s.len();
    while n > 0 && b".,;:!?)]}'\"".contains(&s[n - 1]) {
        n -= 1;
    }
    &s[..n]
}

// linkBoundary (links.go:43): the match starts a token, not the middle of a word or path.
fn boundary(b: &[u8], start: usize) -> bool {
    start == 0 || !(b[start - 1].is_ascii_alphanumeric() || b"_./\\-~%+@".contains(&b[start - 1]))
}

// linkSpans (links.go:59). Earlier patterns win overlaps; output is sorted by start.
fn link_spans_bytes(b: &[u8]) -> Vec<LinkSpan> {
    let pats: [(LinkFn, bool); 5] = [
        (url_end, true),
        (win_end, false),
        (dot_end, false),
        (rel_end, false),
        (abs_end, false),
    ];
    let mut out: Vec<LinkSpan> = Vec::new();
    for (f, url) in pats {
        for (m0, m1) in find_all(b, f) {
            let a = m0;
            let e = m0 + trim_tail(&b[m0..m1]).len();
            if e <= a || !boundary(b, a) || out.iter().any(|sp| a < sp.end && sp.start < e) {
                continue;
            }
            out.push(LinkSpan {
                start: a,
                end: e,
                url,
            });
        }
    }
    out.sort_by_key(|sp| sp.start);
    out
}

// linkSpans (links.go:59) on plain text.
#[allow(dead_code)] // blocked: assistant text is linkified before wrapping; raw text not kept
pub fn link_spans(s: &str) -> Vec<LinkSpan> {
    link_spans_bytes(s.as_bytes())
}

// markLinks (links.go:84): wrap each link of `text` (SGR escapes allowed) in private marks.
pub fn mark_links(text: &str) -> String {
    if !text.contains(['/', '\\']) {
        return text.to_string();
    }
    let b = text.as_bytes();
    let mut vis: Vec<u8> = Vec::new();
    let mut raw: Vec<usize> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if let Some(n) = csi_len(b, i) {
            i += n;
            continue;
        }
        vis.push(b[i]);
        raw.push(i);
        i += 1;
    }
    let spans = link_spans_bytes(&vis);
    if spans.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 16 * spans.len());
    let mut last = 0;
    for sp in spans {
        let s = raw[sp.start];
        let e = raw[sp.end - 1] + 1;
        out.push_str(&text[last..s]);
        out.push_str(if sp.url { MARK_URL_ON } else { MARK_PATH_ON });
        out.push_str(&text[s..e]);
        out.push_str(MARK_OFF);
        last = e;
    }
    out.push_str(&text[last..]);
    out
}

// restyle (links.go:128): turns marks into link styling, one line at a time. A link that continues onto the
// next line is closed at the end of the line and reopened at its start. Other SGR escapes inside a link are
// followed by the link style again.
pub fn restyle(text: &str) -> String {
    let open = |k: u8| if k == 2 { LINK_URL_ON } else { LINK_COLOR_ON };
    let close = |k: u8| if k == 2 { LINK_URL_OFF } else { FG_OFF };
    let mut kind = 0u8; // 0 none, 1 path, 2 URL
    let mut lines: Vec<String> = Vec::new();
    for ln in text.split('\n') {
        let b = ln.as_bytes();
        let mut out = String::new();
        if kind != 0 {
            out.push_str(open(kind));
        }
        let mut p = 0;
        while p < b.len() {
            let rest = &ln[p..];
            if rest.starts_with(MARK_URL_ON) {
                kind = 2;
                out.push_str(LINK_URL_ON);
                p += MARK_URL_ON.len();
            } else if rest.starts_with(MARK_PATH_ON) {
                kind = 1;
                out.push_str(LINK_COLOR_ON);
                p += MARK_PATH_ON.len();
            } else if rest.starts_with(MARK_OFF) {
                if kind != 0 {
                    out.push_str(close(kind));
                    kind = 0;
                }
                p += MARK_OFF.len();
            } else if let Some(n) = csi_len(b, p) {
                out.push_str(&ln[p..p + n]);
                if kind != 0 {
                    out.push_str(open(kind));
                }
                p += n;
            } else {
                let c = cur_char(ln, p);
                out.push(c);
                p += c.len_utf8();
            }
        }
        if kind != 0 {
            out.push_str(close(kind));
        }
        lines.push(out);
    }
    lines.join("\n")
}

// wrapLinked (links.go:197): wraps with `wrap`, then styles links on each wrapped run outside ``` fences.
// Fenced code is wrapped but left unstyled.
pub fn wrap_linked(text: &str, wrap: impl Fn(&str) -> String) -> String {
    let mut fence = false;
    let mut runs: Vec<(String, bool)> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    let mut cur_code = false;
    for ln in text.split('\n') {
        let marker = ln.trim().starts_with("```");
        let code = fence || marker;
        if marker {
            fence = !fence;
        }
        if !cur.is_empty() && cur_code != code {
            runs.push((cur.join("\n"), cur_code));
            cur.clear();
        }
        cur.push(ln);
        cur_code = code;
    }
    runs.push((cur.join("\n"), cur_code));
    runs.iter()
        .map(|(r, code)| {
            if *code {
                wrap(r)
            } else {
                restyle(&wrap(&mark_links(r)))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---- Selection (selection.go) ----

// Splits s at cell column `at`. The first part holds escapes and cells before `at`; the second holds the rest.
fn split_cells(s: &str, at: usize) -> (String, String) {
    let mut col = 0;
    let mut i = 0;
    for (piece, pw) in width_pieces(s) {
        if col >= at {
            break;
        }
        col += pw;
        i += piece.len();
    }
    (s[..i].to_string(), s[i..].to_string())
}

// Visible text of cells [from, to) of s, without escapes (selection.go Cut + Strip).
fn cell_slice(s: &str, from: usize, to: usize) -> String {
    let (_, rest) = split_cells(s, from);
    let (mid, _) = split_cells(&rest, to - from);
    strip_sgr(&mid)
}

// R20 textPos/textSel (selection.go:18-25): content coordinates, so a selection stays on its text while
// output streams in and the view scrolls. `col` is a cell column.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextPos {
    pub line: usize,
    pub col: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextSel {
    pub set: bool,
    pub anchor: TextPos,
    pub head: TextPos,
}

impl TextSel {
    // ordered (selection.go:28): start and end, in either drag direction.
    fn ordered(&self) -> (TextPos, TextPos) {
        let (a, b) = (self.anchor, self.head);
        if b.line < a.line || (b.line == a.line && b.col < a.col) {
            (b, a)
        } else {
            (a, b)
        }
    }

    // empty (selection.go:37): no selection, or press and release on the same cell.
    pub fn empty(&self) -> bool {
        let (a, b) = self.ordered();
        !self.set || a == b
    }

    // span (selection.go:44): selected cell range [from, to) on content line i of cell width w.
    pub fn span(&self, i: usize, w: usize) -> Option<(usize, usize)> {
        if self.empty() {
            return None;
        }
        let (a, b) = self.ordered();
        if i < a.line || i > b.line {
            return None;
        }
        let from = if i == a.line { a.col.min(w) } else { 0 };
        let to = if i == b.line { b.col.min(w) } else { w };
        (from < to).then_some((from, to))
    }

    // text (selection.go:63): plain text under the selection, one line per content line.
    pub fn text(&self, lines: &[String]) -> String {
        if self.empty() {
            return String::new();
        }
        let (a, b) = self.ordered();
        let mut out = Vec::new();
        for i in a.line..=b.line {
            let Some(line) = lines.get(i) else {
                break;
            };
            out.push(match self.span(i, cell_width(line)) {
                Some((from, to)) => cell_slice(line, from, to),
                None => String::new(),
            });
        }
        out.join("\n")
    }
}

// highlightLine (selection.go:81): cells [from, to) in reverse video; styling outside the range is kept.
pub fn highlight_line(line: &str, from: usize, to: usize) -> String {
    highlight_line_as(line, from, to, false)
}

// Same as highlight_line. In a JetBrains terminal the selection gets an explicit background instead of reverse
// video: JediTerm's own selection and reverse colors clash with the theme, so the cells stay readable only with
// fixed colors.
pub fn highlight_line_as(line: &str, from: usize, to: usize, jetbrains: bool) -> String {
    let w = cell_width(line);
    if from >= to || from >= w {
        return line.to_string();
    }
    let to = to.min(w);
    let (pre, rest) = split_cells(line, from);
    let (mid, post) = split_cells(&rest, to - from);
    // The selected cells are drawn plain: a link color open before the selection is turned off for them, and
    // the SGR inside them is replayed after the reverse ends, so a link that starts or ends inside the
    // selection keeps its state for the cells after it. Other colors stay as they were.
    // The JetBrains foreground is set explicitly below, so the FG_OFF reset is only needed for reverse video.
    let plain_fg = if !jetbrains && link_fg_open(&pre) {
        FG_OFF
    } else {
        ""
    };
    let (on, off) = if jetbrains {
        (SELECT_ON_JETBRAINS, SELECT_OFF_JETBRAINS)
    } else {
        ("\x1b[7m", "\x1b[27m")
    };
    format!(
        "{pre}{on}{plain_fg}{}{off}{}{post}",
        strip_sgr(&mid),
        csi_escapes(&mid).concat()
    )
}

// Selection colors for JetBrains: dark text on a light gray background, the same in light and dark themes.
const SELECT_ON_JETBRAINS: &str = "\x1b[30m\x1b[47m";
const SELECT_OFF_JETBRAINS: &str = "\x1b[39m\x1b[49m";

// The CSI escapes of s in order, as slices of s.
fn csi_escapes(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        match csi_len(s.as_bytes(), i) {
            Some(n) => {
                out.push(&s[i..i + n]);
                i += n;
            }
            None => i += cur_char(s, i).len_utf8(),
        }
    }
    out
}

// Whether the foreground at the end of s is the link color (LINK_COLOR_ON not yet closed by FG_OFF or RESET).
fn link_fg_open(s: &str) -> bool {
    let mut open = false;
    for esc in csi_escapes(s) {
        if esc == LINK_COLOR_ON {
            open = true;
        } else if esc.starts_with("\x1b[38;") || esc == FG_OFF || esc == RESET {
            open = false;
        }
    }
    open
}

// highlightView (selection.go:92): screen row r shows content line y_offset + r, so the highlight is
// recomputed from content coordinates on every frame.
#[allow(dead_code)] // unwired: mod.rs highlights rows itself; this view-level helper is not called
pub fn highlight_view(frame: &str, lines: &[String], y_offset: usize, s: &TextSel) -> String {
    if s.empty() {
        return frame.to_string();
    }
    frame
        .split('\n')
        .enumerate()
        .map(|(r, row)| {
            let i = y_offset + r;
            match lines.get(i).and_then(|l| s.span(i, cell_width(l))) {
                Some((from, to)) => highlight_line(row, from, to),
                None => row.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---- Input box (input.go, tui.go) ----

// I32 placeholder (tui.go:879): idle hint shown in the empty input box.
pub fn input_placeholder(busy: bool) -> &'static str {
    if busy {
        chaude_core::i18n::t(chaude_core::i18n::Msg::InputBusy)
    } else {
        chaude_core::i18n::t(chaude_core::i18n::Msg::InputIdle)
    }
}

// I30 cells (input.go:24): cell column of byte index `pos` within one visual row.
// Only tests call it: no terminal cursor placement uses the cell column yet.
#[allow(dead_code)]
pub fn input_cursor_cells(row: &str, pos: usize) -> usize {
    cell_width(&row[..pos])
}

// I33 View (input.go:211-248): the row with a reverse-video cell at the cursor. A cursor past the end
// draws a reverse space after the text. `None` means the cursor is on another row.
pub fn input_view_row(row: &str, cursor: Option<usize>) -> String {
    let Some(pos) = cursor else {
        return row.to_string();
    };
    if pos >= row.len() {
        return format!("{row}\x1b[7m \x1b[27m");
    }
    let c = cur_char(row, pos);
    let next = pos + c.len_utf8();
    format!("{}\x1b[7m{c}\x1b[27m{}", &row[..pos], &row[next..])
}

#[cfg(test)]
mod tests {
    use super::super::palette::MUTED_ON;
    use super::*;

    fn texts(s: &str) -> Vec<&str> {
        link_spans(s)
            .iter()
            .map(|sp| &s[sp.start..sp.end])
            .collect()
    }

    // Port of links_wrap_test.go applyColorSGR.
    fn apply_color_sgr(colored: bool, esc: &str) -> bool {
        let Some(params) = esc.strip_prefix("\x1b[").and_then(|p| p.strip_suffix('m')) else {
            return colored;
        };
        if params.is_empty() {
            return false;
        }
        let ps: Vec<&str> = params.split(';').collect();
        let mut colored = colored;
        let mut i = 0;
        while i < ps.len() {
            match ps[i] {
                "0" | "" | "39" => colored = false,
                "34" => colored = true,
                "38" if i + 4 < ps.len() && ps[i + 1] == "2" => {
                    colored = ps[i + 2] == "95" && ps[i + 3] == "175" && ps[i + 4] == "255";
                    i += 4;
                }
                _ => {}
            }
            i += 1;
        }
        colored
    }

    // Port of links_wrap_test.go linkColoredRuns: visible text of each colored link, joined across wraps.
    fn linked_colored_runs(out: &str) -> Vec<String> {
        let mut pieces: Vec<String> = Vec::new();
        let mut carry = false;
        for ln in out.split('\n') {
            let b = ln.as_bytes();
            let mut vis = String::new();
            let mut on: Vec<bool> = Vec::new();
            let mut colored = false;
            let mut i = 0;
            while i < b.len() {
                if let Some(n) = csi_len(b, i) {
                    colored = apply_color_sgr(colored, &ln[i..i + n]);
                    i += n;
                    continue;
                }
                let c = cur_char(ln, i);
                for _ in 0..c.len_utf8() {
                    on.push(colored);
                }
                vis.push(c);
                i += c.len_utf8();
            }
            let content = vis.trim_end_matches(' ');
            let clen = content.len();
            let mut runs: Vec<String> = Vec::new();
            let mut i = 0;
            while i < clen {
                if !on[i] {
                    i += 1;
                    continue;
                }
                let mut j = i;
                while j < clen && on[j] {
                    j += 1;
                }
                runs.push(vis[i..j].to_string());
                i = j;
            }
            if carry && !runs.is_empty() && on.first() == Some(&true) {
                if let Some(last) = pieces.last_mut() {
                    last.push_str(&runs[0]);
                }
                runs.remove(0);
            }
            pieces.extend(runs);
            carry = clen > 0 && on.len() >= clen && on[clen - 1];
        }
        pieces
            .into_iter()
            .map(|p| p.trim_matches(' ').to_string())
            .filter(|p| !p.is_empty())
            .collect()
    }

    #[test]
    fn link_spans_detects_urls_paths_and_trims_tail() {
        let cases: [(&str, Vec<&str>); 8] = [
            (
                "see https://example.com/a?b=1 now",
                vec!["https://example.com/a?b=1"],
            ),
            ("(https://x.io/a).", vec!["https://x.io/a"]),
            (
                r"C:\Users\me\proj\main.go",
                vec![r"C:\Users\me\proj\main.go"],
            ),
            ("edit C:/src/app.go:42:7 today", vec!["C:/src/app.go:42:7"]),
            (
                "open ./internal/harness/tui.go:120",
                vec!["./internal/harness/tui.go:120"],
            ),
            ("see ../README.md", vec!["../README.md"]),
            (
                "file internal/harness/links.go:9 changed",
                vec!["internal/harness/links.go:9"],
            ),
            (
                "abs /usr/local/bin/chaude ok",
                vec!["/usr/local/bin/chaude"],
            ),
        ];
        for (input, want) in cases {
            assert_eq!(texts(input), want, "input {input:?}");
        }
    }

    #[test]
    fn link_spans_prose_negatives() {
        for input in [
            "and/or the 1/2 ratio",
            "ratio 3/4 and 10/20",
            "plain words only",
            "v1.2/beta mention",
            "x:12 and 1:30",
        ] {
            assert!(texts(input).is_empty(), "input {input:?}");
        }
    }

    #[test]
    fn link_spans_overlap_and_boundary() {
        assert_eq!(texts("https://h.io/a/b/c.go").len(), 1);
        assert_eq!(texts("foo.bar/baz/qux.go"), vec!["foo.bar/baz/qux.go"]);
    }

    #[test]
    fn linkify_keeps_visible_text_and_width() {
        let input = "\x1b[1mbold\x1b[0m open https://e.com/x and C:\\a\\b.txt:3 end";
        let out = restyle(&mark_links(input));
        assert_ne!(out, input);
        assert_eq!(strip_sgr(&out), strip_sgr(input));
        assert_eq!(cell_width(&out), cell_width(input));
        assert!(out.contains(LINK_URL_ON));
        assert!(out.contains(LINK_COLOR_ON));
    }

    #[test]
    fn wrap_linked_skips_fenced_code() {
        let text = "see ./a/b.go\n```\n./code/c.go\n```\nafter ./d/e.go";
        let out = wrap_linked(text, |s| s.to_string());
        let lines: Vec<&str> = out.split('\n').collect();
        assert_eq!(lines.len(), 5, "{out:?}");
        assert!(lines[0].contains(LINK_COLOR_ON));
        assert!(lines[4].contains(LINK_COLOR_ON));
        assert!(!lines[2].contains('\x1b'), "{:?}", lines[2]);
        assert_eq!(strip_sgr(&out), text);
    }

    #[test]
    fn wrap_linked_colors_whole_tokens() {
        let _lang = crate::test_support::pin_lang(chaude_core::i18n::Lang::Ko);
        let cases: [(&str, usize, Vec<&str>); 14] = [
            (
                "see https://example.com/aaaaaaaaaaaaaaaaaaaa/bbbbbbbbbbbbbbbbbbbbbbbbbbbb?q=1&r=%20#frag end",
                16,
                vec![
                    "https://example.com/aaaaaaaaaaaaaaaaaaaa/bbbbbbbbbbbbbbbbbbbbbbbbbbbb?q=1&r=%20#frag",
                ],
            ),
            (
                "open https://x.io/p?a=1&b=(2)~#top, ok",
                80,
                vec!["https://x.io/p?a=1&b=(2)~#top"],
            ),
            ("https://x.com/a에서 열기", 80, vec!["https://x.com/a"]),
            ("링크는 https://x.com/a。 끝", 80, vec!["https://x.com/a"]),
            (
                "https://example.com/aaaaaaaaaaaaaaaaaaaa/bbbbbbbbbbbbbbbb에서",
                16,
                vec!["https://example.com/aaaaaaaaaaaaaaaaaaaa/bbbbbbbbbbbbbbbb"],
            ),
            ("cd ~/dir/sub now", 80, vec!["~/dir/sub"]),
            (
                "run /usr/local/bin/chaude now",
                80,
                vec!["/usr/local/bin/chaude"],
            ),
            (
                "see src/main/intt/x.go:12 now",
                80,
                vec!["src/main/intt/x.go:12"],
            ),
            (
                "see src/main/intt/harness/links.go:12 ok",
                20,
                vec!["src/main/intt/harness/links.go:12"],
            ),
            (
                "use `src/main/intt/x.go:12` now",
                80,
                vec!["src/main/intt/x.go:12"],
            ),
            ("**src/main/intt/x.go** now", 80, vec!["src/main/intt/x.go"]),
            (
                "[docs](https://x.com/a/b.html) done",
                80,
                vec!["https://x.com/a/b.html"],
            ),
            (
                "see (https://x.com/a). and ./a/b.go.",
                80,
                vec!["https://x.com/a", "./a/b.go"],
            ),
            (
                "https://x.com/a\x1b[0mb/c end",
                80,
                vec!["https://x.com/ab/c"],
            ),
        ];
        for (input, width, want) in cases {
            let wrap = |s: &str| wrap_cells(s, width);
            let out = wrap_linked(&md_bold(input), wrap);
            assert!(!out.contains("\x1b[900"), "marker leaked: {out:?}");
            assert_eq!(
                linked_colored_runs(&out),
                want,
                "input {input:?}\n{}",
                strip_sgr(&out)
            );
            let squash = |s: &str| s.split_whitespace().collect::<String>();
            assert_eq!(
                squash(&strip_sgr(&out)),
                squash(&strip_sgr(&md_bold(input)))
            );
        }
    }

    #[test]
    fn md_bold_pairs_and_skips_fences() {
        let _lang = crate::test_support::pin_lang(chaude_core::i18n::Lang::Ko);
        let cases = [
            ("**가**나", format!("{BOLD_ON}가{BOLD_OFF}나")),
            ("**가", "**가".to_string()),
            ("```\n**가**\n```", "```\n**가**\n```".to_string()),
            ("**a** x **b", format!("{BOLD_ON}a{BOLD_OFF} x **b")),
        ];
        for (input, want) in cases {
            assert_eq!(md_bold(input), want, "input {input:?}");
        }
    }

    #[test]
    fn tool_summary_uses_priority_keys() {
        use serde_json::json;
        assert_eq!(
            tool_summary(&json!({"file_path": "a.rs", "command": "ls -la\nx"})),
            "ls -la x"
        );
        assert_eq!(tool_summary(&json!({})), "");
        // No priority key: Go falls back to the compact JSON of the input (sorted keys, no HTML escaping).
        assert_eq!(
            tool_summary(&json!({"other": "x<a>", "n": 1})),
            r#"{"n":1,"other":"x<a>"}"#
        );
        // A non-string priority key does not count as a match.
        assert_eq!(tool_summary(&json!({"command": 5})), r#"{"command":5}"#);
        let long = "y".repeat(150);
        assert_eq!(tool_summary(&json!({"query": long})).chars().count(), 100);
    }

    #[test]
    fn permission_note_text() {
        assert_eq!(perm_note("Bash", "ls"), "Allow Bash(ls)?  [y] yes  [n] no");
    }

    #[test]
    fn ellipsis_truncation_counts_cells() {
        let _lang = crate::test_support::pin_lang(chaude_core::i18n::Lang::Ko);
        assert_eq!(trunc_ellipsis("abcdef", 4), "abc…");
        assert_eq!(trunc_ellipsis("abc", 4), "abc");
        assert_eq!(trunc_ellipsis("가나다", 3), "가…");
        assert_eq!(trunc_ellipsis("abc", 0), "");
    }

    #[test]
    fn wrap_cells_breaks_by_cell_width() {
        let _lang = crate::test_support::pin_lang(chaude_core::i18n::Lang::Ko);
        // input.go TestInputWrapWide: 3 Hangul per 6-cell row.
        assert_eq!(wrap_cells("가나다라마", 6), "가나다\n라마");
        assert_eq!(wrap_cells("ab\ncd", 10), "ab\ncd");
    }

    #[test]
    fn wrap_cells_keeps_color_on_every_wrapped_row() {
        // A colored span longer than the width: each wrapped row re-opens the span's color, and only the source's own reset ends it.
        let s = format!("{MUTED_ON}abcdefgh{FG_OFF}");
        let out = wrap_cells(&s, 3);
        let rows: Vec<&str> = out.split('\n').collect();
        assert_eq!(rows.len(), 3, "{out:?}");
        for r in &rows {
            assert!(r.starts_with(MUTED_ON), "{r:?}");
        }
        assert_eq!(strip_sgr(&out), "abc\ndef\ngh");
        // A bold span across a hard newline keeps bold on the next source line too.
        let bold = format!("{BOLD_ON}ab\ncd{BOLD_OFF}");
        assert_eq!(
            wrap_cells(&bold, 10),
            format!("{BOLD_ON}ab\n{BOLD_ON}cd{BOLD_OFF}")
        );
        // A reset clears the carried state, so a row after it starts plain.
        let reset = format!("{MUTED_ON}ab\x1b[0mcd");
        assert_eq!(wrap_cells(&reset, 2), format!("{MUTED_ON}ab\x1b[0m\ncd"));
        assert_eq!(
            sgr_state(&format!("{MUTED_ON}x{FG_OFF}")),
            format!("{MUTED_ON}{FG_OFF}")
        );
    }

    fn table_lines(rows: &[&str], width: usize) -> Vec<String> {
        md_table(rows, width).expect("a table")
    }

    #[test]
    fn md_table_header_rule_and_rows_align() {
        let _lang = crate::test_support::pin_lang(chaude_core::i18n::Lang::Ko);
        let out = table_lines(
            &[
                "| 검사 | 결과 |",
                "|---|---|",
                "| 형식 검사 | 통과 |",
                "| core | 290 |",
            ],
            80,
        );
        assert_eq!(out.len(), 6, "{out:?}");
        assert_eq!(strip_sgr(&out[0]), "┌───────────┬──────┐");
        assert_eq!(strip_sgr(&out[1]), "│ 검사      │ 결과 │");
        assert_eq!(strip_sgr(&out[2]), "├───────────┼──────┤");
        assert_eq!(strip_sgr(&out[3]), "│ 형식 검사 │ 통과 │");
        assert_eq!(strip_sgr(&out[5]), "└───────────┴──────┘");
        let widths: Vec<usize> = out.iter().map(|l| cell_width(l)).collect();
        assert!(widths.iter().all(|&w| w == widths[0]), "{widths:?}");
    }

    #[test]
    fn md_table_leading_indent_is_ignored() {
        let plain = table_lines(&["| a | b |", "|---|---|", "| 1 | 2 |"], 40);
        let indented = table_lines(&["  | a | b |", "    |---|---|", "  | 1 | 2 |"], 40);
        assert_eq!(plain, indented);
    }

    #[test]
    fn md_table_code_span_pipe_does_not_split() {
        let out = table_lines(
            &[
                "| cmd | note |",
                "|---|---|",
                "| `a|b` | ok |",
                "| x \\| y | ok |",
            ],
            80,
        );
        assert_eq!(out.len(), 6, "{out:?}");
        assert!(out[3].contains("`a|b`"), "{out:?}");
        assert!(out[4].contains("x | y"), "{out:?}");
        assert!(
            out.iter()
                .filter(|l| l.starts_with('│'))
                .all(|l| l.matches('│').count() == 3),
            "{out:?}"
        );
    }

    #[test]
    fn md_table_cjk_cells_use_display_width() {
        let _lang = crate::test_support::pin_lang(chaude_core::i18n::Lang::Ko);
        let out = table_lines(&["| 한글 | x |", "|---|---|", "| ab | 가나 |"], 80);
        let widths: Vec<usize> = out.iter().map(|l| cell_width(l)).collect();
        assert!(widths.iter().all(|&w| w == widths[0]), "{widths:?}");
        assert_eq!(strip_sgr(&out[1]), "│ 한글 │ x    │");
        assert_eq!(strip_sgr(&out[3]), "│ ab   │ 가나 │");
    }

    #[test]
    fn md_table_wide_cell_wraps_inside_width() {
        let _lang = crate::test_support::pin_lang(chaude_core::i18n::Lang::Ko);
        let long = "가나다라마바사 English words wrap inside the cell 아자차카타파하 and a verylongunbrokenidentifierthatneedshardbreaking";
        let cells = ["name", "text", "note", "alpha", long, "ok"];
        let out = table_lines(
            &[
                "| name | text | note |",
                "|---|---|---|",
                &format!("| alpha | {long} | ok |"),
            ],
            60,
        );
        let total = cell_width(&out[0]);
        assert!(out.len() > 5, "{out:?}");
        assert!(
            out.iter().all(|l| cell_width(l) == total && total <= 60),
            "{out:?}"
        );
        assert!(!out.iter().any(|l| l.contains('…')), "{out:?}");
        // Wrapping only moves characters: the non-space text of every cell comes back in full.
        let box_chars = "│─┌┐└┘├┤┬┴┼";
        let mut got: Vec<char> = out
            .iter()
            .flat_map(|l| strip_sgr(l).chars().collect::<Vec<char>>())
            .filter(|c| !c.is_whitespace() && !box_chars.contains(*c))
            .collect();
        let mut want: Vec<char> = cells
            .concat()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        got.sort_unstable();
        want.sort_unstable();
        assert_eq!(got, want, "{out:?}");
    }

    #[test]
    fn md_table_wide_cell_wraps_at_narrow_width() {
        let _lang = crate::test_support::pin_lang(chaude_core::i18n::Lang::Ko);
        let long = "가나다라마바사아자차카타파하".repeat(3);
        let out = table_lines(
            &["| name | text |", "|---|---|", &format!("| a | {long} |")],
            30,
        );
        assert!(out.iter().all(|l| cell_width(l) == 30), "{out:?}");
        assert!(out.len() > 5, "{out:?}");
        let top = strip_sgr(&out[0]);
        assert!(top.starts_with('┌') && top.ends_with('┐'), "{out:?}");
        assert!(strip_sgr(&out[out.len() - 1]).starts_with('└'), "{out:?}");
    }

    #[test]
    fn md_table_bold_closes_and_reopens_across_wrapped_lines() {
        let out = table_lines(
            &[
                "| a |",
                "|---|",
                &format!("| {BOLD_ON}bold text that wraps{BOLD_OFF} |"),
            ],
            12,
        );
        assert!(out.len() > 5, "{out:?}");
        assert!(
            out.iter()
                .all(|l| l.matches(BOLD_ON).count() == l.matches(BOLD_OFF).count()),
            "{out:?}"
        );
        assert!(out[3].contains(BOLD_ON), "{out:?}");
    }

    #[test]
    fn md_table_alignment_marks() {
        let out = table_lines(&["| l | c | r |", "|:---|:---:|---:|", "| 1 | 2 | 3 |"], 40);
        assert_eq!(strip_sgr(&out[3]), "│ 1 │ 2 │ 3 │");
        let out = table_lines(
            &["| l | c | r |", "|:---|:---:|---:|", "| aaaa | b | cc |"],
            40,
        );
        assert_eq!(strip_sgr(&out[3]), "│ aaaa │ b │ cc │");
        let out = table_lines(&["| r |", "|---:|", "| x |", "| yyy |"], 40);
        assert_eq!(strip_sgr(&out[3]), "│   x │");
    }

    #[test]
    fn md_table_rejects_non_tables() {
        assert!(md_table(&["a | b", "plain text"], 40).is_none());
        assert!(md_table(&["| a | b |", "|---|"], 40).is_none());
        assert!(md_table(&["| a |", "| b |"], 40).is_none());
        assert!(md_table(&["| a |", "|---|"], 3).is_none());
    }

    // Display column of each vertical bar or border junction in a line, counted with the table metric.
    fn bar_columns(line: &str) -> Vec<usize> {
        let mut col = 0;
        let mut out = Vec::new();
        for c in strip_sgr(line).chars() {
            if "│┌┬┐├┼┤└┴┘".contains(c) {
                out.push(col);
            }
            col += display_width_ea(&c.to_string(), table_ea());
        }
        out
    }

    fn six_col_rows() -> Vec<&'static str> {
        vec![
            "| 항목 | Item | 설명 | Status | Notes | Owner |",
            "|---|---|---|---|---|---|",
            "| 수요 조정하는 방법 | Demand forecast | 과거 데이터를 바탕으로 수요를 예측하고 조정하는 단계입니다 | done | ok | 김팀 |",
            "| 재고 · 발주 | Inventory → reorder | Keep stock levels within a safe range for every warehouse site | pending | see notes below | Lee |",
            "| 정산 | Billing | 월말 정산 내역을 확인하고 승인합니다 | blocked | — | Park |",
        ]
    }

    #[test]
    fn md_table_six_cols_fit_width_without_ellipsis() {
        for width in [100, 60] {
            let out = table_lines(&six_col_rows(), width);
            for line in &out {
                assert!(table_width(line) <= width, "w={width} {line:?}");
                assert!(!line.contains('…'), "w={width} {line:?}");
                assert_eq!(bar_columns(line).len(), 7, "w={width} {line:?}");
            }
            let first = bar_columns(&out[0]);
            for line in &out {
                assert_eq!(bar_columns(line), first, "w={width} {line:?}");
            }
        }
    }

    #[test]
    fn md_table_korean_word_not_split_when_it_fits() {
        let _lang = crate::test_support::pin_lang(chaude_core::i18n::Lang::Ko);
        let out = table_lines(&six_col_rows(), 100);
        assert!(out.iter().any(|l| l.contains("조정하는")), "{out:?}");
        assert!(out.iter().any(|l| l.contains("데이터를")), "{out:?}");
        assert!(out.iter().any(|l| l.contains("정산")), "{out:?}");
    }

    #[test]
    fn md_table_ambiguous_chars_count_one_cell() {
        let _lang = crate::test_support::pin_lang(chaude_core::i18n::Lang::Ko);
        assert_eq!(table_width("·"), 1);
        assert_eq!(table_width("→"), 1);
        assert_eq!(table_width("가"), 2);
    }

    #[test]
    fn md_table_too_narrow_returns_none_instead_of_cutting() {
        assert!(md_table(&six_col_rows(), 20).is_none());
    }

    #[test]
    fn mixed_width_measure() {
        let _lang = crate::test_support::pin_lang(chaude_core::i18n::Lang::Ko);
        // input.go TestInputWidthMixed: "ab한글cd" is 8 cells, "ab글cd" is 6.
        assert_eq!(cell_width("ab한글cd"), 8);
        assert_eq!(cell_width("ab글cd"), 6);
    }

    #[test]
    fn width_matches_go_runewidth() {
        let _lang = crate::test_support::pin_lang(chaude_core::i18n::Lang::Ko);
        // Expected (EA off, EA on) from go-runewidth v0.0.16 StringWidth, probe /private/tmp/gowidth (en2.txt, ea2.txt).
        let cases: &[(&str, usize, usize)] = &[
            ("가", 2, 2),
            ("힣", 2, 2),
            ("ㄱ", 2, 2),
            ("ᄀ", 2, 2),
            ("ᅡ", 1, 1),
            ("ᆨ", 1, 1),
            ("한글 abc", 8, 8),
            ("。", 2, 2),
            ("、", 2, 2),
            ("「」", 4, 4),
            ("「", 2, 2),
            ("─", 1, 2),
            ("│", 1, 2),
            ("┌", 1, 2),
            ("█", 1, 2),
            ("░", 1, 1),
            ("·", 1, 2),
            ("※", 1, 2),
            ("①", 1, 2),
            ("●", 1, 2),
            ("→", 1, 2),
            ("°", 1, 2),
            ("✻", 1, 1),
            ("✶", 1, 1),
            ("⠋", 1, 1),
            ("😀", 2, 2),
            ("👍🏽", 2, 2),
            ("👨\u{200d}👩\u{200d}👧", 2, 2),
            ("❤\u{fe0f}", 1, 1),
            ("✔\u{fe0f}", 1, 1),
            ("☀", 1, 1),
            ("☀\u{fe0f}", 1, 1),
            ("🇰🇷", 1, 1),
            ("🇰🇷🇺", 2, 2),
            ("🇰", 1, 1),
            ("\u{e9}", 1, 2),
            ("e\u{301}", 1, 1),
            ("e\u{301}\u{302}", 1, 1),
            ("\u{200b}", 0, 0),
            ("\u{200d}", 0, 0),
            ("a\u{200b}b", 2, 2),
            ("🏽", 2, 2),
            ("\u{fe0f}", 1, 2),
            ("\u{1100}\u{1161}", 2, 2),
            ("\u{1100}\u{1161}\u{11a8}", 2, 2),
            ("\u{1112}\u{1161}\u{11ab}", 2, 2),
            ("\u{ac00}\u{11a8}", 2, 2),
            ("\u{1161}\u{1100}", 3, 3),
            ("❤\u{fe0f}\u{200d}🔥", 1, 1),
            ("❤", 1, 1),
            ("✔", 1, 1),
        ];
        for &(s, off, on) in cases {
            assert_eq!(display_width_ea(s, false), off, "EA off: {s:?}");
            assert_eq!(display_width_ea(s, true), on, "EA on: {s:?}");
        }
        // Per-rune width (input.go rw) for the lone FE0F and the jamo block.
        assert_eq!(char_width_ea('\u{fe0f}', false), 1);
        assert_eq!(char_width_ea('\u{fe0f}', true), 2);
        assert_eq!(char_width_ea('\u{11a8}', false), 1);
    }

    #[test]
    fn width_matches_go_runewidth_sentences() {
        let _lang = crate::test_support::pin_lang(chaude_core::i18n::Lang::Ko);
        // Expected (EA off, EA on) from go-runewidth v0.0.16 StringWidth, probe /tmp/rwgo/linesbin (UTF-8 lines in).
        let cases: &[(&str, usize, usize)] = &[
            ("한국어 ─ 테스트 ①", 17, 19),
            ("🇰🇷🇺🇸", 2, 2),
            ("👍🏽x", 3, 3),
            ("❤️\u{200d}🔥", 1, 1),
            ("e\u{fe0f}", 1, 1),
            ("a\u{301}", 1, 1),
            ("漢字テスト", 10, 10),
            ("ＡＢＣ", 6, 6),
            ("ｶﾀｶﾅ", 4, 4),
            ("→ ● ✓ ✗ ⚠", 9, 11),
            ("⚠️ 경고", 6, 6),
            ("⏳ 대기", 7, 7),
            ("✅ 완료", 7, 7),
            ("🔥🔥", 4, 4),
            ("é中", 3, 4),
            ("日本語ひらがな", 14, 14),
            ("‼️", 1, 1),
            ("•°±×÷", 5, 10),
            ("“quoted”", 8, 10),
        ];
        for &(s, off, on) in cases {
            assert_eq!(display_width_ea(s, false), off, "EA off: {s:?}");
            assert_eq!(display_width_ea(s, true), on, "EA on: {s:?}");
        }
    }

    #[test]
    fn east_asian_locale_rule() {
        // runewidth_posix.go isEastAsian/IsEastAsian (the RUNEWIDTH_EASTASIAN override is not read here).
        assert!(!is_east_asian_locale(""));
        assert!(!is_east_asian_locale("C"));
        assert!(!is_east_asian_locale("POSIX"));
        assert!(!is_east_asian_locale("C.UTF-8"));
        assert!(!is_east_asian_locale("en_US.UTF-8"));
        assert!(!is_east_asian_locale("en_US.utf8"));
        assert!(!is_east_asian_locale("UTF-8"));
        assert!(!is_east_asian_locale("ko_KR"));
        assert!(!is_east_asian_locale("ko_KR.UTF-8@cjk_narrow"));
        // "euc-kr" has a dash, so it is not in mblenTable and stays off.
        assert!(!is_east_asian_locale("ko_KR.EUC-KR"));
        assert!(is_east_asian_locale("ko_KR.UTF-8"));
        assert!(is_east_asian_locale("ko_KR.utf8"));
        assert!(is_east_asian_locale("ja_JP.eucJP"));
        assert!(is_east_asian_locale("ko_KR.euckr"));
        assert!(is_east_asian_locale("zh_TW.Big5"));
        assert!(is_east_asian_locale("ja_JP.SJIS"));
        assert!(is_east_asian_locale("ko_KR.UTF-8@cjk"));
        assert!(!is_east_asian_locale("de_DE.ISO-8859-1"));
    }

    #[test]
    fn render_bar_cases_and_width() {
        assert_eq!(render_bar(0.0), "[░░░░░░░░░░] 0%");
        assert_eq!(render_bar(50.0), "[█████░░░░░] 50%");
        assert_eq!(render_bar(100.0), "[██████████] 100%");
        assert_eq!(render_bar(130.0), "[██████████] 130% !");
        assert_eq!(bar_width(0.0), bar_width(100.0) - 2);
    }

    #[test]
    fn decorate_usage_adds_bars() {
        let out = decorate_usage("Current session: 45% used\nother", 75_000);
        assert!(out.starts_with("Current session: 45% used  ["), "{out}");
        assert!(
            out.contains("Context (now): [█████░░░░░] 50%  (75,000 / 150,000)"),
            "{out}"
        );
    }

    #[test]
    fn pct_value_finds_first_percentage() {
        assert_eq!(pct_value("Current session: 45% used"), Some(45.0));
        assert_eq!(pct_value("usage 12.5%"), Some(12.5));
        assert_eq!(pct_value("a1.2.3%"), Some(2.3));
        assert_eq!(pct_value("no number"), None);
    }

    #[test]
    fn import_shows_last_hundred_turns_with_note() {
        let turns: Vec<(String, String)> = (0..150)
            .map(|i| (format!("u{i}"), format!("a{i}")))
            .collect();
        let blocks = chaude_core::import_claude::import_blocks(&turns);
        assert_eq!(blocks.len(), 201);
        assert_eq!(
            blocks[0],
            ("note", "(50 earlier turns not shown)".to_string())
        );
        assert_eq!(blocks[1], ("user", "u50".to_string()));
        let few = chaude_core::import_claude::import_blocks(&turns[..2]);
        assert_eq!(few.len(), 4);
    }

    #[test]
    fn commas_groups_thousands() {
        assert_eq!(commas(150_000), "150,000");
        assert_eq!(commas(999), "999");
        assert_eq!(commas(-1234), "-1,234");
    }
    fn sel(a: (usize, usize), h: (usize, usize)) -> TextSel {
        TextSel {
            set: true,
            anchor: TextPos {
                line: a.0,
                col: a.1,
            },
            head: TextPos {
                line: h.0,
                col: h.1,
            },
        }
    }
    fn lines_of(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn selection_across_link_keeps_link_color_on_link_cells_only() {
        // A selection over link + plain text: plain cells must not take the link color, during the
        // selection or after it. `during` lists the link runs left outside [from, to) while selected;
        // `after` lists the link runs of the unselected row.
        type Case<'a> = (&'a str, usize, usize, Vec<&'a str>, Vec<&'a str>);
        let cases: [Case; 5] = [
            (
                "see /tmp/foo and more text",
                2,
                9,
                vec!["foo"],
                vec!["/tmp/foo"],
            ),
            (
                "see /tmp/foo and more text",
                6,
                14,
                vec!["/t"],
                vec!["/tmp/foo"],
            ),
            (
                "see /tmp/foo and more text",
                13,
                20,
                vec!["/tmp/foo"],
                vec!["/tmp/foo"],
            ),
            (
                "see /tmp/foo and more text",
                0,
                26,
                vec![],
                vec!["/tmp/foo"],
            ),
            (
                "open https://x.io/p and more",
                5,
                20,
                vec![],
                vec!["https://x.io/p"],
            ),
        ];
        for (text, from, to, during, after) in cases {
            let row = restyle(&mark_links(text));
            assert_eq!(
                linked_colored_runs(&row),
                after,
                "after selection: {text:?}"
            );
            let hl = highlight_line(&row, from, to);
            assert_eq!(strip_sgr(&hl), text, "{hl:?}");
            assert_eq!(
                linked_colored_runs(&hl),
                during,
                "{text:?} {from}..{to}: {hl:?}"
            );
        }
    }

    #[test]
    fn jetbrains_selection_uses_fixed_colors_and_others_keep_reverse() {
        let line = "abcdef";
        let reverse = highlight_line_as(line, 1, 3, false);
        assert!(reverse.contains("\x1b[7m") && !reverse.contains("48;5;"));
        let fixed = highlight_line_as(line, 1, 3, true);
        assert!(
            !fixed.contains("\x1b[7m"),
            "no reverse video in JetBrains: {fixed:?}"
        );
        assert!(fixed.contains(SELECT_ON_JETBRAINS) && fixed.contains("bc"));
        assert_eq!(strip_sgr(&fixed), "abcdef");
        assert_eq!(
            highlight_line(line, 1, 3),
            highlight_line_as(line, 1, 3, false)
        );
    }

    #[test]
    fn table_metric_counts_ambiguous_chars_one_cell_only_outside_jetbrains_locale() {
        // JetBrains: ambiguous width is 1 whatever the locale says.
        assert!(!table_ea_for(true, true));
        assert!(!table_ea_for(true, false));
        // Elsewhere the locale decides, as before the JetBrains split.
        assert!(table_ea_for(false, true));
        assert!(!table_ea_for(false, false));
        // The metric really changes the width of an ambiguous char.
        assert_eq!(display_width_ea("·", false), 1);
        assert_eq!(display_width_ea("·", true), 2);
    }

    #[test]
    fn selection_text_multi_line_and_reversed() {
        // selection_test.go TestSelectionMultiLineAndReversedOrder
        let lines = lines_of(&["one", "two", "three"]);
        assert_eq!(sel((2, 2), (0, 1)).text(&lines), "ne\ntwo\nth");
        assert_eq!(sel((0, 1), (0, 1)).text(&lines), "");
    }
    #[test]
    fn selection_anchor_stays_on_content_after_append() {
        // selection_test.go TestSelectionAnchorStaysOnContentAfterAppend
        let mut lines = lines_of(&["alpha", "beta gamma", "delta"]);
        let s = sel((1, 0), (1, 4));
        assert_eq!(s.text(&lines), "beta");
        lines.extend(lines_of(&[
            "streamed one",
            "streamed two",
            "streamed three",
        ]));
        assert_eq!(s.text(&lines), "beta");
        let out = highlight_view(&lines[1..3].join("\n"), &lines, 1, &s);
        let rows: Vec<&str> = out.split('\n').collect();
        assert!(
            rows[0].contains("\x1b[7m") && !rows[1].contains("\x1b[7m"),
            "{out:?}"
        );
        let out = highlight_view(&lines[0..2].join("\n"), &lines, 0, &s);
        let rows: Vec<&str> = out.split('\n').collect();
        assert!(
            !rows[0].contains("\x1b[7m") && rows[1].contains("\x1b[7m"),
            "{out:?}"
        );
    }
    #[test]
    fn input_cursor_cells_and_view() {
        let _lang = crate::test_support::lang_lock();
        // input_test.go TestInputWidthMixed: cursor before 글 in "ab한글cd" is cell 4.
        assert_eq!(input_cursor_cells("ab한글cd", 5), 4);
        assert_eq!(input_cursor_cells("ab글cd", 2), 2);
        assert_eq!(input_view_row("abc", Some(1)), "a\x1b[7mb\x1b[27mc");
        assert_eq!(input_view_row("abc", Some(3)), "abc\x1b[7m \x1b[27m");
        assert_eq!(input_view_row("abc", None), "abc");
        assert_eq!(input_placeholder(false), "대기 - 프롬프트 입력");
        assert_eq!(
            input_placeholder(true),
            "생각중 - 추가 입력은 한 번에 합쳐 처리"
        );
    }
}
