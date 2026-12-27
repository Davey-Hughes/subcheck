//! Pure render of a `Review` and its `Screen` into a ratatui frame.

use std::collections::HashSet;
use std::fmt::Write;
use std::ops::Range;

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Clear, List, ListItem, ListState, Padding, Paragraph, Wrap,
};

use super::files;
use super::layout;
use super::screen::Screen;
use subcheck_core::list::{Filter, TimingMoment, label};
use subcheck_core::llm::Spent;
use subcheck_core::mkv::shown_name;
use subcheck_core::review::detail::{Group, Kind, RetimeDetail, Stretch, Times};
use subcheck_core::review::model::{
    Entry, FileNote, Fix, LineBreakPreview, Marked, Pane, Review, changed, fix_label,
};
use subcheck_core::review::progress::Checking;
use subcheck_core::store::{RetimeFix, State};
use subcheck_core::text::{timestamp, timestamp_ms};
use subcheck_core::timing::shift_label;

pub fn view(m: &Review, s: &Screen, f: &mut Frame) {
    let p = layout::panes(f.area());
    match m.pane {
        Pane::Findings => list_pane(m, s, f, p.list),
        Pane::Files => files::files_pane(m, s, f, p.list),
    }
    detail_pane(m, s, f, p.detail);
    status_line(m, s, f, p.status);
    if let Some(dialog) = &s.line_break {
        line_break_box(&dialog.offer, f.area()).render(f, dialog.scroll);
    } else if s.help {
        keys_box(m, f, f.area());
    }
}

/// What `?` shows, a column to each group: each key and what it does. A group's widest row sets how
/// many groups fit side by side, and so how tall the box is: a wider row in decide, move or mpv
/// drops the next group under them on the narrowest screens where they share a band, and the box
/// grows there by a band's rows, past a 24-row screen with the LLM costs under it at some of those
/// widths. Hence decide's short words. The size tests check the groups side by side at the widths
/// where they first share a band today, so that a row grown by a column fails them. `q` is decide's
/// last row, as decide is shorter than move: where the two share a band, the row makes the box no
/// taller.
const KEY_GROUPS: [(&str, &[(&str, &str)]); 4] = [
    (
        "decide, quit",
        &[
            ("a", "accept"),
            ("r", "reject"),
            ("x", "clear: to pending"),
            ("e", "reword, then accept"),
            ("l", "Keep the line break…"),
            ("u", "undo"),
            ("c", "check again (files)"),
            ("q", "quit; Ctrl+C, Ctrl+D"),
        ],
    ),
    (
        "move",
        &[
            ("j k ↑ ↓", "move"),
            ("g G Home End", "top, bottom"),
            ("PgUp PgDn", "page"),
            ("n p", "next, previous file"),
            ("⏎", "expand, to findings"),
            ("f", "filter"),
            ("Tab", "findings, files"),
            ("v", "a run, its folders"),
        ],
    ),
    (
        "mpv",
        &[
            ("o", "open the finding"),
            ("O", "close mpv"),
            ("Space", "pause; no video: play"),
            ("← →", "5 s back, forward"),
            (", .", "1 s back, forward"),
            ("F", "toggle following"),
            ("[ ]", "a frame back, forward"),
        ],
    ),
    (
        "apply, retime",
        &[
            ("A", "apply the accepted fixes"),
            ("D", "dry run: what would apply"),
            ("{ }", "prev, next flagged cue"),
            ("s", "skip/include flagged cue"),
        ],
    ),
];

/// [`KEY_GROUPS`] as lines: as many groups side by side as fit in `columns`, the rest under them.
fn keys_lines(columns: usize) -> Vec<Line<'static>> {
    const GAP: usize = 4;
    let w = |s: &str| usize::from(layout::width(s));
    let pad = |s: &str, to: usize| format!("{s}{}", " ".repeat(to.saturating_sub(w(s))));
    // Each group: its heading, its rows, and the width of the widest.
    let groups: Vec<(&str, Vec<String>, usize)> = KEY_GROUPS
        .iter()
        .map(|&(name, keys)| {
            let key_width = keys.iter().map(|&(k, _)| w(k)).max().unwrap_or(0);
            let rows: Vec<String> = keys
                .iter()
                .map(|&(k, what)| format!("{}  {what}", pad(k, key_width)))
                .collect();
            let width = rows
                .iter()
                .map(|r| w(r))
                .chain([w(name)])
                .max()
                .unwrap_or(0);
            (name, rows, width)
        })
        .collect();
    let mut bands: Vec<Vec<&(&str, Vec<String>, usize)>> = Vec::new();
    let mut used = 0;
    for g in &groups {
        match bands.last_mut() {
            Some(band) if used + GAP + g.2 <= columns => {
                band.push(g);
                used += GAP + g.2;
            }
            _ => {
                bands.push(vec![g]);
                used = g.2;
            }
        }
    }
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut lines = Vec::new();
    for band in bands {
        if !lines.is_empty() {
            lines.push(Line::raw(""));
        }
        let mut heading = Vec::new();
        for (n, g) in band.iter().enumerate() {
            if n > 0 {
                heading.push(Span::raw(" ".repeat(GAP)));
            }
            heading.push(Span::styled(pad(g.0, g.2), bold));
        }
        lines.push(Line::from(heading));
        let height = band.iter().map(|g| g.1.len()).max().unwrap_or(0);
        for r in 0..height {
            let row: Vec<String> = band
                .iter()
                .map(|g| pad(g.1.get(r).map_or("", String::as_str), g.2))
                .collect();
            lines.push(Line::raw(row.join(&" ".repeat(GAP)).trim_end().to_string()));
        }
    }
    lines
}

/// Under the keys, what the run's LLM calls cost, when it was recorded: its parts on as few lines
/// of `columns` as they fit.
fn spent_lines(spent: &Spent, columns: usize) -> Vec<Line<'static>> {
    const SEP: &str = " · ";
    let parts = spent.parts();
    if parts.is_empty() {
        return Vec::new();
    }
    let w = |s: &str| usize::from(layout::width(s));
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut lines = vec![Line::raw(""), Line::styled("LLM", bold)];
    let mut line = String::new();
    for part in parts {
        if !line.is_empty() && w(&line) + w(SEP) + w(&part) > columns {
            lines.push(Line::raw(std::mem::take(&mut line)));
        }
        if !line.is_empty() {
            line.push_str(SEP);
        }
        line.push_str(&part);
    }
    lines.push(Line::raw(line));
    lines
}

/// The box of keys `?` opens, over the middle of `area`, with how to leave it in its bottom
/// border: on a screen too short for every key that still shows. A blank row keeps it apart from
/// the last line, so it reads as the border's and not as one more line that ran out of the box.
fn keys_box(m: &Review, f: &mut Frame, area: Rect) {
    const LEAVE: &str = " q quits · any other key closes this ";
    // Inside a border and a column of padding each side.
    let columns = usize::from(area.width.saturating_sub(4));
    let mut lines = keys_lines(columns);
    lines.extend(spent_lines(&m.run.spent, columns));
    // The last of the lines, so on a short screen it is the first to go.
    lines.push(Line::raw(""));
    let widest = lines.iter().map(Line::width).max().unwrap_or(0);
    let widest = widest.max(usize::from(layout::width(LEAVE)));
    let width = u16::try_from(widest + 4)
        .unwrap_or(u16::MAX)
        .min(area.width);
    let height = u16::try_from(lines.len() + 2)
        .unwrap_or(u16::MAX)
        .min(area.height);
    let at = centered_box(area, width, height);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" keys ")
        .title_bottom(LEAVE)
        .padding(Padding::horizontal(1));
    f.render_widget(Clear, at);
    f.render_widget(Paragraph::new(lines).block(block), at);
}

fn centered_box(area: Rect, width: u16, height: u16) -> Rect {
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

const LINE_BREAK_KEYS: [&str; 2] = ["y  Use this layout", "Esc / n  Cancel"];

struct LineBreakBox<'a> {
    at: Rect,
    block: Block<'static>,
    body: Rect,
    keys: Rect,
    text: Paragraph<'a>,
    last: u16,
}

impl LineBreakBox<'_> {
    fn render(self, f: &mut Frame, scroll: u16) {
        f.render_widget(Clear, self.at);
        f.render_widget(self.block, self.at);
        f.render_widget(self.text.scroll((scroll.min(self.last), 0)), self.body);
        if self.keys.height > 0 {
            f.render_widget(Paragraph::new(LINE_BREAK_KEYS.join("\n")), self.keys);
        }
    }
}

fn line_break_box(offer: &LineBreakPreview, area: Rect) -> LineBreakBox<'_> {
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut lines = vec![Line::styled("Original", bold)];
    lines.extend(line_break_rows(&offer.source_rows));
    lines.push(Line::styled("Keep the line break", bold));
    lines.extend(line_break_rows(&offer.result_rows));
    let events = if offer.events == 1 { "event" } else { "events" };
    let tracks = if offer.tracks == 1 { "track" } else { "tracks" };
    lines.push(Line::raw(format!(
        "{} {events} across {} {tracks}",
        offer.events, offer.tracks
    )));
    let width = area.width.min(64);
    let mut block = Block::default();
    let bordered = area.height >= 5 && width >= 4;
    if bordered {
        block = block
            .borders(Borders::ALL)
            .title(" Keep the line break… ")
            .padding(Padding::horizontal(1));
    }
    let inner = block.inner(Rect::new(0, 0, width, area.height));
    // Leave at least one line for the preview; when the keys cannot fit, scroll them with it.
    let keys_height = if inner.height > 2 && inner.width >= layout::width(LINE_BREAK_KEYS[0]) {
        2
    } else {
        lines.extend(LINE_BREAK_KEYS.map(Line::raw));
        0
    };
    let text = Paragraph::new(lines).wrap(Wrap { trim: false });
    let rows = text.line_count(inner.width);
    let height = u16::try_from(rows)
        .unwrap_or(u16::MAX)
        .saturating_add(keys_height + (area.height - inner.height))
        .min(area.height);
    let at = centered_box(area, width, height);
    let mut body = block.inner(at);
    body.height = body.height.saturating_sub(keys_height);
    let keys = Rect::new(body.x, body.bottom(), body.width, keys_height);
    let last = u16::try_from(rows.saturating_sub(usize::from(body.height))).unwrap_or(u16::MAX);
    if bordered && last > 0 {
        block = block.title_bottom(" ↑/↓ scroll ");
    }
    LineBreakBox {
        at,
        block,
        body,
        keys,
        text,
        last,
    }
}

fn line_break_rows(rows: &[String]) -> impl Iterator<Item = Line<'_>> {
    rows.iter().map(|row| {
        // The marker belongs to the ASS row, so wrapping must not separate it from the first word.
        Line::from(vec![
            Span::styled("›\u{a0}", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(row.as_str()),
        ])
    })
}

pub(super) fn line_break_last(offer: &LineBreakPreview, area: Rect) -> u16 {
    line_break_box(offer, area).last
}

/// The two tab names that start the left pane's title, the one for `active` reversed. They sit in
/// the same place in both views, so the title says which view is up before anything else does. The
/// other one is only dimmed: it should read as a place to go, not as a gap.
fn tabs(active: Pane) -> Vec<Span<'static>> {
    let tab = |pane, name: &'static str| {
        let style = if pane == active {
            Style::default().add_modifier(Modifier::REVERSED)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        };
        Span::styled(name, style)
    };
    vec![
        Span::raw(" "),
        tab(Pane::Findings, "findings"),
        Span::raw("  "),
        tab(Pane::Files, "files"),
        Span::raw(" "),
    ]
}

/// The left pane's block, in either view: the tabs on the left of its top border and, on the
/// right, how far a scan, apply or dry run is while one runs, `spinner` after the counts, else the
/// view's name (`Run::shown_name`). Each view puts what its list holds on the bottom border. `area`
/// is the pane's: when the tabs, the right part and a column of border between them do not fit
/// inside its corners, the right part is left off rather than drawn over the tabs, and the status
/// line still says how far the job is.
pub(super) fn pane_block(m: &Review, spinner: char, active: Pane, area: Rect) -> Block<'static> {
    let tab_line = Line::from(tabs(active));
    let mut block = Block::default()
        .borders(Borders::ALL)
        .title_top(tab_line.clone());
    // While a job runs (a scan, apply or dry run), how far it is; else the view's name.
    let right = m
        .progress
        .title(spinner)
        .unwrap_or_else(|| m.run.shown_name());
    let right = Line::from(format!(" {right} ")).right_aligned();
    let needed = tab_line.width() + 1 + right.width();
    if needed <= usize::from(block.inner(area).width) {
        block = block.title_top(right);
    }
    block
}

/// The findings' bottom border: how many are pending, accepted and rejected, and what the filter
/// shows, right-aligned. `room` is the border inside its corners. The line is never cut inside a
/// part: the first of these that fits is drawn, and when none does the last is drawn and clipped.
/// With the filter `all`, the candidates are the whole line, then the line without `showing all`,
/// then without the rejected count, then without the accepted count, which leaves ` {p} pending `
/// as the last. With any other filter the counts go rejected, accepted, then pending, leaving
/// ` showing {f} `.
fn counts_line(m: &Review, room: u16) -> Line<'static> {
    let (pending, accepted, rejected) = m.counts();
    let counts = [
        format!("{pending} pending"),
        format!("{accepted} accepted"),
        format!("{rejected} rejected"),
    ];
    let showing = match m.filter {
        Filter::All => "showing all".to_string(),
        Filter::Only(state) => format!("showing {}", label(state)),
    };
    // Every candidate keeps the first `n` counts, for `n` from all three down to none; with the
    // filter `all`, the whole one is also tried with `showing all` and the rest without it, and
    // `n` stops at one.
    let keep = |n: usize, with_showing: bool| {
        let mut parts = counts[..n].to_vec();
        if with_showing {
            parts.push(showing.clone());
        }
        parts.join(" · ")
    };
    let mut candidates: Vec<String> = Vec::new();
    if m.filter == Filter::All {
        candidates.push(keep(3, true));
        candidates.extend((1..=3).rev().map(|n| keep(n, false)));
    } else {
        candidates.extend((0..=3).rev().map(|n| keep(n, true)));
    }
    let lines: Vec<String> = candidates.iter().map(|c| format!(" {c} ")).collect();
    let line = lines
        .iter()
        .find(|l| layout::width(l) <= room)
        .or(lines.last())
        .expect("there are candidates");
    Line::from(line.clone()).right_aligned()
}

/// The findings view of the left pane: one line per finding, grouped, with the counts and the
/// filter on the bottom border, or a hint when the filter leaves nothing to list.
fn list_pane(m: &Review, s: &Screen, f: &mut Frame, area: Rect) {
    let spinner = s.spinner();
    let block = pane_block(m, spinner, Pane::Findings, area);
    let block = block
        .clone()
        .title_bottom(counts_line(m, block.inner(area).width));
    let entries = m.entries();
    if entries.is_empty() {
        let hint = match m.filter {
            Filter::All if m.progress.running() => {
                "No findings yet · Tab shows the files".to_string()
            }
            Filter::All => "No findings · Tab shows the files".to_string(),
            Filter::Only(state) => format!("Nothing {} · f shows the others", label(state)),
        };
        f.render_widget(Paragraph::new(hint).block(block), area);
        return;
    }
    // Once a draw, not once an entry: `Progress::checked` walks every file, and while a scan runs
    // hashes each one it is checking.
    let checked = m.progress.checked();
    // Only the rows the list shows are made into lines: the list is handed its window, from the
    // scroll offset on, where handed every entry it would format and measure them all on every
    // draw, which at some thousands of findings is most of what a key costs.
    let scroll = s.list_scroll_among(m, f.area(), entries.len());
    let shown = shown_window(entries.len(), scroll, block.inner(area).height);
    let first = shown.start;
    let items: Vec<ListItem> = entries[shown]
        .iter()
        .map(|&e| ListItem::new(entry_line(m, e, spinner, &checked)))
        .collect();
    // The selection, counted from the window's first row. `Screen::list_scroll` keeps it inside;
    // were it ever outside, no row is highlighted, rather than the wrong one.
    let selected = m.selected.checked_sub(first).filter(|&i| i < items.len());
    let list = List::new(items)
        .block(block)
        .highlight_symbol("▶ ")
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    let mut state = ListState::default().with_selected(selected);
    f.render_stateful_widget(list, area, &mut state);
}

/// The entries a list of `len` shows in `rows` rows from `scroll`: the window `list_pane` draws.
fn shown_window(len: usize, scroll: usize, rows: u16) -> std::ops::Range<usize> {
    let first = scroll.min(len);
    first..len.min(first + usize::from(rows))
}

/// A list line's colour by its state: accepted green, rejected red, mixed yellow, pending the
/// terminal's own.
fn colour(state: Option<State>) -> Style {
    let fg = match state {
        Some(State::Pending) => return Style::default(),
        Some(State::Accepted) => Color::Green,
        Some(State::Rejected) => Color::Red,
        None => Color::Yellow,
    };
    Style::default().fg(fg)
}

fn mark(state: Option<State>) -> &'static str {
    match state {
        Some(State::Pending) => "·",
        Some(State::Accepted) => "✓",
        Some(State::Rejected) => "✗",
        None => "±",
    }
}

fn entry_line(m: &Review, e: Entry, spinner: char, checked: &HashSet<&str>) -> Line<'static> {
    entry_text(m, e, spinner, checked).style(colour(m.entry_state(e)))
}

fn entry_text(m: &Review, e: Entry, spinner: char, checked: &HashSet<&str>) -> Line<'static> {
    // A file the scan is checking again has the spinner on its name, or on its row's count: its
    // findings here are the earlier check's until the new ones are saved.
    let turning = if m.checking_among(e, checked) {
        spinner.to_string()
    } else {
        String::new()
    };
    match e {
        Entry::Row(r) => {
            // What the row's keys act on: the members the filter shows.
            let all = m.rows[r].members.len();
            let shown = m.shown_members(r);
            let first = shown[0];
            let who = match (all, shown.len()) {
                (1, _) => format!("{}{turning}", m.label(&m.finding(first).file)),
                (all, n) if n == all => format!("×{all}{turning}"),
                (all, n) => format!("×{n}/{all}{turning}"),
            };
            let f = m.finding(first);
            // What apply did, or would do, with the row's fixes.
            let outcome = m.row_mark(r).map_or_else(String::new, |t| format!("  {t}"));
            if f.timing.is_some() {
                return Line::from(format!(
                    "{} {who} {}  {}{outcome}",
                    mark(m.shown_state(r)),
                    m.track_name(first),
                    m.fix_summary(&shown)
                ));
            }
            if f.retime.is_some() {
                return Line::from(format!(
                    "{} {who} {}  {}{outcome}",
                    mark(m.shown_state(r)),
                    m.track_name(first),
                    retime_row_summary(m, &shown),
                ));
            }
            let wording = m.wording(first);
            let (ra, rb) = changed(&f.original, wording);
            // A track with no styles (an OCR'd one) would print [] on every row.
            let style = if f.style.is_empty() {
                String::new()
            } else {
                format!("  [{}]", f.style)
            };
            Line::from(format!(
                "{} {who} {} {} → {}{style}{outcome}",
                mark(m.shown_state(r)),
                timestamp(m.start_ms(first)),
                &f.original[ra],
                &wording[rb],
            ))
        }
        Entry::Member(_, i) => {
            // A timing or ASR retime finding's members differ in their fix, not in a time.
            let what = if m.finding(i).timing.is_some() {
                fix_label(m.finding(i))
            } else if let Some(r) = m.finding(i).retime.as_deref() {
                retime_member_summary(r)
            } else {
                timestamp(m.start_ms(i))
            };
            let outcome = m.mark(i).map_or_else(String::new, |t| format!("  {t}"));
            Line::from(format!(
                "    {} {}{turning} {what}{outcome}",
                mark(Some(m.state(i))),
                m.label(&m.finding(i).file),
            ))
        }
    }
}

fn retime_member_summary(r: &RetimeFix) -> String {
    let s = &r.summary;
    if s.flagged > 0 {
        format!("median {} ms · {} flagged", s.median_move_ms, s.flagged)
    } else {
        format!("median {} ms", s.median_move_ms)
    }
}

fn retime_row_summary(m: &Review, shown: &[usize]) -> String {
    if let [only] = shown
        && let Some(r) = m.finding(*only).retime.as_deref()
    {
        return format!("ASR retime · {}", retime_member_summary(r));
    }
    let flagged: usize = shown
        .iter()
        .filter_map(|&i| m.finding(i).retime.as_deref())
        .map(|r| r.summary.flagged)
        .sum();
    if flagged > 0 {
        format!("ASR retime · {flagged} flagged")
    } else {
        "ASR retime".into()
    }
}

fn detail_pane(m: &Review, s: &Screen, f: &mut Frame, area: Rect) {
    let path = match m.pane {
        Pane::Findings => m.focus().map(|i| m.finding(i).file.as_str()),
        Pane::Files => m
            .progress
            .files
            .get(m.file_selected)
            .map(|file| file.path.as_str()),
    };
    let Some(path) = path else {
        f.render_widget(Block::default().borders(Borders::ALL), area);
        return;
    };
    let name = path.rsplit('/').next().unwrap_or(path);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" {name} "));
    f.render_widget(
        Paragraph::new(detail_lines_at(m, s.spinner(), s.retime_cue))
            .block(block)
            .wrap(Wrap { trim: false })
            .scroll((s.detail_scroll, 0)),
        area,
    );
}

/// The detail pane's lines on screen at `width` columns, wrapped as drawn: `screen::update` stops
/// the wheel at the last of them.
pub fn detail_height(m: &Review, spinner: char, width: u16) -> usize {
    detail_height_at(m, spinner, 0, width)
}

/// Like [`detail_height`], focusing flagged cue `retime_cue` when the selection is an ASR retime.
pub fn detail_height_at(m: &Review, spinner: char, retime_cue: usize, width: u16) -> usize {
    Paragraph::new(detail_lines_at(m, spinner, retime_cue))
        .wrap(Wrap { trim: false })
        .line_count(width)
}

/// Wrapped vertical line range `(start_row, end_row)` (exclusive) of the focused flagged cue
/// (including its conflict line immediately below it, if present) in the detail pane at `width`
/// columns.
pub fn retime_cue_rows(
    m: &Review,
    spinner: char,
    retime_cue: usize,
    width: u16,
) -> Option<(usize, usize)> {
    if width == 0 {
        return None;
    }
    let (lines, range) = detail_lines_with_focus(m, spinner, retime_cue);
    let range = range?;
    let wrapped = |slice: &[Line<'static>]| {
        if slice.is_empty() {
            0
        } else {
            Paragraph::new(slice.to_vec())
                .wrap(Wrap { trim: false })
                .line_count(width)
        }
    };
    Some((wrapped(&lines[..range.start]), wrapped(&lines[..range.end])))
}

/// What the detail pane says about the selection, nothing when there is none; in the files view,
/// `spinner` turns beside the file's stage under way.
pub fn detail_lines(m: &Review, spinner: char) -> Vec<Line<'static>> {
    detail_lines_at(m, spinner, 0)
}

/// Like [`detail_lines`], marking `retime_cue` as the focused flagged cue on an ASR retime finding.
pub fn detail_lines_at(m: &Review, spinner: char, retime_cue: usize) -> Vec<Line<'static>> {
    detail_lines_with_focus(m, spinner, retime_cue).0
}

fn detail_lines_with_focus(
    m: &Review,
    spinner: char,
    retime_cue: usize,
) -> (Vec<Line<'static>>, Option<Range<usize>>) {
    if m.pane == Pane::Files {
        return (files::detail_lines(m, spinner), None);
    }
    let Some(d) = m.detail() else {
        return (Vec::new(), None);
    };
    let dim = Style::default().fg(Color::DarkGray);
    let mut lines: Vec<Line> = Vec::new();

    lines.extend(d.group.as_ref().map(group_line));
    let mut at = d.at_ms.map_or_else(String::new, timestamp);
    if let Some(t) = &d.track {
        let name = shown_name(t.name.as_deref(), &t.language);
        let _ = write!(at, "  {name} [track {} · sid {}]", t.id, t.sid);
    }
    if d.more > 0 {
        let _ = write!(at, "  (+{} more)", d.more);
    }
    lines.push(Line::from(at.trim_start().to_string()));
    match d.note {
        Some(FileNote::Changed) => lines.push(warn("file changed since scan")),
        Some(FileNote::Missing) => lines.push(warn("file missing")),
        None => {}
    }
    if let Some(stage) = d.checking {
        lines.push(warn(&format!("checking again: {}", checking_words(stage))));
    }
    if let Some(t) = d.truncated {
        lines.push(warn(&format!("scanned a partial copy: {}", t.shortfall())));
    }
    let outcome = d
        .mark
        .as_ref()
        .map_or_else(String::new, |t| format!(" · {}", t.text()));
    lines.push(Line::from(format!(
        "state: {}{}{outcome}",
        label(d.state),
        if d.edited { " (your wording)" } else { "" }
    )));
    if let Some(Marked::Said(mark)) = &d.mark
        && let Some(why) = mark.reason()
    {
        lines.push(warn(&why));
    }
    lines.push(Line::default());

    let original = bytes(&d.original, &d.original_changed);
    let wording = bytes(&d.wording, &d.wording_changed);
    lines.push(marked("- ", &d.original, original, Color::Red));
    lines.push(marked("+ ", &d.wording, wording, Color::Green));
    if !d.reason.is_empty() {
        lines.push(Line::from(format!("why: {}", d.reason)));
    }
    lines.push(Line::default());
    let mut focused_range = None;
    match d.kind {
        Kind::Timing {
            stretches,
            unshifted,
            opens,
        } => {
            lines.extend(stretch_lines(&stretches, &unshifted));
            lines.extend(opens_line(opens));
        }
        Kind::Retime(r) => {
            let offset = lines.len();
            let (retime, range) = retime_lines(&r, retime_cue);
            lines.extend(retime);
            focused_range = range.map(|r| (offset + r.start)..(offset + r.end));
        }
        Kind::Line { before, after } => {
            lines.extend(before.into_iter().map(|l| Line::styled(l, dim)));
            lines.push(Line::styled(
                d.original,
                Style::default().add_modifier(Modifier::BOLD),
            ));
            lines.extend(after.into_iter().map(|l| Line::styled(l, dim)));
        }
    }
    (lines, focused_range)
}

/// Where the scan checking a file again is with it, in the files view's words.
fn checking_words(stage: Checking) -> String {
    match stage {
        Checking::Queued => "queued".into(),
        Checking::Reading => "reading".into(),
        Checking::Asking { answered, chunks } => format!("LLM {answered}/{chunks}"),
    }
}

/// `range`, characters of `s`, as the bytes they take, to cut `s` by.
fn bytes(s: &str, range: &Range<usize>) -> Range<usize> {
    let at = |n: usize| s.char_indices().nth(n).map_or(s.len(), |(i, _)| i);
    at(range.start)..at(range.end)
}

/// For a row of several findings, what they are: a typo's files, a timing row's members' fixes.
fn group_line(g: &Group) -> Line<'static> {
    let hidden = match g.hidden {
        0 => String::new(),
        n => format!(" (+{n} hidden by the filter)"),
    };
    let files = if g.members[0].fix.is_some() {
        let fixes: Vec<String> = g
            .members
            .iter()
            .map(|j| format!("{} {}", j.label, j.fix.map_or_else(String::new, Fix::label)))
            .collect();
        fixes.join(" · ")
    } else {
        let episodes: Vec<&str> = g.members.iter().map(|j| j.label.as_str()).collect();
        format!("{} files: {}", g.members.len(), episodes.join(" "))
    };
    Line::from(format!("{files}{hidden}"))
}

/// ASR retime track summary and confidence breakdown lines for the detail pane.
fn retime_summary_lines(r: &RetimeDetail) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if r.paired_tracks.is_empty() {
        lines.push(Line::from(format!("track: {}", r.track_name)));
    } else {
        lines.push(Line::from(format!(
            "track: {} (+ paired: {})",
            r.track_name,
            r.paired_tracks.join(", ")
        )));
    }
    let audio = match (r.audio_name.is_empty(), r.audio_language.is_empty()) {
        (false, false) => format!(
            "track {} {} ({})",
            r.audio_track, r.audio_name, r.audio_language
        ),
        (false, true) => format!("track {} {}", r.audio_track, r.audio_name),
        (true, false) => format!("track {} ({})", r.audio_track, r.audio_language),
        (true, true) => format!("track {}", r.audio_track),
    };
    let vad = if r.has_vad { "VAD" } else { "no VAD" };
    lines.push(Line::from(format!(
        "audio: {audio} · {}% word match · {vad}",
        r.word_match_pct
    )));
    lines.push(Line::from(format!(
        "moves: median {} ms / p90 {} ms / max {} ms ({} cues)",
        r.median_move_ms, r.p90_move_ms, r.max_move_ms, r.total_cues
    )));
    let skipped = if r.skipped_count > 0 {
        format!(" · {} skipped", r.skipped_count)
    } else {
        String::new()
    };
    let untouched = if r.untouched_blocks > 0 {
        format!(" · {} non-dialogue untouched", r.untouched_blocks)
    } else {
        String::new()
    };
    lines.push(Line::from(format!(
        "cues: {} VAD-confirmed, {} word-only, {} gap-filled, {} shifted, {} sound{skipped}{untouched}",
        r.vad_confirmed, r.word_only, r.gap_filled, r.shifted, r.sound
    )));
    if r.locked {
        lines.push(warn(
            "already applied; restore .orig or recheck to change skips",
        ));
    }
    lines
}

/// ASR retime track summary, confidence breakdown, and flagged cues for the detail pane, plus
/// the logical line index range of the focused flagged cue (and its conflict line if present).
fn retime_lines(r: &RetimeDetail, retime_cue: usize) -> (Vec<Line<'static>>, Option<Range<usize>>) {
    let dim = Style::default().fg(Color::DarkGray);
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut lines = retime_summary_lines(r);
    if r.flagged.is_empty() {
        if let Some(at) = r.opens {
            lines.push(Line::default());
            lines.push(Line::styled(
                format!(
                    "o opens {} on cue #{}",
                    timestamp_ms(at.at_ms),
                    at.cue_index + 1
                ),
                dim,
            ));
        }
        return (lines, None);
    }
    lines.push(Line::default());
    lines.push(Line::styled(
        format!("flagged cues ({}):", r.flagged.len()),
        bold,
    ));
    let focused = retime_cue.min(r.flagged.len() - 1);
    let mut focused_range = None;
    for (idx, cue) in r.flagged.iter().enumerate() {
        let start = lines.len();
        let marker = if idx == focused { "▶ " } else { "  " };
        let skipped_tag = if cue.skipped { " [skipped]" } else { "" };
        let preview = if cue.text.is_empty() {
            String::new()
        } else {
            format!(": {}", cue.text)
        };
        let mut style = Style::default();
        if cue.skipped {
            style = style.fg(Color::Yellow);
        }
        if idx == focused {
            style = style.add_modifier(Modifier::BOLD);
        }
        lines.push(Line::styled(
            format!(
                "{marker}cue #{}  {} → {} ({:+} ms) [{}]{skipped_tag}{preview}",
                cue.cue_index + 1,
                timestamp_ms(cue.old_start_ms),
                timestamp_ms(cue.new_start_ms),
                cue.move_ms,
                cue.reason
            ),
            style,
        ));
        if let Some(conflict) = &cue.skip_conflict {
            lines.push(Line::styled(
                format!("    (conflict: {conflict})"),
                Style::default().fg(Color::Yellow),
            ));
        }
        if idx == focused {
            focused_range = Some(start..lines.len());
        }
    }
    lines.push(Line::default());
    let controls = if r.locked {
        "{ } select · o play"
    } else {
        "{ } select · o play · s skip"
    };
    lines.push(Line::styled(controls, dim));
    (lines, focused_range)
}

/// Where `o` opens a timing finding.
fn opens_line(opens: Option<TimingMoment>) -> Vec<Line<'static>> {
    let Some(at) = opens else {
        return Vec::new();
    };
    let on = if at.on_frame {
        "the frame that shows the error"
    } else {
        "its first moved line (no line of it ends or starts on a cut)"
    };
    vec![
        Line::default(),
        Line::styled(
            format!("o opens {} on {on}", timestamp_ms(at.at_ms)),
            Style::default().fg(Color::DarkGray),
        ),
    ]
}

/// A timing fix's stretches, each from its first line's start to its last line's end with its
/// shift, then the lines it leaves where they are.
fn stretch_lines(stretches: &[Stretch], unshifted: &[Times]) -> Vec<Line<'static>> {
    let mut rows: Vec<(String, String, String)> = stretches
        .iter()
        .map(|s| {
            (
                shift_label(s.frames),
                s.from_ms.map_or_else(|| "start".into(), timestamp),
                s.to_ms.map_or_else(|| "end".into(), timestamp),
            )
        })
        .collect();
    rows.extend(unshifted.iter().map(|l| {
        (
            "not shifted".to_string(),
            timestamp(l.start_ms),
            timestamp(l.end_ms),
        )
    }));
    let width = rows.iter().map(|r| r.0.len()).max().unwrap_or(0);
    let mut lines: Vec<Line> = rows
        .into_iter()
        .map(|(label, from, to)| Line::from(format!("{label:<width$}  {from} – {to}")))
        .collect();
    if !unshifted.is_empty() {
        let note = if unshifted.len() == 1 {
            "(the line not shifted: its times point both ways)"
        } else {
            "(lines not shifted: their times point both ways)"
        };
        lines.push(Line::styled(note, Style::default().fg(Color::DarkGray)));
    }
    lines
}

fn warn(text: &str) -> Line<'static> {
    Line::styled(
        format!("⚠ {text}"),
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    )
}

/// `prefix` then `text`, with `span` of it highlighted.
fn marked(prefix: &'static str, text: &str, span: Range<usize>, color: Color) -> Line<'static> {
    Line::from(vec![
        Span::raw(prefix),
        Span::raw(text[..span.start].to_string()),
        Span::styled(
            text[span.clone()].to_string(),
            Style::default()
                .fg(color)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        ),
        Span::raw(text[span.end..].to_string()),
    ])
}

/// The status line: the message, or the editor while it is open, with its buttons at the end
/// while there is room (`? help`, or the editor's). A question waiting for `y` takes the line from
/// the editor too, since the next key answers it.
fn status_line(m: &Review, s: &Screen, f: &mut Frame, area: Rect) {
    let buttons = s.buttons(m, area);
    // The text stops a column short of the buttons.
    let text = match buttons {
        Some(items) => Rect {
            width: (layout::bar_left(area, items) - area.x).saturating_sub(1),
            ..area
        },
        None => area,
    };
    if let Some(items) = buttons {
        let left = layout::bar_left(area, items);
        let at = Rect {
            x: left,
            width: area.right() - left,
            ..area
        };
        f.render_widget(Paragraph::new(layout::bar_text(items)), at);
    }
    if let Some(ed) = s.editor.as_ref().filter(|_| m.confirm.is_none()) {
        let prompt_len = layout::PROMPT.chars().count();
        // Scrolled so the cursor stays in view, with a column left for it after the text.
        let room = usize::from(text.width).saturating_sub(prompt_len).max(1);
        let start = ed.cursor.saturating_sub(room - 1);
        let shown: String = ed.text.chars().skip(start).take(room).collect();
        f.render_widget(Paragraph::new(format!("{}{shown}", layout::PROMPT)), text);
        let x = text.x + u16::try_from(prompt_len + ed.cursor - start).unwrap_or(u16::MAX);
        f.set_cursor_position(Position::new(x.min(text.right().saturating_sub(1)), text.y));
        return;
    }
    if let Some(status) = s.status_text(m, area) {
        f.render_widget(Paragraph::new(status), text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyCode;
    use jiff::Timestamp;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::tui::screen::tests::send;
    use crate::tui::screen::{self, Editor, Msg};
    use subcheck_core::apply::{self, patch::Outcome};
    use subcheck_core::player::{Opened, PlayState, PlayerCommand};
    use subcheck_core::review::model::Mark;
    use subcheck_core::review::model::tests_support::{path, sample};
    use subcheck_core::review::status::{Failure, Status};
    use subcheck_core::review::update::tests_support::{decide_as, now, taken};
    use subcheck_core::review::update::{Action, Effect, Input, Job, Task};
    use subcheck_core::store::{AssLayout, AssLayoutEvent};
    use subcheck_core::text::Occurrence;

    #[test]
    fn rows_and_members_carry_their_marks() {
        let mut m = sample();
        // The OP lyric's row: findings 1, 2 and 4 (E01, E02, E03).
        m.run.applied.extend([1, 2, 4]);
        let screen = render(&m, 140, 20);
        assert!(screen.contains("[OP en]  applied"), "{screen}");
        m.marks.insert(4, Mark::ByHand("a karaoke row".into()));
        let screen = render(&m, 140, 20);
        assert!(
            screen.contains("[OP en]  applied 2 · by hand 1"),
            "{screen}"
        );
        m.expanded.insert(0);
        let screen = render(&m, 140, 20);
        // E03's member line carries its own mark.
        assert!(
            screen
                .lines()
                .any(|l| l.contains("E03 0:02:45.06  by hand")),
            "{screen}"
        );
    }

    #[test]
    fn a_row_whose_track_has_no_style_ends_at_its_fix() {
        let mut m = sample();
        // The everyday row: finding 3 alone, on E02, from a track with no styles (an OCR'd one).
        m.run.findings[2].style = String::new();
        // The row's text, up to its pane's right border.
        let row = |screen: &str| {
            screen
                .lines()
                .find(|l| l.contains("everyday. → every day."))
                .and_then(|l| l.split('│').nth(1))
                .unwrap_or_default()
                .trim_end()
                .to_string()
        };
        let screen = render(&m, 140, 20);
        assert!(!screen.contains("[]"), "{screen}");
        assert!(row(&screen).ends_with("everyday. → every day."), "{screen}");
        m.run.applied.insert(3);
        let screen = render(&m, 140, 20);
        assert!(
            row(&screen).ends_with("everyday. → every day.  applied"),
            "{screen}"
        );
    }

    #[test]
    fn the_detail_pane_says_why_a_fix_is_left_by_hand() {
        let mut m = sample();
        m.marks
            .insert(1, Mark::ByHand("per-letter karaoke (try --karaoke)".into()));
        m.selected = 0;
        let text: Vec<String> = detail_lines(&m, '⠋')
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(
            text.iter().any(|l| l == "state: pending · by hand"),
            "{text:?}"
        );
        assert!(
            text.iter()
                .any(|l| l == "⚠ left for a fix by hand: per-letter karaoke (try --karaoke)"),
            "{text:?}"
        );
    }

    #[test]
    fn the_detail_pane_says_why_a_dry_run_would_leave_a_fix_by_hand() {
        let mut m = sample();
        m.marks
            .insert(1, Mark::WouldBeByHand("a karaoke row".into()));
        m.selected = 0;
        let text: Vec<String> = detail_lines(&m, '⠋')
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(
            text.iter()
                .any(|l| l == "state: pending · would be by hand"),
            "{text:?}"
        );
        assert!(
            text.iter()
                .any(|l| l == "⚠ would be left for a fix by hand: a karaoke row"),
            "{text:?}"
        );
    }

    #[test]
    fn the_detail_pane_says_why_apply_failed_on_the_file() {
        let mut m = sample();
        let why = format!(
            "{}.orig exists: an earlier backup is never overwritten",
            path(1)
        );
        m.marks.insert(1, Mark::Failed(why.clone()));
        m.selected = 0;
        let text: Vec<String> = detail_lines(&m, '⠋')
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(
            text.iter().any(|l| l == "state: pending · failed"),
            "{text:?}"
        );
        assert!(
            text.iter()
                .any(|l| *l == format!("⚠ apply failed on its file: {why}")),
            "{text:?}"
        );
        m.marks.insert(1, Mark::WouldFail(why.clone()));
        let text: Vec<String> = detail_lines(&m, '⠋')
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(
            text.iter()
                .any(|l| *l == format!("⚠ apply would fail on its file: {why}")),
            "{text:?}"
        );
    }

    #[test]
    fn the_files_view_shows_apply_on_each_file_and_its_block() {
        let mut m = sample();
        let mut s = Screen::default();
        m.progress.start_apply(
            subcheck_core::apply::ApplyKind::Apply,
            "subcheck apply r".into(),
            None,
        );
        m.progress
            .apply_event(&apply::Event::Queued(vec![path(1), path(2)]));
        m.progress.apply_event(&apply::Event::Done {
            path: path(1),
            outcomes: vec![(1, Outcome::Patched)],
            remuxed: true,
            marked: vec![1],
            restamped: None,
            text: format!("{}\n  remuxed, verified (quick), swapped\n\n", path(1)),
            command: None,
        });
        m.progress
            .apply_event(&apply::Event::Stage(path(2), apply::Stage::Remux));
        key_into_files(&mut m, &mut s);
        let screen = render_on(&m, &s, 140, 20);
        assert!(screen.contains("E01  ✓ swapped · 1 applied"), "{screen}");
        assert!(screen.contains("E02  ⠋ remux"), "{screen}");
        assert!(screen.contains("applying 1/2 ⠋"), "{screen}");
        assert!(
            screen.contains("applying 1/2 · 1 applied"),
            "the status line: {screen}"
        );
        let text: Vec<String> = files::detail_lines(&m, s.spinner())
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(
            text.iter()
                .any(|l| l == "  remuxed, verified (quick), swapped"),
            "{text:?}"
        );
    }

    #[test]
    fn the_files_list_writes_a_failures_paths_short() {
        let mut m = sample();
        let mut s = Screen::default();
        m.progress.start_apply(
            subcheck_core::apply::ApplyKind::Apply,
            "subcheck apply r".into(),
            None,
        );
        m.progress.apply_event(&apply::Event::Queued(vec![path(1)]));
        let error = format!(
            "{}.orig exists: an earlier backup is never overwritten",
            path(1)
        );
        m.progress.apply_event(&apply::Event::Failed {
            path: path(1),
            error: error.clone(),
            text: format!("{}\n  failed: {error}\n\n", path(1)),
            findings: vec![1],
        });
        key_into_files(&mut m, &mut s);
        let screen = render_on(&m, &s, 140, 20);
        assert!(
            screen.contains("E01  ✗ failed: E01.orig exists: an earlier backup is never"),
            "{screen}"
        );
        let text: Vec<String> = files::detail_lines(&m, s.spinner())
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(
            text.iter().any(|l| *l == format!("✗ failed: {error}")),
            "{text:?}"
        );
    }

    #[test]
    fn the_keys_box_lists_a_and_d() {
        let m = sample();
        let s = Screen {
            help: true,
            ..Screen::default()
        };
        let screen = render_on(&m, &s, 140, 30);
        assert!(screen.contains("A    apply the accepted fixes"), "{screen}");
        assert!(
            screen.contains("D    dry run: what would apply"),
            "{screen}"
        );
        assert!(screen.contains("{ }  prev, next flagged cue"), "{screen}");
        assert!(screen.contains("s    skip/include flagged cue"), "{screen}");
    }

    /// `Tab` to the files view.
    fn key_into_files(m: &mut Review, s: &mut Screen) {
        send(m, s, Msg::Key(KeyCode::Tab), now());
    }

    /// A message whose words are `text` as it is: the scan's warning, with none more.
    fn warned(text: String) -> Status {
        Status::Warned {
            first: text,
            more: 0,
        }
    }

    /// `m` drawn on a fresh screen of `width` by `height`, as text.
    fn render(m: &Review, width: u16, height: u16) -> String {
        render_on(m, &Screen::default(), width, height)
    }

    /// `m` drawn on its screen `s`, of `width` by `height`, as text.
    fn render_on(m: &Review, s: &Screen, width: u16, height: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        term.draw(|f| view(m, s, f)).unwrap();
        let buf = term.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn offer_line_break(m: &mut Review, s: &mut Screen, source: &[&str], result: &[&str]) {
        let effects = send(m, s, Input::Action(Action::PreviewLineBreak), now());
        let [Effect::Task(Task::ReadLineBreak { id, .. })] = effects.as_slice() else {
            panic!("expected a preview read: {effects:?}");
        };
        let layout = AssLayout {
            source_rows: source.iter().map(ToString::to_string).collect(),
            result_rows: result.iter().map(ToString::to_string).collect(),
            events: (0..14)
                .flat_map(|i| {
                    [1, 2].map(|track| AssLayoutEvent {
                        occurrence: Occurrence {
                            track,
                            start_ms: 1000 + 40 * i,
                            end_ms: 1040 + 40 * i,
                        },
                        source: r"Grape\Nfruit \Nwater".into(),
                        result: r"Grape-\Nfruit".into(),
                    })
                })
                .collect(),
        };
        send(
            m,
            s,
            Input::LineBreakRead {
                id: *id,
                result: Ok(layout),
            },
            now(),
        );
        assert!(m.line_break_preview().is_some());
    }

    #[test]
    fn ass_line_break_preview_renders_each_row() {
        let mut m = sample();
        m.selected = 1;
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(100, 20), now());
        offer_line_break(
            &mut m,
            &mut s,
            &["Grape", "fruit", "water"],
            &["Grape-", "fruit"],
        );
        let screen = render_on(&m, &s, 100, 20);
        for text in ["28 events across 2 tracks", "Use this layout", "Cancel"] {
            assert!(screen.contains(text), "{text}\n{screen}");
        }
        let rows: Vec<_> = screen
            .lines()
            .flat_map(|line| line.split('│').map(str::trim))
            .filter_map(|cell| match cell {
                "Original" | "Keep the line break" => Some(cell),
                _ => cell.strip_prefix("›\u{a0}"),
            })
            .collect();
        assert_eq!(
            rows,
            [
                "Original",
                "Grape",
                "fruit",
                "water",
                "Keep the line break",
                "Grape-",
                "fruit"
            ],
            "{screen}"
        );
    }

    #[test]
    fn ass_line_break_preview_marks_ass_rows_but_not_wrapped_lines() {
        let mut m = sample();
        m.selected = 1;
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(100, 20), now());
        let first = "A red umbrella leaned against the door in the rain.";
        let tail = "'Stillwater,'  she said.";
        let long = format!("{first} {tail}");
        offer_line_break(
            &mut m,
            &mut s,
            &[&long, "Next row."],
            &[&long, "Next result."],
        );

        let screen = render_on(&m, &s, 100, 20);
        let lines: Vec<_> = screen.lines().collect();
        for (heading, next) in [
            ("Original", "Next row."),
            ("Keep the line break", "Next result."),
        ] {
            let at = lines
                .iter()
                .position(|line| line.split('│').any(|cell| cell.trim() == heading))
                .unwrap_or_else(|| panic!("{heading}\n{screen}"));
            for (line, expected) in lines[at + 1..at + 4].iter().zip([
                format!("›\u{a0}{first}"),
                tail.to_owned(),
                format!("›\u{a0}{next}"),
            ]) {
                assert!(
                    line.split('│').any(|cell| cell.trim() == expected),
                    "{expected}\n{screen}"
                );
            }
        }
    }

    #[test]
    fn ass_line_break_preview_scrolls_without_acting_on_the_finding() {
        let mut m = sample();
        m.selected = 1;
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(34, 6), now());
        send(
            &mut m,
            &mut s,
            Msg::Mouse(screen::Mouse::WheelDown, 20, 2),
            now(),
        );
        let detail_scroll = s.detail_scroll;
        assert!(detail_scroll > 0);
        offer_line_break(
            &mut m,
            &mut s,
            &["Grape", "fruit", "water"],
            &["Grape-", "fruit"],
        );
        let top = render_on(&m, &s, 34, 6);
        assert!(top.contains("Original"), "{top}");
        assert!(!top.contains("Grape-"), "{top}");
        for key in [
            KeyCode::Char('a'),
            KeyCode::Enter,
            KeyCode::Tab,
            KeyCode::Char('?'),
        ] {
            assert_eq!(send(&mut m, &mut s, Msg::Key(key), now()), []);
            assert_eq!(render_on(&m, &s, 34, 6), top);
        }
        assert_eq!(
            send(
                &mut m,
                &mut s,
                Msg::Mouse(screen::Mouse::Click, 3, 1),
                now()
            ),
            []
        );
        assert_eq!(m.selected, 1);
        let mut seen = String::new();
        for _ in 0..12 {
            let screen = render_on(&m, &s, 34, 6);
            assert!(
                screen.contains("Use this layout") && screen.contains("Cancel"),
                "{screen}"
            );
            seen.push_str(&screen);
            send(&mut m, &mut s, Msg::Key(KeyCode::Down), now());
        }
        for text in [
            "Grape ",
            "fruit ",
            "water ",
            "Grape-",
            "28 events across 2 tracks",
        ] {
            assert!(seen.contains(text), "{text}\n{seen}");
        }
        let bottom = render_on(&m, &s, 34, 6);
        assert_ne!(top, bottom);
        send(
            &mut m,
            &mut s,
            Msg::Mouse(screen::Mouse::WheelUp, 3, 1),
            now(),
        );
        assert_ne!(render_on(&m, &s, 34, 6), bottom);
        send(&mut m, &mut s, Msg::Key(KeyCode::Char('n')), now());
        assert!(!render_on(&m, &s, 34, 6).contains("Use this layout"));
        assert!(m.line_break_preview().is_none());
        assert_eq!(
            (m.pane, m.selected, s.scroll, s.detail_scroll),
            (Pane::Findings, 1, 0, detail_scroll)
        );
    }

    #[test]
    fn ass_line_break_on_a_collapsed_group_asks_to_select_a_file() {
        let mut m = sample();
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(110, 20), now());
        assert_eq!(
            send(&mut m, &mut s, Msg::Key(KeyCode::Char('l')), now()),
            []
        );
        let screen = render_on(&m, &s, 110, 20);
        assert!(
            screen.contains("Expand the group and select one file finding"),
            "{screen}"
        );
        assert!(!screen.contains("Use this layout"));
        assert!(m.line_break_preview().is_none());
    }

    #[test]
    fn nothing_on_the_screen_is_a_character_the_terminal_acts_on() {
        let mut m = sample();
        let evil = "\u{1b}]52;c;eA==\u{7}\u{9b}2J";
        for f in &mut m.run.findings {
            f.original.push_str(evil);
            f.reason.push_str(evil);
            f.style.push_str(evil);
        }
        m.status = Some(Status::Warned {
            first: evil.into(),
            more: 0,
        });
        let screen = render(&m, 110, 40);
        assert!(screen.contains("]52;c;eA=="), "{screen}");
        assert!(!screen.contains(|c: char| c.is_control() && c != '\n'));
    }

    #[test]
    fn the_title_marks_the_tab_you_are_on() {
        let mut m = sample();
        let mut s = Screen::default();
        // The cells of `name` on the top border: its modifier is what tells the tabs apart.
        let reversed = |m: &Review, s: &Screen, name: &str| {
            let mut term = Terminal::new(TestBackend::new(200, 20)).unwrap();
            term.draw(|f| view(m, s, f)).unwrap();
            let buf = term.backend().buffer().clone();
            let row: Vec<&str> = (0..buf.area.width).map(|x| buf[(x, 0)].symbol()).collect();
            let at = (0..row.len())
                .find(|&i| row[i..].concat().starts_with(name))
                .unwrap();
            buf[(u16::try_from(at).unwrap(), 0)]
                .modifier
                .contains(Modifier::REVERSED)
        };
        assert!(reversed(&m, &s, "findings"));
        assert!(!reversed(&m, &s, "files"));
        send(&mut m, &mut s, Msg::Key(KeyCode::Tab), now());
        assert!(!reversed(&m, &s, "findings"));
        assert!(reversed(&m, &s, "files"));
    }

    #[test]
    fn the_list_groups_repeats_and_counts_findings() {
        let m = sample();
        let screen = render(&m, 160, 20);
        // The top border: the tabs, and the view's name at the right.
        let top: String = screen.lines().next().unwrap().chars().take(80).collect();
        let rest = top
            .strip_prefix("┌ findings  files ")
            .and_then(|r| r.strip_suffix(" run 2026-10-17T04-39-18 ┐"))
            .unwrap_or_else(|| panic!("{top}"));
        assert!(rest.chars().all(|c| c == '─'), "{top}");
        // The bottom border: the counts and the filter, right-aligned.
        assert!(
            screen.contains("─ 4 pending · 0 accepted · 0 rejected · showing all ┘"),
            "{screen}"
        );
        assert!(
            screen.contains("▶ · ×3 0:02:45.06 trough → through  [OP en]"),
            "{screen}"
        );
        assert!(
            screen.contains("· E02 0:14:54.19 everyday. → every day.  [Dialogue]"),
            "{screen}"
        );
    }

    #[test]
    fn a_pane_too_narrow_for_the_bottom_line_drops_whole_parts() {
        let mut m = sample();
        // The pane is half the screen, the room two less. Filter all: the whole line is 51 wide
        // (an exact fit at 105, so no border before it). Without `showing all` it is 37 wide, and
        // with two counts it is 24.
        for (width, line) in [
            (105, "└ 4 pending · 0 accepted · 0 rejected · showing all ┘"), // room 51
            (104, "─ 4 pending · 0 accepted · 0 rejected ┘"),               // room 50
            (60, "─ 4 pending · 0 accepted ┘"),                             // room 28
        ] {
            let screen = render(&m, width, 20);
            assert!(screen.contains(line), "{width}: {screen}");
        }
        // Filter rejected: the whole line is 56 wide. Without the rejected count it is 43 wide,
        // with the pending count only 30, and with the filter alone 18.
        m.filter = Filter::Only(State::Rejected);
        for (width, line) in [
            (
                160,
                "─ 4 pending · 0 accepted · 0 rejected · showing rejected ┘",
            ), // room 78
            (100, "─ 4 pending · 0 accepted · showing rejected ┘"), // room 48
            (80, "─ 4 pending · showing rejected ┘"),               // room 38
            (60, "─ showing rejected ┘"),                           // room 28
        ] {
            let screen = render(&m, width, 20);
            assert!(screen.contains(line), "{width}: {screen}");
        }
    }

    #[test]
    fn a_timing_row_shows_its_track_and_its_members_fixes() {
        let mut m = subcheck_core::review::model::tests_support::with_timing();
        let mut s = Screen::default();
        let screen = render_on(&m, &s, 160, 20);
        assert!(
            screen.contains("· ×3 English Full  −1 frame ×2 · partial ×1"),
            "{screen}"
        );
        m.selected = 1;
        send(&mut m, &mut s, Msg::Key(KeyCode::Enter), now());
        let screen = render_on(&m, &s, 160, 20);
        assert!(screen.contains("    · E01 −1 frame"), "{screen}");
        assert!(screen.contains("    · E02 partial"), "{screen}");
    }

    #[test]
    fn the_detail_pane_shows_a_timing_rows_fixes_and_stretches() {
        let mut m = subcheck_core::review::model::tests_support::with_timing();
        let mut s = Screen::default();
        m.selected = 1;
        let screen = render_on(&m, &s, 160, 24);
        assert!(
            screen.contains("│E01 −1 frame · E02 partial · E03 −1 frame"),
            "{screen}"
        );
        assert!(
            screen.contains("│English Full [track 5 · sid 1]"),
            "{screen}"
        );
        assert!(screen.contains("│- 1 frame late"), "{screen}");
        assert!(screen.contains("│+ shift 1 frame earlier"), "{screen}");
        assert!(
            screen.contains("│why: cuts: 345 times, +1 in 5 of 9 windows"),
            "{screen}"
        );
        assert!(
            screen.contains("│1 frame late  0:00:01.00 – 0:23:22.00"),
            "{screen}"
        );
        assert!(
            screen.contains("│o opens 0:12:43.763 on the frame that shows the error"),
            "{screen}"
        );
        // E02, the partial one.
        send(&mut m, &mut s, Msg::Key(KeyCode::Enter), now());
        m.selected = 3;
        let screen = render_on(&m, &s, 160, 24);
        for line in [
            "│1 frame late  0:00:01.00 – 0:07:55.78",
            "│in sync       0:08:03.51 – 0:15:39.00",
            "│1 frame late  0:15:40.47 – 0:23:22.00",
            "│not shifted   0:21:40.00 – 0:21:42.00",
            "│(the line not shifted: its times point both ways)",
        ] {
            assert!(screen.contains(line), "{line}\n{screen}");
        }
    }

    #[test]
    fn the_detail_pane_shows_the_group_and_the_line() {
        let m = sample();
        let screen = render(&m, 160, 20);
        assert!(screen.contains("3 files: E01 E02 E03"), "{screen}");
        assert!(
            screen.contains("0:02:45.06  English Full [track 5 · sid 1]"),
            "{screen}"
        );
        assert!(
            screen.contains("- The beat gets trough to our mind"),
            "{screen}"
        );
        assert!(
            screen.contains("+ The beat gets through to our mind"),
            "{screen}"
        );
        assert!(
            screen.contains("why: misspelling of \"through\""),
            "{screen}"
        );
        assert!(screen.contains("state: pending"), "{screen}");
    }

    #[test]
    fn the_detail_pane_names_an_unnamed_track_by_its_language_bcp_47_first() {
        let mut m = sample();
        for file in &mut m.run.files {
            let track = &mut file.tracks[0];
            (track.name, track.language_bcp47) = (None, Some("ja".into()));
        }
        let screen = render(&m, 160, 20);
        assert!(
            screen.contains("0:02:45.06  (ja) [track 5 · sid 1]"),
            "{screen}"
        );
    }

    #[test]
    fn a_changed_file_and_a_status_show_on_the_last_line() {
        let mut m = sample();
        m.notes
            .insert(m.run.findings[0].file.clone(), FileNote::Changed);
        m.status = Some(Status::Failed {
            what: Failure::Save,
            error: "disk full".into(),
        });
        let screen = render(&m, 160, 20);
        assert!(screen.contains("⚠ file changed since scan"), "{screen}");
        let lines: Vec<&str> = screen.lines().collect();
        assert!(lines[19].starts_with("not saved: disk full"), "{screen}");
        assert!(lines[19].ends_with(" ? help"), "{screen}");
    }

    // While `v`'s view is read, the status line carries the spinner after its words, as it does
    // while a check waits; the failed read's words come without one.
    #[test]
    fn the_status_line_shows_a_spinner_while_a_view_switch_waits() {
        let mut m = sample();
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(160, 20), now());
        send(&mut m, &mut s, Msg::Key(KeyCode::Char('v')), now());
        let asked = m.switching.expect("v waits for the view's read");
        assert_eq!(screen::status(&m).as_deref(), Some("opening the view…"));
        assert_eq!(
            s.status_text(&m, Rect::new(0, 19, 160, 1)).as_deref(),
            Some("opening the view… ⠋")
        );
        let line = line_drawn(&m, &s);
        assert!(line.starts_with("opening the view… ⠋ "), "{line}");
        let failed = Input::Switched {
            asked,
            result: Err("disk I/O error".into()),
        };
        send(&mut m, &mut s, failed, now());
        let words = screen::status(&m).unwrap();
        assert!(words.starts_with("could not switch views"), "{words}");
        let line = line_drawn(&m, &s);
        assert!(line.starts_with(&format!("{words}  ")), "{line}");
        assert!(!line.contains(s.spinner()), "{line}");
    }

    // While `o`'s file check waits, the status line's words carry the spinner after them, turned a
    // step by each tick as the one after a job's count on the border is; with no words, the spinner
    // alone. Once the check answers, it goes.
    #[test]
    fn the_status_line_shows_a_spinner_while_a_check_waits() {
        let mut m = sample();
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(160, 20), now());
        send(&mut m, &mut s, Msg::Key(KeyCode::Char('o')), now());
        let moment = m.stamping.clone().expect("o waits for its file's check");
        let words = screen::status(&m).unwrap();
        assert!(words.starts_with("opening E01 at "), "{words}");
        let line = line_drawn(&m, &s);
        assert!(line.starts_with(&format!("{words} ⠋ ")), "{line}");
        assert!(line.ends_with(" ? help"), "{line}");
        send(&mut m, &mut s, Msg::Tick, now());
        let line = line_drawn(&m, &s);
        assert!(line.starts_with(&format!("{words} ⠙ ")), "{line}");
        let slow = Input::StillChecking {
            moment: moment.clone(),
        };
        send(&mut m, &mut s, slow, now());
        let line = line_drawn(&m, &s);
        assert!(
            line.starts_with("E01: the share isn't answering, still waiting ⠙ "),
            "{line}"
        );
        // A key ends the message; the wait goes on, and so does the spinner.
        send(&mut m, &mut s, Msg::Key(KeyCode::Char('j')), now());
        assert_eq!(screen::status(&m), None);
        let line = line_drawn(&m, &s);
        assert!(line.starts_with("⠙ "), "{line}");
        let answered = Input::Stamped {
            moment,
            stamp: None,
        };
        send(&mut m, &mut s, answered, now());
        let words = screen::status(&m).unwrap();
        let line = line_drawn(&m, &s);
        assert!(line.starts_with(&format!("{words}  ")), "{line}");
        assert!(!line.contains(s.spinner()), "{line}");
    }

    /// `sample()` on a 160 by 20 screen.
    fn on_screen() -> (Review, Screen) {
        let mut m = sample();
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(160, 20), now());
        (m, s)
    }

    /// The files view on a 160 by 20 screen, on E02.
    fn on_e02_in_files() -> (Review, Screen) {
        let (mut m, mut s) = on_screen();
        key_into_files(&mut m, &mut s);
        send(&mut m, &mut s, Msg::Key(KeyCode::Char('j')), now());
        assert_eq!(m.file_selected, 1);
        (m, s)
    }

    /// What `c`'s look for E02's run finds: the run that scanned it, and its backend.
    fn e02s_run_found() -> Input {
        Input::RunFound {
            path: path(2),
            found: Ok(("2026-10-17T04-39-18".into(), "claude".into())),
        }
    }

    /// The status line of `m` drawn on its 160 by 20 screen `s`.
    fn line_drawn(m: &Review, s: &Screen) -> String {
        let screen = render_on(m, s, 160, 20);
        screen.lines().nth(19).unwrap().to_string()
    }

    // Once the check answers, the loop draws before it runs the Open, which holds it until mpv has
    // opened the file: that frame keeps the spinner after the words, as the wait goes on.
    #[test]
    fn the_spinner_stays_in_the_frame_drawn_before_mpv_opens() {
        let (mut m, mut s) = on_screen();
        send(&mut m, &mut s, Msg::Key(KeyCode::Char('o')), now());
        let moment = m.stamping.clone().expect("o waits for its file's check");
        let checked = Input::Stamped {
            moment,
            stamp: Some((100, Timestamp::UNIX_EPOCH)),
        };
        let effects = send(&mut m, &mut s, checked, now());
        let opens = effects
            .iter()
            .filter(|e| matches!(e, Effect::Player(PlayerCommand::Open { .. })))
            .count();
        assert_eq!(opens, 1, "{effects:?}");
        let words = screen::status(&m).unwrap();
        assert!(words.starts_with("opening E01 at "), "{words}");
        let line = line_drawn(&m, &s);
        assert!(
            line.starts_with(&format!("{words} {} ", s.spinner())),
            "{line}"
        );
        let opened = Input::Opened(Ok(Opened { paused: true }));
        send(&mut m, &mut s, opened, now());
        let line = line_drawn(&m, &s);
        assert!(line.starts_with("opened in mpv, paused  "), "{line}");
        assert!(!line.contains(s.spinner()), "{line}");
    }

    // The loop draws before it runs a key's effects: for a key whose answer says what it did, that
    // frame keeps the line as it was, and the answer replaces it.
    #[test]
    fn each_action_with_its_answer_to_come_keeps_the_line_in_the_frame_before_it() {
        let acted = |m: &mut Review, s: &mut Screen, key: char| {
            m.status = Some(Status::Opened { paused: true });
            let effects = send(m, s, Msg::Key(KeyCode::Char(key)), now());
            assert!(!effects.is_empty(), "{key}");
            let line = line_drawn(m, s);
            assert!(line.starts_with("opened in mpv, paused  "), "{key}: {line}");
            effects
        };
        let answered = |m: &mut Review, s: &mut Screen, answer: Input, said: &str| {
            send(m, s, answer, now());
            assert_eq!(screen::status(m).as_deref(), Some(said));
        };
        for (key, said) in [('a', "accepted 3 findings"), ('r', "rejected 3 findings")] {
            let (mut m, mut s) = on_screen();
            let effects = acted(&mut m, &mut s, key);
            answered(&mut m, &mut s, taken(effects), said);
        }
        let (mut m, mut s) = on_screen();
        decide_as(&mut m, &[1, 2, 4], State::Accepted, None);
        let effects = acted(&mut m, &mut s, 'x');
        answered(&mut m, &mut s, taken(effects), "cleared 3 findings");
        let (mut m, mut s) = on_screen();
        let accepted = send(&mut m, &mut s, Msg::Key(KeyCode::Char('a')), now());
        send(&mut m, &mut s, taken(accepted), now());
        let effects = acted(&mut m, &mut s, 'u');
        let undone = "undone: 3 findings · E01, E02, E03";
        answered(&mut m, &mut s, taken(effects), undone);
        let (mut m, mut s) = on_screen();
        acted(&mut m, &mut s, 'O');
        answered(&mut m, &mut s, Input::Closed(Ok(())), "closed mpv");
        let (mut m, mut s) = on_e02_in_files();
        acted(&mut m, &mut s, 'c');
        let asked = "check E02 again with claude? y/n";
        answered(&mut m, &mut s, e02s_run_found(), asked);
    }

    // `y` sends the check, whose start comes later: the frame drawn as it goes out says the file is
    // checked again, and the scan's own line takes over once it starts.
    #[test]
    fn y_says_it_checks_again_in_the_frame_before_the_check_starts() {
        let (mut m, mut s) = on_e02_in_files();
        send(&mut m, &mut s, Msg::Key(KeyCode::Char('c')), now());
        send(&mut m, &mut s, e02s_run_found(), now());
        assert_eq!(
            screen::status(&m).as_deref(),
            Some("check E02 again with claude? y/n")
        );
        let effects = send(&mut m, &mut s, Msg::Key(KeyCode::Char('y')), now());
        let [Effect::Task(Task::Recheck { run, paths })] = &effects[..] else {
            panic!("expected one check: {effects:?}");
        };
        let line = line_drawn(&m, &s);
        assert!(line.starts_with("checking E02 again…  "), "{line}");
        let job = Job {
            run: run.clone(),
            resume: format!("subcheck scan --run {run} --force {}", path(2)),
        };
        let started = Input::Started {
            job: Ok(job),
            missing: vec![],
            paths: paths.clone(),
        };
        send(&mut m, &mut s, started, now());
        assert!(m.progress.line().is_some());
        assert_eq!(screen::status(&m), m.progress.line());
    }

    #[test]
    fn the_detail_pane_scrolls() {
        let m = sample();
        let s = Screen {
            detail_scroll: 2,
            ..Screen::default()
        };
        let screen = render_on(&m, &s, 160, 20);
        assert!(!screen.contains("3 files:"), "{screen}");
        assert!(
            screen.lines().nth(1).unwrap().contains("│state: pending"),
            "{screen}"
        );
    }

    #[test]
    fn the_wheel_reaches_the_end_of_a_wrapped_detail() {
        let mut m = sample();
        let mut s = Screen::default();
        // 8 lines leave the detail pane 5 rows of 28 columns, so its lines wrap.
        send(&mut m, &mut s, Msg::Resize(60, 8), now());
        for _ in 0..20 {
            send(
                &mut m,
                &mut s,
                Msg::Mouse(screen::Mouse::WheelDown, 40, 2),
                now(),
            );
        }
        let screen = render_on(&m, &s, 60, 8);
        // It stops with the last line on top.
        assert!(
            screen.lines().nth(1).unwrap().contains("│The line after."),
            "{screen}"
        );
    }

    #[test]
    fn a_wider_screen_scrolls_a_detail_back_from_past_its_end() {
        let mut m = sample();
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(60, 8), now());
        for _ in 0..20 {
            send(
                &mut m,
                &mut s,
                Msg::Mouse(screen::Mouse::WheelDown, 40, 2),
                now(),
            );
        }
        // Wider, the lines wrap less: the last one is on top again, not off the end.
        send(&mut m, &mut s, Msg::Resize(160, 8), now());
        let screen = render_on(&m, &s, 160, 8);
        assert!(
            screen.lines().nth(1).unwrap().contains("│The line after."),
            "{screen}"
        );
    }

    #[test]
    fn the_status_line_ends_with_the_help_hint() {
        let mut m = sample();
        m.status = Some(Status::Played(PlayState {
            paused: true,
            at_ms: 171_060,
        }));
        let screen = render(&m, 110, 20);
        let line = screen.lines().nth(19).unwrap();
        assert!(line.starts_with("⏸ 0:02:51.060 "), "{screen}");
        assert!(line.ends_with(" ? help"), "{screen}");
        // In the terminal's own colour, as the message is.
        let mut term = Terminal::new(TestBackend::new(110, 20)).unwrap();
        term.draw(|f| view(&m, &Screen::default(), f)).unwrap();
        assert_eq!(term.backend().buffer()[(104, 19)].fg, Color::Reset);
        // A message that fits stops a column short of it.
        m.status = Some(warned("x".repeat(103)));
        let screen = render(&m, 110, 20);
        assert_eq!(
            screen.lines().nth(19).unwrap(),
            format!("{} ? help", "x".repeat(103))
        );
        // One too long for that takes the whole line.
        m.status = Some(warned(format!("{}y", "x".repeat(109))));
        let screen = render(&m, 110, 20);
        assert_eq!(
            screen.lines().nth(19).unwrap(),
            format!("{}y", "x".repeat(109))
        );
    }

    #[test]
    fn the_top_border_names_the_view_while_no_scan_runs() {
        let mut m = sample();
        m.run.of_paths = true;
        m.run.paths = vec!["/m/K-On!".into()];
        let screen = render(&m, 160, 20);
        assert!(screen.contains("─ K-On! ┐"), "{screen}");
        m.run.paths.push("/m/Other".into());
        let screen = render(&m, 160, 20);
        assert!(screen.contains("─ K-On! +1 ┐"), "{screen}");
        // Too narrow for the tabs, a column of border and the name: 50 columns leave 23 inside the
        // list pane's corners, and ` findings  files ` and ` K-On! +1 ` take 17 and 10.
        let screen = render(&m, 50, 20);
        let top: String = screen.lines().next().unwrap().chars().take(25).collect();
        assert!(top.starts_with("┌ findings  files ─"), "{top}");
        assert!(!top.contains("K-On"), "{top}");
    }

    #[test]
    fn the_files_view_shows_each_files_stage_and_the_selected_ones_log() {
        use subcheck_core::review::model::tests_support::path;
        use subcheck_core::scan::Event;
        let mut m = sample();
        let mut s = Screen::default();
        let queued = vec![path(3).into(), path(4).into()];
        send(&mut m, &mut s, Input::Scan(Event::Queued(queued)), now());
        send(
            &mut m,
            &mut s,
            Input::Scan(Event::Reading(path(4).into())),
            now(),
        );
        let done = Event::Finished {
            path: path(3).into(),
            error: None,
            findings: 1,
            lines: vec!["[1/2] K-On! - E03 - Episode.mkv: 400 lines, 1 findings".into()],
        };
        send(&mut m, &mut s, Input::Scan(done), now());
        // A tick turns the spinner a step: the title and a stage under way draw the screen's frame.
        send(&mut m, &mut s, Msg::Tick, now());
        // The scan's progress at the right of the top border, the counts on the bottom one.
        let screen = render_on(&m, &s, 160, 20);
        assert!(screen.contains("┌ findings  files ─"), "{screen}");
        assert!(screen.contains("─ scanning 1/2 ⠙ ┐"), "{screen}");
        assert!(screen.contains(" · showing all ┘"), "{screen}");
        // On a narrow pane the progress leaves the border rather than overwrite the tabs: at 60
        // columns the pane is 30 wide, 28 inside its corners; the tabs take 17, the progress 16.
        let screen = render_on(&m, &s, 60, 20);
        let top: String = screen.lines().next().unwrap().chars().take(30).collect();
        assert!(top.starts_with("┌ findings  files "), "{top}");
        assert!(!top.contains("scanning"), "{top}");
        send(&mut m, &mut s, Msg::Key(KeyCode::Tab), now());
        m.file_selected = 2;
        let screen = render_on(&m, &s, 160, 20);
        assert!(screen.contains("┌ findings  files ─"), "{screen}");
        assert!(screen.contains("─ scanning 1/2 ⠙ ┐"), "{screen}");
        assert!(screen.contains("─ 4 files ┘"), "{screen}");
        assert!(screen.contains("E01  ✓ 400 lines · 1 finding"), "{screen}");
        assert!(screen.contains("E03  ✓ 1 finding"), "{screen}");
        assert!(screen.contains("E04  ⠙ reading"), "{screen}");
        assert!(
            screen.contains("│[1/2] K-On! - E03 - Episode.mkv: 400 lines, 1 findings"),
            "{screen}"
        );
        assert!(screen.contains("scan 1/2 · 1 finding"), "{screen}");
        // Once the scan ends, the view's name takes the progress's place.
        send(
            &mut m,
            &mut s,
            Input::ScanEnded(subcheck_core::review::jobs::JobEnd::Done(
                subcheck_core::scan::Summary::default(),
            )),
            now(),
        );
        let screen = render_on(&m, &s, 160, 20);
        let top: String = screen.lines().next().unwrap().chars().take(80).collect();
        let rest = top
            .strip_prefix("┌ findings  files ")
            .and_then(|r| r.strip_suffix(" run 2026-10-17T04-39-18 ┐"))
            .unwrap_or_else(|| panic!("{top}"));
        assert!(rest.chars().all(|c| c == '─'), "{top}");
        assert!(screen.contains("─ 4 files ┘"), "{screen}");
    }

    #[test]
    fn the_detail_pane_spins_beside_the_selected_files_stage_under_way() {
        use subcheck_core::review::model::tests_support::path;
        use subcheck_core::scan::Event;
        let mut m = sample();
        let mut s = Screen::default();
        send(
            &mut m,
            &mut s,
            Input::Scan(Event::Queued(vec![path(4).into()])),
            now(),
        );
        send(
            &mut m,
            &mut s,
            Input::Scan(Event::Reading(path(4).into())),
            now(),
        );
        send(&mut m, &mut s, Msg::Key(KeyCode::Tab), now());
        m.file_selected = 3;
        let before = render_on(&m, &s, 160, 20);
        assert!(before.contains("│⠋ reading"), "{before}");
        // A tick turns the spinner a step: the detail pane draws the screen's frame beside the
        // selected file's stage, as its line in the list does, so a fixed frame fails one assert.
        send(&mut m, &mut s, Msg::Tick, now());
        let screen = render_on(&m, &s, 160, 20);
        assert!(screen.contains("E04  ⠙ reading"), "{screen}");
        assert!(screen.contains("│⠙ reading"), "{screen}");
    }

    #[test]
    fn a_file_being_checked_again_spins_on_its_findings_and_says_where_the_check_is() {
        use subcheck_core::review::model::tests_support::path;
        use subcheck_core::scan::Event;
        let mut m = sample();
        let mut s = Screen::default();
        // E02 checked again: the lyric's row (E01, E02, E03) and E02's snacks row spin.
        send(
            &mut m,
            &mut s,
            Input::Scan(Event::Queued(vec![path(2).into()])),
            now(),
        );
        let asking = Event::Asking {
            path: path(2).into(),
            answered: 1,
            chunks: 3,
        };
        send(&mut m, &mut s, Input::Scan(asking), now());
        // A tick turns the spinner a step: the rows being checked draw the screen's frame.
        send(&mut m, &mut s, Msg::Tick, now());
        let screen = render_on(&m, &s, 160, 20);
        assert!(
            screen.contains("· ×3⠙ 0:02:45.06 trough → through  [OP en]"),
            "{screen}"
        );
        assert!(
            screen.contains("· E02⠙ 0:14:54.19 everyday. → every day.  [Dialogue]"),
            "{screen}"
        );
        // The lyric's row shows E01 in the detail pane, which is not being checked.
        assert!(!screen.contains("checking again"), "{screen}");
        m.selected = 1;
        let screen = render_on(&m, &s, 160, 20);
        assert!(screen.contains("checking again: LLM 1/3"), "{screen}");
        let done = Event::Finished {
            path: path(2).into(),
            error: None,
            findings: 2,
            lines: vec![],
        };
        send(&mut m, &mut s, Input::Scan(done), now());
        // The scan has not ended, so the title still spins: the rows no longer do.
        let screen = render_on(&m, &s, 160, 20);
        assert!(!screen.contains("E02⠙"), "{screen}");
        assert!(!screen.contains("×3⠙"), "{screen}");
        assert!(!screen.contains("checking again"), "{screen}");
    }

    #[test]
    fn an_empty_list_while_scanning_says_findings_are_coming() {
        let mut m = Review::new(
            subcheck_core::store::Run {
                name: "r".into(),
                ..subcheck_core::store::Run::default()
            },
            std::collections::HashMap::new(),
        );
        let mut s = Screen::default();
        let queued = vec![subcheck_core::review::model::tests_support::path(1).into()];
        send(
            &mut m,
            &mut s,
            Input::Scan(subcheck_core::scan::Event::Queued(queued)),
            now(),
        );
        let screen = render_on(&m, &s, 120, 12);
        assert!(
            screen.contains("No findings yet · Tab shows the files"),
            "{screen}"
        );
    }

    #[test]
    fn question_mark_shows_the_keys_in_a_box_over_the_panes() {
        let m = sample();
        let s = Screen {
            help: true,
            ..Screen::default()
        };
        let screen = render_on(&m, &s, 120, 24);
        for text in [
            "┌ keys ",
            "decide",
            "a  accept",
            "x  clear: to pending",
            "c  check again (files)",
            "l  Keep the line break…",
            "g G Home End  top, bottom",
            "PgUp PgDn     page",
            "⏎             expand, to findings",
            "Tab           findings, files",
            "o      open the finding",
            "Space  pause; no video: play",
            "F      toggle following",
            "[ ]    a frame back, forward",
            "O      close mpv",
            "decide, quit",
            "q  quit; Ctrl+C, Ctrl+D",
            "└ q quits · any other key closes this ",
        ] {
            assert!(screen.contains(text), "{text}\n{screen}");
        }
        // The first three groups side by side on 120 columns: one heading line holds them all.
        assert!(
            screen
                .lines()
                .any(|l| l.contains("decide") && l.contains("move") && l.contains("mpv")),
            "{screen}"
        );
        // On 70 the last two groups go under the first two, and the whole box shows on 24 rows: its
        // last row of keys, the blank row under it, then the way out.
        let screen = render_on(&m, &s, 70, 24);
        let heading = |name: &str| screen.lines().position(|l| l.contains(name)).unwrap();
        assert_eq!(heading("decide"), heading("move"), "{screen}");
        assert!(heading("mpv") > heading("decide"), "{screen}");
        let lines: Vec<&str> = screen.lines().collect();
        let last = lines
            .iter()
            .position(|l| l.contains("[ ]    a frame back, forward"))
            .unwrap_or_else(|| panic!("{screen}"));
        assert!(
            lines.get(last + 2).is_some_and(|l| l.contains("└ q quits")),
            "{screen}"
        );
        // Too short for every key, it still says how to leave.
        let screen = render_on(&m, &s, 50, 20);
        assert!(
            screen.contains("q quits · any other key closes"),
            "{screen}"
        );
    }

    #[test]
    fn the_keys_box_shows_what_the_llm_calls_cost_on_24_rows_70_and_80_columns_wide() {
        let m = with_cost();
        let s = Screen {
            help: true,
            ..Screen::default()
        };
        // The box's own line, not the status line's, which says the cost too as review opens.
        for width in [70, 80] {
            let screen = render_on(&m, &s, width, 24);
            assert!(
                screen.contains("│ 1 call · 1.23M in / 31.2k out tokens · $3.21 at API prices"),
                "{width}\n{screen}"
            );
        }
    }

    #[test]
    fn the_keys_box_keeps_its_groups_side_by_side_at_64_96_and_131_columns() {
        let m = with_cost();
        let s = Screen {
            help: true,
            ..Screen::default()
        };
        // Where these groups first share the box's first band today, so that a row grown by a
        // column puts a group under them and fails this; on a screen tall enough for the box there,
        // the cost shows, inside the box.
        let cases: [(u16, u16, &[&str]); 3] = [
            (64, 40, &["decide", "move"]),
            (96, 24, &["decide", "move", "mpv"]),
            (131, 24, &["decide", "move", "mpv", "apply"]),
        ];
        for (width, height, together) in cases {
            let screen = render_on(&m, &s, width, height);
            assert!(
                screen
                    .lines()
                    .any(|l| together.iter().all(|group| l.contains(group))),
                "{width}x{height}\n{screen}"
            );
            assert!(
                screen.contains("│ 1 call · 1.23M in / 31.2k out tokens · $3.21 at API prices"),
                "{width}x{height}\n{screen}"
            );
        }
    }

    #[test]
    fn the_way_out_of_the_keys_box_has_a_blank_row_above_it() {
        let m = with_cost();
        let s = Screen {
            help: true,
            ..Screen::default()
        };
        // The row above the bottom border, inside the box's corners.
        let above_the_way_out = |screen: &str| {
            let lines: Vec<Vec<char>> = screen.lines().map(|l| l.chars().collect()).collect();
            let at = lines
                .iter()
                .position(|l| String::from_iter(l).contains("└ q quits"))
                .expect("the way out shows");
            let left = lines[at].iter().position(|&c| c == '└').unwrap();
            let right = left + lines[at][left..].iter().position(|&c| c == '┘').unwrap();
            String::from_iter(&lines[at - 1][left..=right])
        };
        let screen = render_on(&m, &s, 120, 24);
        let row = above_the_way_out(&screen);
        assert!(
            row.starts_with('│') && row.ends_with('│') && row.trim_matches('│').trim().is_empty(),
            "{row:?}\n{screen}"
        );
        // A row short of the whole box, the blank row is what goes: the cost still shows.
        let screen = render_on(&m, &s, 120, 20);
        assert!(
            above_the_way_out(&screen).contains("$3.21 at API prices"),
            "{screen}"
        );
    }

    fn with_cost() -> Review {
        let mut m = sample();
        m.run.spent.add(Some(&subcheck_core::llm::Usage {
            input_tokens: 1_234_567,
            output_tokens: 31_234,
            cost_usd: Some(3.21),
            ..subcheck_core::llm::Usage::default()
        }));
        m
    }

    #[test]
    fn review_opens_with_what_the_llm_calls_cost_beside_the_help_button() {
        let mut m = with_cost();
        let mut s = Screen::default();
        let last = |m: &Review, s: &Screen, width| {
            render_on(m, s, width, 20)
                .lines()
                .nth(19)
                .unwrap()
                .to_string()
        };
        let full = "LLM: 1 call · 1.23M in / 31.2k out tokens · $3.21 at API prices";
        let line = last(&m, &s, 80);
        assert!(
            line.starts_with(full) && line.ends_with(" ? help"),
            "{line}"
        );
        // Narrower, the tokens go, then the calls: the price stays, and so does `? help`.
        let line = last(&m, &s, 60);
        assert!(
            line.starts_with("LLM: 1 call · $3.21 at API prices ") && line.ends_with(" ? help"),
            "{line}"
        );
        let line = last(&m, &s, 35);
        assert!(
            line.starts_with("LLM: $3.21 at API prices ") && line.ends_with(" ? help"),
            "{line}"
        );
        // Too narrow for even that beside the button: the price, and the button gives way.
        assert_eq!(last(&m, &s, 20), "LLM: $3.21 at API pr");
        // A message of its own takes the line.
        m.status = Some(warned(
            "warning: /m/locked: skipped: Permission denied".into(),
        ));
        assert!(
            last(&m, &s, 80).starts_with("warning: /m/locked"),
            "{}",
            last(&m, &s, 80)
        );
        // Gone after the first key, whatever the width after.
        m.status = None;
        send(&mut m, &mut s, Msg::Key(KeyCode::Char('j')), now());
        send(&mut m, &mut s, Msg::Resize(80, 20), now());
        assert_eq!(last(&m, &s, 80).trim_start(), "? help");
    }

    #[test]
    fn any_click_or_wheel_ends_the_cost_line_as_a_key_does() {
        use screen::Mouse::{Click, WheelDown};
        // A row of the list, the wheel over the detail pane, an empty part of the status line,
        // and a click with the box of keys open.
        for (kind, x, y, help) in [
            (Click, 5, 2, false),
            (WheelDown, 70, 5, false),
            (Click, 30, 19, false),
            (Click, 30, 5, true),
        ] {
            let mut m = with_cost();
            let mut s = Screen::default();
            send(&mut m, &mut s, Msg::Resize(80, 20), now());
            s.help = help;
            let status = layout::panes(s.area).status;
            assert!(s.status_text(&m, status).is_some());
            send(&mut m, &mut s, Msg::Mouse(kind, x, y), now());
            assert_eq!(s.status_text(&m, status), None, "{kind:?} at {x},{y}");
        }
    }

    #[test]
    fn a_key_with_the_box_of_keys_open_ends_the_cost_line_too() {
        let mut m = with_cost();
        let mut s = Screen {
            help: true,
            ..Screen::default()
        };
        send(&mut m, &mut s, Msg::Key(KeyCode::Esc), now());
        assert!(!s.help);
        assert!(!s.show_cost);
        // Ctrl+U, which comes as its own message.
        let mut m = with_cost();
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::KillLine, now());
        assert!(!s.show_cost);
    }

    #[test]
    fn a_click_lands_on_the_status_line_as_it_was_drawn() {
        // 20 columns: the cost line leaves no room for `? help`, so a click where it would be
        // presses nothing, and only ends the cost line.
        let mut m = with_cost();
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(20, 20), now());
        send(
            &mut m,
            &mut s,
            Msg::Mouse(screen::Mouse::Click, 17, 19),
            now(),
        );
        assert!(!s.help);
        assert!(!s.show_cost);
    }

    #[test]
    fn the_help_button_is_clickable_beside_the_cost_on_a_narrow_screen() {
        let mut m = with_cost();
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(60, 20), now());
        send(
            &mut m,
            &mut s,
            Msg::Mouse(screen::Mouse::Click, 57, 19),
            now(),
        );
        assert!(s.help);
    }

    #[test]
    fn the_keys_box_ends_with_what_the_runs_llm_calls_cost() {
        let mut m = sample();
        let s = Screen {
            help: true,
            ..Screen::default()
        };
        // None recorded: nothing is said of them.
        let screen = render_on(&m, &s, 120, 30);
        assert!(!screen.contains("LLM"), "{screen}");
        m.run.spent.add(Some(&subcheck_core::llm::Usage {
            input_tokens: 1_234_567,
            output_tokens: 31_234,
            cost_usd: Some(3.21),
            ..subcheck_core::llm::Usage::default()
        }));
        let screen = render_on(&m, &s, 120, 30);
        let lines: Vec<&str> = screen.lines().collect();
        let at = lines
            .iter()
            .position(|l| l.contains("1 call · 1.23M in / 31.2k out tokens · $3.21 at API prices"))
            .unwrap_or_else(|| panic!("{screen}"));
        // Under the last row of keys: a blank line, a heading, then the costs.
        let last_key = lines
            .iter()
            .position(|l| l.contains("s    skip/include flagged cue"));
        assert_eq!(last_key, Some(at - 3), "{screen}");
        assert!(lines[at - 1].contains("│ LLM "), "{screen}");
        // Too narrow for one line, it wraps between the parts.
        // (Taller: at this width the box is too tall for 30 lines.)
        let screen = render_on(&m, &s, 50, 40);
        assert!(
            screen.contains("│ 1 call · 1.23M in / 31.2k out tokens "),
            "{screen}"
        );
        assert!(screen.contains("│ $3.21 at API prices "), "{screen}");
    }

    #[test]
    fn the_list_stays_put_while_the_selection_moves_inside_it() {
        let mut m = subcheck_core::review::model::tests_support::many(12);
        let mut s = Screen::default();
        // 10 lines: 1 for the footer and 2 for the border leave 7 rows.
        send(&mut m, &mut s, Msg::Resize(110, 10), now());
        for _ in 0..8 {
            send(&mut m, &mut s, Msg::Key(KeyCode::Char('j')), now());
        }
        for _ in 0..2 {
            send(&mut m, &mut s, Msg::Key(KeyCode::Char('k')), now());
        }
        assert_eq!((m.selected, s.scroll), (6, 2));
        let screen = render_on(&m, &s, 110, 10);
        let lines: Vec<&str> = screen.lines().collect();
        // Entries 2 to 8 show, E03 to E09, and the selection is on E07 inside them.
        assert!(lines[1].contains("E03 "), "{screen}");
        assert!(lines[5].contains("▶ · E07 "), "{screen}");
        assert!(lines[7].contains("E09 "), "{screen}");
    }

    #[test]
    fn a_taller_screen_shows_the_entries_above_instead_of_blank_rows() {
        let mut m = subcheck_core::review::model::tests_support::many(12);
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(110, 10), now());
        send(&mut m, &mut s, Msg::Key(KeyCode::End), now());
        assert_eq!(s.scroll, 5);
        // 20 lines leave 17 rows: all 12 entries fit, from the top.
        send(&mut m, &mut s, Msg::Resize(110, 20), now());
        assert_eq!(s.scroll, 0);
        let screen = render_on(&m, &s, 110, 20);
        let lines: Vec<&str> = screen.lines().collect();
        assert!(lines[1].contains("E01 "), "{screen}");
        assert!(lines[12].contains("▶ · E12 "), "{screen}");
    }

    /// The findings pane as it was drawn before only its window was: a line made of every entry,
    /// and ratatui's list left to show them from the scroll offset.
    fn whole_list_pane(m: &Review, s: &Screen, f: &mut Frame) {
        let area = layout::panes(f.area()).list;
        let block = pane_block(m, s.spinner(), Pane::Findings, area);
        let block = block
            .clone()
            .title_bottom(counts_line(m, block.inner(area).width));
        let checked = m.progress.checked();
        let items: Vec<ListItem> = m
            .entries()
            .iter()
            .map(|&e| ListItem::new(entry_line(m, e, s.spinner(), &checked)))
            .collect();
        let list = List::new(items)
            .block(block)
            .highlight_symbol("▶ ")
            .highlight_style(Style::default().add_modifier(Modifier::REVERSED));
        let mut state = ListState::default()
            .with_selected(Some(m.selected))
            .with_offset(s.list_scroll(m, f.area()));
        f.render_stateful_widget(list, area, &mut state);
    }

    /// The findings pane of a screen of `width` by `height`, cell by cell with its colours, drawn
    /// by `draw`.
    fn list_cells(
        width: u16,
        height: u16,
        draw: impl FnOnce(&mut Frame),
    ) -> Vec<ratatui::buffer::Cell> {
        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        term.draw(draw).unwrap();
        let buf = term.backend().buffer();
        let list = layout::panes(buf.area).list;
        list.positions().map(|at| buf[at].clone()).collect()
    }

    #[test]
    fn the_list_draws_its_window_as_it_drew_every_entry() {
        #[track_caller]
        fn same(m: &Review, s: &Screen, width: u16, height: u16) {
            let window = list_cells(width, height, |f| view(m, s, f));
            let whole = list_cells(width, height, |f| whole_list_pane(m, s, f));
            assert!(
                window == whole,
                "selected {} from {} on {width}x{height}:\n{}",
                m.selected,
                s.scroll,
                render_on(m, s, width, height)
            );
        }
        let mut m = subcheck_core::review::model::tests_support::many(60);
        let mut s = Screen::default();
        // 10 lines: 1 for the footer and 2 for the border leave 7 rows of the 60.
        send(&mut m, &mut s, Msg::Resize(110, 10), now());
        same(&m, &s, 110, 10);
        // Some rows coloured by a decision, in and out of the window, so that each filter leaves
        // a list of its own length.
        let accepted: Vec<u64> = (1..=60).filter(|id| id % 3 == 0).collect();
        let rejected: Vec<u64> = (1..=60).filter(|id| id % 7 == 1).collect();
        decide_as(&mut m, &accepted, State::Accepted, None);
        decide_as(&mut m, &rejected, State::Rejected, None);
        same(&m, &s, 110, 10);
        // Down past the window's end, a page at a time and to the list's end, and back up; then
        // through the filters, which shorten the list under the window.
        let keys = [
            [KeyCode::Char('j'); 9].as_slice(),
            &[KeyCode::PageDown, KeyCode::PageDown, KeyCode::Char('k')],
            &[KeyCode::End, KeyCode::Char('j'), KeyCode::Char('k')],
            &[KeyCode::PageUp, KeyCode::Char('f'), KeyCode::End],
            &[KeyCode::Char('f'), KeyCode::End, KeyCode::Char('f')],
            &[KeyCode::Home, KeyCode::Char('k'), KeyCode::Char('f')],
        ]
        .concat();
        for key in keys {
            send(&mut m, &mut s, Msg::Key(key), now());
            same(&m, &s, 110, 10);
        }
        // A screen the list was not scrolled for: taller, with rows left over under the last
        // entry, then with no row at all, and one whose rows end in the middle of the list.
        send(&mut m, &mut s, Msg::Key(KeyCode::End), now());
        for height in [80, 3, 2, 30] {
            same(&m, &s, 110, height);
        }
        // An offset past the list's end, as a filter that emptied most of it would leave one.
        s.scroll = 500;
        same(&m, &s, 110, 10);
    }

    #[test]
    fn the_window_is_the_rows_from_the_scroll_offset_and_ends_with_the_list() {
        assert_eq!(shown_window(5000, 0, 7), 0..7);
        assert_eq!(shown_window(5000, 4990, 7), 4990..4997);
        assert_eq!(shown_window(5000, 4996, 7), 4996..5000, "the list ends");
        assert_eq!(shown_window(3, 0, 7), 0..3, "fewer entries than rows");
        assert_eq!(shown_window(3, 9, 7), 3..3, "an offset past the end");
        assert_eq!(shown_window(5000, 12, 0), 12..12, "no rows");
        assert_eq!(shown_window(0, 0, 7), 0..0, "an empty list");
    }

    #[test]
    fn a_partly_decided_group_shows_what_its_keys_act_on() {
        let mut m = sample();
        m.filter = Filter::Only(State::Pending);
        m.run.decisions.insert(
            1,
            subcheck_core::store::Decision {
                finding: 1,
                state: State::Rejected,
                edited: None,
                layout: None,
                at: jiff::Timestamp::UNIX_EPOCH,
                retime_skipped: Vec::new(),
            },
        );
        let screen = render(&m, 160, 20);
        assert!(
            screen.contains("▶ · ×2/3 0:02:45.06 trough → through  [OP en]"),
            "{screen}"
        );
        assert!(
            screen.contains("2 files: E02 E03 (+1 hidden by the filter)"),
            "{screen}"
        );
    }

    /// The colour of the list line holding `text`, on a 160×20 screen.
    fn colour_of(m: &Review, text: &str) -> Color {
        let mut term = Terminal::new(TestBackend::new(160, 20)).unwrap();
        term.draw(|f| view(m, &Screen::default(), f)).unwrap();
        let screen = render(m, 160, 20);
        let y = screen.lines().position(|l| l.contains(text)).expect(text);
        let line = screen.lines().nth(y).unwrap();
        let x = line[..line.find(text).unwrap()].chars().count();
        term.backend().buffer()[(u16::try_from(x).unwrap(), u16::try_from(y).unwrap())].fg
    }

    #[test]
    fn decided_rows_stay_in_the_list_coloured_by_their_state() {
        let mut m = sample();
        let decide = |m: &mut Review, id, state| {
            m.run.decisions.insert(
                id,
                subcheck_core::store::Decision {
                    finding: id,
                    state,
                    edited: None,
                    layout: None,
                    at: jiff::Timestamp::UNIX_EPOCH,
                    retime_skipped: Vec::new(),
                },
            );
        };
        assert_eq!(colour_of(&m, "everyday."), Color::Reset, "pending");
        decide(&mut m, 3, State::Rejected);
        assert_eq!(colour_of(&m, "everyday."), Color::Red);
        // Partly decided, partly pending: still to do, so not yellow.
        decide(&mut m, 1, State::Accepted);
        assert_eq!(colour_of(&m, "×3 0:02:45.06"), Color::Reset);
        for id in [1, 2, 4] {
            decide(&mut m, id, State::Accepted);
        }
        // The selected row too: its highlight reverses the colour.
        assert_eq!(colour_of(&m, "×3 0:02:45.06"), Color::Green);
        decide(&mut m, 2, State::Rejected);
        assert_eq!(colour_of(&m, "×3 0:02:45.06"), Color::Yellow, "mixed");
        // Each member in its own colour.
        m.expanded.insert(0);
        assert_eq!(colour_of(&m, "E01 0:02:45.06"), Color::Green);
        assert_eq!(colour_of(&m, "E02 0:02:45.06"), Color::Red);
    }

    #[test]
    fn a_long_edit_scrolls_to_keep_the_cursor_in_view() {
        let m = sample();
        let s = Screen {
            editor: Some(Editor {
                text: "0123456789".repeat(4),
                cursor: 40,
            }),
            ..Screen::default()
        };
        let mut term = Terminal::new(TestBackend::new(30, 10)).unwrap();
        term.draw(|f| view(&m, &s, f)).unwrap();
        // The status line is the last, y 9; 30 columns leave no room for the editor's buttons.
        let status: String = (0..30)
            .map(|x| term.backend().buffer()[(x, 9)].symbol().to_string())
            .collect();
        // The 9-column prompt leaves 21: the text's last 20 characters, then the cursor.
        assert_eq!(status, "wording: 01234567890123456789 ");
        assert_eq!(term.get_cursor_position().unwrap(), Position::new(29, 9));
    }

    #[test]
    fn the_editors_buttons_show_on_a_60_column_screen() {
        let m = sample();
        let s = Screen {
            editor: Some(Editor {
                text: "abc".into(),
                cursor: 3,
            }),
            ..Screen::default()
        };
        let screen = render_on(&m, &s, 60, 20);
        let line = screen.lines().nth(19).unwrap();
        assert!(line.starts_with("wording: abc "), "{screen}");
        assert!(line.ends_with(" ⏎ accept · Esc cancel"), "{screen}");
    }

    #[test]
    fn an_empty_filter_says_how_to_see_the_rest() {
        let mut m = sample();
        m.filter = Filter::Only(State::Rejected);
        let screen = render(&m, 160, 20);
        assert!(
            screen.contains("Nothing rejected · f shows the others"),
            "{screen}"
        );
    }

    #[test]
    fn the_quit_question_shows_over_the_editor() {
        use subcheck_core::review::model::tests_support::path;
        let mut m = sample();
        let mut s = Screen::default();
        let queued = vec![path(4).into(), path(5).into()];
        send(
            &mut m,
            &mut s,
            Input::Scan(subcheck_core::scan::Event::Queued(queued)),
            now(),
        );
        m.selected = 1;
        send(&mut m, &mut s, Msg::Key(KeyCode::Char('e')), now());
        // Ctrl+C mid-edit: the next key answers the question, so it shows, as it does outside
        // the editor.
        send(&mut m, &mut s, Msg::Interrupt, now());
        let screen = render_on(&m, &s, 160, 20);
        let line = screen.lines().nth(19).unwrap();
        assert!(
            line.starts_with("scan is on 0/2 — stop it and quit? y/n "),
            "{screen}"
        );
        assert!(line.ends_with(" ? help"), "{screen}");
        // `n` lets it go, and the edit is as it was.
        send(&mut m, &mut s, Msg::Key(KeyCode::Char('n')), now());
        let screen = render_on(&m, &s, 160, 20);
        let line = screen.lines().nth(19).unwrap();
        assert!(
            line.starts_with("wording: Let's have snacks together every day. "),
            "{screen}"
        );
        assert!(line.ends_with(" ⏎ accept · Esc cancel"), "{screen}");
    }

    #[test]
    fn the_editor_takes_the_status_line_with_its_buttons() {
        let m = sample();
        let s = Screen {
            editor: Some(Editor {
                text: "abc".into(),
                cursor: 1,
            }),
            ..Screen::default()
        };
        let mut term = Terminal::new(TestBackend::new(160, 20)).unwrap();
        term.draw(|f| view(&m, &s, f)).unwrap();
        let pos = term.get_cursor_position().unwrap();
        // The prompt is 9 characters, then one character of text before the cursor.
        assert_eq!((pos.x, pos.y), (10, 19));
        let screen = render_on(&m, &s, 160, 20);
        let line = screen.lines().nth(19).unwrap();
        assert!(line.starts_with("wording: abc "), "{screen}");
        assert!(line.ends_with(" ⏎ accept · Esc cancel"), "{screen}");
    }

    /// The detail pane's lines, as text.
    fn detail_text(m: &Review) -> Vec<String> {
        detail_lines(m, '⠋')
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    // Each line a line finding's detail can have, at once: a row of three that the filter shows
    // one of, on a line of two occurrences, in a file changed since its scan, being checked again,
    // scanned from a partial copy, reworded by the user, and left by hand by apply.
    #[test]
    fn a_line_findings_detail_says_all_it_has_line_for_line() {
        use subcheck_core::mkv::Truncated;
        use subcheck_core::review::update::tests_support::decide_as;
        use subcheck_core::scan;
        use subcheck_core::text::Occurrence;
        let mut m = sample();
        m.run.findings[0].occurrences.push(Occurrence {
            track: 6,
            start_ms: 170_000,
            end_ms: 172_000,
        });
        m.notes.insert(path(1), FileNote::Changed);
        m.progress.start("r", "subcheck scan --run r".into(), false);
        m.progress
            .scan_event(&scan::Event::Queued(vec![path(1).into()]));
        m.progress.scan_event(&scan::Event::Asking {
            path: path(1).into(),
            answered: 1,
            chunks: 3,
        });
        m.run.files[0].truncated = Some(Truncated {
            declared_end: 2000,
            file_size: 1000,
        });
        decide_as(
            &mut m,
            &[1],
            State::Accepted,
            Some("The beat gets thru to our mind"),
        );
        m.marks.insert(1, Mark::ByHand("a karaoke row".into()));
        m.filter = Filter::Only(State::Accepted);
        m.selected = 0;
        assert_eq!(
            detail_text(&m),
            [
                "1 files: E01 (+2 hidden by the filter)",
                "0:02:45.06  English Full [track 5 · sid 1]  (+1 more)",
                "⚠ file changed since scan",
                "⚠ checking again: LLM 1/3",
                concat!(
                    "⚠ scanned a partial copy: ",
                    "file has 1000 of the 2000 bytes its Segment declares (50.0%)"
                ),
                "state: accepted (your wording) · by hand",
                "⚠ left for a fix by hand: a karaoke row",
                "",
                "- The beat gets trough to our mind",
                "+ The beat gets thru to our mind",
                "why: misspelling of \"through\"",
                "",
                "The line before.",
                "The beat gets trough to our mind",
                "The line after.",
            ]
        );
    }

    // A member of an expanded row: no group line; its file gone from disk, its fix in it.
    #[test]
    fn a_members_detail_says_its_file_is_missing_and_its_fix_applied_line_for_line() {
        let mut m = sample();
        m.expanded.insert(0);
        m.selected = 2;
        m.notes.insert(path(2), FileNote::Missing);
        m.run.applied.insert(2);
        assert_eq!(
            detail_text(&m),
            [
                "0:02:45.06  English Full [track 5 · sid 1]",
                "⚠ file missing",
                "state: pending · applied",
                "",
                "- The beat gets trough to our mind",
                "+ The beat gets through to our mind",
                "why: misspelling of \"through\"",
                "",
                "The line before.",
                "The beat gets trough to our mind",
                "The line after.",
            ]
        );
    }

    // A timing row, then its partial member under a dry run's mark, then a member whose stretches
    // name no frame, which `o` opens on its first moved line.
    #[test]
    fn a_timing_findings_detail_says_its_stretches_and_where_o_opens_it_line_for_line() {
        let mut m = subcheck_core::review::model::tests_support::with_timing();
        m.selected = 1;
        assert_eq!(
            detail_text(&m),
            [
                "E01 −1 frame · E02 partial · E03 −1 frame",
                "English Full [track 5 · sid 1]",
                "state: pending",
                "",
                "- 1 frame late",
                "+ shift 1 frame earlier",
                "why: cuts: 345 times, +1 in 5 of 9 windows",
                "",
                "1 frame late  0:00:01.00 – 0:23:22.00",
                "",
                "o opens 0:12:43.763 on the frame that shows the error",
            ]
        );
        m.expanded.insert(1);
        m.selected = 3;
        m.marks.insert(12, Mark::WouldApply);
        assert_eq!(
            detail_text(&m),
            [
                "English Full [track 5 · sid 1]",
                "state: pending · would apply",
                "",
                "- partial: 1 frame late, in sync, 1 frame late",
                "+ shift 1 frame earlier: start – 0:07:55.78, 0:15:40.47 – end",
                "why: cuts: 345 times, +1 in 5 of 9 windows",
                "",
                "1 frame late  0:00:01.00 – 0:07:55.78",
                "in sync       0:08:03.51 – 0:15:39.00",
                "1 frame late  0:15:40.47 – 0:23:22.00",
                "not shifted   0:21:40.00 – 0:21:42.00",
                "(the line not shifted: its times point both ways)",
                "",
                "o opens 0:04:06.788 on the frame that shows the error",
            ]
        );
        for stretch in &mut m.run.findings[4].timing.as_mut().unwrap().stretches {
            stretch.frame_ms = None;
        }
        m.selected = 2;
        assert_eq!(
            detail_text(&m),
            [
                "English Full [track 5 · sid 1]",
                "state: pending",
                "",
                "- 1 frame late",
                "+ shift 1 frame earlier",
                "why: cuts: 345 times, +1 in 5 of 9 windows",
                "",
                "1 frame late  0:00:01.00 – 0:23:22.00",
                "",
                concat!(
                    "o opens 0:00:01.000 on its first moved line ",
                    "(no line of it ends or starts on a cut)"
                ),
            ]
        );
    }

    // What differs is marked by character, whatever bytes come before it.
    #[test]
    fn the_changed_words_are_marked_in_each_wording() {
        let mut m = sample();
        let f = &mut m.run.findings[0];
        f.original = "Ça va trés bien, 字幕.".into();
        f.suggestion = "Ça va très bien, 字幕.".into();
        let lines = detail_lines(&m, '⠋');
        let spans = |line: &Line| -> Vec<String> {
            line.spans.iter().map(|s| s.content.to_string()).collect()
        };
        let changed = |colour| {
            Style::default()
                .fg(colour)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        };
        let minus = lines
            .iter()
            .find(|l| l.to_string().starts_with("- "))
            .unwrap();
        let plus = lines
            .iter()
            .find(|l| l.to_string().starts_with("+ "))
            .unwrap();
        assert_eq!(spans(minus), ["- ", "Ça va ", "trés", " bien, 字幕."]);
        assert_eq!(spans(plus), ["+ ", "Ça va ", "très", " bien, 字幕."]);
        assert_eq!(minus.spans[2].style, changed(Color::Red));
        assert_eq!(plus.spans[2].style, changed(Color::Green));
    }

    // Where a scan checking the file again is with it, in the files view's words, at each stage.
    #[test]
    fn a_recheck_under_way_says_its_stage_in_the_files_views_words() {
        use subcheck_core::scan;
        let mut m = sample();
        m.progress.start("r", "subcheck scan --run r".into(), false);
        m.progress
            .scan_event(&scan::Event::Queued(vec![path(1).into()]));
        let said = |m: &Review| -> Vec<String> {
            detail_text(m)
                .into_iter()
                .filter(|l| l.starts_with("⚠ checking again"))
                .collect()
        };
        assert_eq!(said(&m), ["⚠ checking again: queued"]);
        m.progress.scan_event(&scan::Event::Reading(path(1).into()));
        assert_eq!(said(&m), ["⚠ checking again: reading"]);
    }

    // The detail pane words each stage of a re-check as the files view's label does, less its
    // spinner: the two are worded apart, and one file must read the same in both.
    #[test]
    fn a_rechecks_stage_is_worded_as_the_files_view_words_it() {
        use subcheck_core::scan;
        let mut m = sample();
        let file = path(1);
        m.progress.start("r", "subcheck scan --run r".into(), false);
        let events = [
            scan::Event::Queued(vec![path(1).into()]),
            scan::Event::Reading(path(1).into()),
            scan::Event::Asking {
                path: path(1).into(),
                answered: 1,
                chunks: 3,
            },
        ];
        let mut stages = Vec::new();
        for event in &events {
            m.progress.scan_event(event);
            let stage = m.progress.checking(&file).unwrap();
            let shown = m.progress.files.iter().find(|f| f.path == file).unwrap();
            let label = shown.label('⠋');
            assert_eq!(
                checking_words(stage),
                label.trim_start_matches("⠋ "),
                "{stage:?}"
            );
            stages.push(stage);
        }
        let asking = Checking::Asking {
            answered: 1,
            chunks: 3,
        };
        assert_eq!(stages, [Checking::Queued, Checking::Reading, asking]);
    }

    fn make_retime_cue(
        block: usize,
        old: (i64, i64),
        new: (i64, i64),
        class: subcheck_core::asr::place::PlacementClass,
        flags: Vec<subcheck_core::asr::place::CueFlag>,
        text: &str,
    ) -> subcheck_core::store::RetimeCue {
        subcheck_core::store::RetimeCue {
            block,
            style: String::new(),
            raw: text.into(),
            before_ns: (old.0 * 1_000_000, old.1 * 1_000_000),
            after_ns: (new.0 * 1_000_000, new.1 * 1_000_000),
            old_start_ms: old.0,
            old_end_ms: old.1,
            new_start_ms: new.0,
            new_end_ms: new.1,
            class,
            move_ms: new.0 - old.0,
            text_preview: text.into(),
            flags,
        }
    }

    fn sample_retime_review() -> Review {
        use std::collections::HashMap;
        use subcheck_core::asr::place::{CueFlag, PlaceSummary, PlacementClass};
        use subcheck_core::review::model::tests_support::{file, path};
        use subcheck_core::store::{
            Finding, PairedCue, PairedRetimeTrack, RetimeFix, RetimeTrackKind, Run,
        };

        let fix_ep = |median: i64, flagged_order: Vec<usize>| RetimeFix {
            track: 5,
            kind: RetimeTrackKind::Srt,
            block_count: 3,
            phase_ms: 0,
            untouched_blocks: 0,
            audio_track: 1,
            audio_name: "English Dub".into(),
            audio_language: "eng".into(),
            lead_ms: 150,
            summary: PlaceSummary {
                total_cues: 3,
                total_words: 10,
                matched_words: 9,
                word_match_pct: 90,
                has_vad: true,
                median_move_ms: median,
                p90_move_ms: 1_800,
                max_move_ms: 1_800,
                vad_confirmed: 1,
                word_only: 1,
                gap_filled: 0,
                shifted: 1,
                sound: 0,
                flagged: flagged_order.len(),
            },
            cues: vec![
                make_retime_cue(
                    0,
                    (1_000, 2_000),
                    (1_400, 2_400),
                    PlacementClass::VadConfirmed,
                    vec![],
                    "First line.",
                ),
                make_retime_cue(
                    1,
                    (3_000, 4_000),
                    (4_500, 5_500),
                    PlacementClass::WordOnly,
                    vec![CueFlag::LowConfWordOnly],
                    "Quiet whisper.",
                ),
                make_retime_cue(
                    2,
                    (4_200, 5_000),
                    (6_000, 6_380),
                    PlacementClass::Shifted,
                    vec![CueFlag::ShortDuration],
                    "Wait!",
                ),
            ],
            flagged_order,
            paired: vec![PairedRetimeTrack {
                track: 6,
                name: "English Plain".into(),
                block_count: 1,
                untouched_blocks: 0,
                cues: vec![PairedCue {
                    block: 0,
                    style: String::new(),
                    raw: "First line.".into(),
                    before_ns: (1_000_000_000, 2_000_000_000),
                    old_start_ms: 1_000,
                    old_end_ms: 2_000,
                    superset_index: 0,
                    exact_time: true,
                }],
            }],
        };
        let ep = |id: u64, ep_num: u32, median: i64, flagged: Vec<usize>| Finding {
            id,
            file: path(ep_num),
            style: String::new(),
            original: format!(
                "ASR retime: median {median} ms / p90 1800 ms / max 1800 ms (3 cues)"
            ),
            suggestion: "retime 3 cues (+ 1 paired track)".into(),
            reason: "90% word match".into(),
            source: "asr".into(),
            occurrences: vec![],
            before: vec![],
            after: vec![],
            timing: None,
            retime: Some(Box::new(fix_ep(median, flagged))),
        };
        Review::new(
            Run {
                files: vec![file(1), file(2)],
                findings: vec![ep(1, 1, 1_500, vec![1, 2]), ep(2, 2, 900, vec![1])],
                ..Run::default()
            },
            HashMap::new(),
        )
    }

    #[test]
    fn a_retime_findings_list_row_and_detail_pane_show_summary_breakdown_and_flagged_cues() {
        use subcheck_core::store::Decision;

        let mut m = sample_retime_review();
        let checked = HashSet::new();
        let row_line = entry_text(&m, Entry::Row(0), '⠋', &checked).to_string();
        assert!(row_line.contains("English Full"), "{row_line}");
        assert!(row_line.contains("ASR retime"), "{row_line}");
        assert!(row_line.contains("3 flagged"), "{row_line}");

        m.expanded.insert(0);
        let member_line = entry_text(&m, Entry::Member(0, 0), '⠋', &checked).to_string();
        assert!(member_line.contains("E01"), "{member_line}");
        assert!(member_line.contains("median 1500 ms"), "{member_line}");
        assert!(member_line.contains("2 flagged"), "{member_line}");

        let text: Vec<String> = detail_lines_at(&m, '⠋', 1)
            .iter()
            .map(ToString::to_string)
            .collect();
        let joined = text.join("\n");
        for expected in [
            "English Plain",
            "track 1 English Dub (eng)",
            "90% word match",
            "VAD",
            "median 1500 ms / p90 1800 ms / max 1800 ms",
            "1 VAD-confirmed",
            "1 word-only",
            "0 gap-filled",
            "1 shifted",
            "0 sound",
            "▶ cue #3",
            "(conflict: cue #3 start (4200 ms) crosses cue #2 start (4500 ms))",
            "{ } select · o play · s skip",
        ] {
            assert!(joined.contains(expected), "{expected}\n{joined}");
        }
        assert!(
            text.iter().any(|l| l.starts_with("  cue #2")),
            "index 0 should not carry focus marker:\n{joined}"
        );
        assert!(
            !joined.contains("non-dialogue untouched"),
            "zero untouched blocks should omit suffix:\n{joined}"
        );
        assert!(
            text.iter().any(
                |l| l == "cues: 1 VAD-confirmed, 1 word-only, 0 gap-filled, 1 shifted, 0 sound"
            ),
            "unexpected cues line for untouched_blocks == 0:\n{joined}"
        );

        m.run.findings[0].retime.as_mut().unwrap().untouched_blocks = 14;
        let ass_lines: Vec<String> = detail_lines_at(&m, '⠋', 1)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(
            ass_lines.iter().any(|l| {
                l == "cues: 1 VAD-confirmed, 1 word-only, 0 gap-filled, 1 shifted, 0 sound · 14 non-dialogue untouched"
            }),
            "expected 14 non-dialogue untouched on cues line:\n{}",
            ass_lines.join("\n")
        );
        m.run.findings[0].retime.as_mut().unwrap().untouched_blocks = 0;

        // Skipping cue 1 shows `[skipped]`, and marking applied shows the locked warning.
        m.run.decisions.insert(
            1,
            Decision {
                finding: 1,
                state: State::Pending,
                edited: None,
                layout: None,
                at: jiff::Timestamp::UNIX_EPOCH,
                retime_skipped: vec![1],
            },
        );
        let skipped_text = detail_lines_at(&m, '⠋', 0)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(skipped_text.contains("[skipped]"), "{skipped_text}");
        assert!(skipped_text.contains("1 skipped"), "{skipped_text}");

        m.run.applied.insert(1);
        let locked_text = detail_lines_at(&m, '⠋', 0)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            locked_text.contains("already applied; restore .orig or recheck to change skips"),
            "{locked_text}"
        );
        assert!(
            locked_text.contains("{ } select · o play")
                && !locked_text.contains("{ } select · o play · s skip"),
            "locked retime footer should omit s skip:\n{locked_text}"
        );
    }

    #[test]
    fn retime_with_no_flagged_cues_shows_one_based_opens_fallback() {
        use std::collections::HashMap;
        use subcheck_core::review::model::tests_support::file;
        use subcheck_core::store::Run;

        let m = sample_retime_review();
        let checked = HashSet::new();
        let mut no_flagged = m.run.findings[0].clone();
        no_flagged.id = 3;
        let fix = no_flagged.retime.as_mut().unwrap();
        fix.flagged_order.clear();
        fix.summary.flagged = 0;
        fix.summary.has_vad = false;
        let m_empty = Review::new(
            Run {
                files: vec![file(1)],
                findings: vec![no_flagged],
                ..Run::default()
            },
            HashMap::new(),
        );
        let single_row = entry_text(&m_empty, Entry::Row(0), '⠋', &checked).to_string();
        assert!(
            single_row.contains("ASR retime · median 1500 ms"),
            "{single_row}"
        );
        let empty_detail = detail_lines(&m_empty, '⠋')
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(empty_detail.contains("no VAD"), "{empty_detail}");
        assert!(
            empty_detail.contains("o opens 0:00:06.000 on cue #3"),
            "{empty_detail}"
        );
        assert!(!empty_detail.contains("{ } select"), "{empty_detail}");
    }
}
