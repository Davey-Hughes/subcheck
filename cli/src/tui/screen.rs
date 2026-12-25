//! The terminal's side of review: what its screen keeps beside the review ([`Screen`]), and how
//! the screen's messages reach the review. A key becomes the action the key map gives it, and a
//! click the action of the row or button under it, which `update::update` takes as it would any
//! UI's; the editor's typing, the box of keys, the terminal's size and the spinner are the
//! screen's own. After every message the detail and the lists are scrolled to fit, whatever moved
//! the selection.

use crossterm::event::KeyCode;
use jiff::{SignedDuration, Timestamp};
use ratatui::layout::{Position, Rect};

use super::keymap::{self, Press};
use super::layout::{self, EDIT_KEYS, HELP, Item};
use super::view;
use subcheck_core::apply::ApplyKind;
use subcheck_core::llm::Spent;
use subcheck_core::player::PlayerCommand;
use subcheck_core::review::model::{EntryKey, LineBreakPreview, Pane, Question, Review};
use subcheck_core::review::progress::{ApplyAt, Stopping};
use subcheck_core::review::update::{self, Action, Effect, Input};
use subcheck_core::scan;

/// What the screen's loop takes: an input for `update::update`, one of the terminal's events, or
/// a tick or wake from the wait for messages.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // as `Input`, which it carries: a read-back is rare
pub enum Msg {
    /// A job's step, or an effect's result. Never an action: one comes as the key or click that
    /// asks for it, which the screen's own state follows (a double-click, the cost line).
    Input(Input),
    Key(KeyCode),
    /// Ctrl+U: in the editor, delete back to the start.
    KillLine,
    /// Ctrl+C or Ctrl+D.
    Interrupt,
    /// The terminal's new size.
    Resize(u16, u16),
    /// A mouse action at a column and row of the screen.
    Mouse(Mouse, u16, u16),
    /// No message came for a quarter of a second while a job runs, or `o`'s file check waits: the
    /// spinner turns.
    Tick,
    /// Review's deadline to follow the selection has come due.
    Wake,
}

impl From<Input> for Msg {
    fn from(input: Input) -> Msg {
        Msg::Input(input)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mouse {
    Click,
    WheelUp,
    WheelDown,
}

/// Two clicks on one entry within this long are a double-click.
const DOUBLE_CLICK: SignedDuration = SignedDuration::from_millis(500);

/// Lines the detail pane scrolls per notch of the wheel.
const WHEEL_LINES: i16 = 3;

/// The spinner beside a stage under way, a step per tick.
const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

/// The one-line editor `e` opens, while the review edits an entry ([`Review::editing`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editor {
    pub text: String,
    /// In chars.
    pub cursor: usize,
}

pub(super) struct LineBreakDialog {
    pub offer: LineBreakPreview,
    pub scroll: u16,
}

/// What the terminal's screen keeps beside the review, which knows nothing of it: the terminal's
/// size, how far each pane is scrolled, the first click of a double-click, the box of keys, the
/// cost line review opens with, the editor's text, and the spinner.
pub struct Screen {
    /// The screen, as the terminal last reported it: where a click lands depends on it.
    pub area: Rect,
    /// The list's first shown entry.
    pub scroll: usize,
    /// The files list's first shown line.
    pub file_scroll: usize,
    /// How far the wheel has scrolled the detail pane, in lines; back to 0 on a new selection.
    pub detail_scroll: u16,
    /// Focused index into the current ASR retime finding's flagged cues; back to 0 on selection,
    /// pane, or view changes.
    pub retime_cue: usize,
    /// The last click on the list, while it could still be the first of a double-click.
    pub last_click: Option<(EntryKey, Timestamp)>,
    /// Whether the box of keys `?` opens is showing.
    pub help: bool,
    pub(super) line_break: Option<LineBreakDialog>,
    /// Whether the status line, with no message of its own, says what the run's LLM calls cost:
    /// from opening until the first key, click or turn of the wheel.
    pub show_cost: bool,
    /// The editor, while the review edits an entry: its text and cursor are the screen's.
    pub editor: Option<Editor>,
    /// The loop's ticks while a job runs or a check waits (`Msg::Tick`): the spinner's step.
    pub ticks: usize,
    /// An Open is among the effects the last message gave, which the loop runs after drawing;
    /// mpv's open can take seconds, and the wait goes on until it answers.
    pub open_follows: bool,
}

impl Default for Screen {
    /// The screen review opens on: not sized yet, nothing scrolled, the cost line showing.
    fn default() -> Screen {
        Screen {
            area: Rect::default(),
            scroll: 0,
            file_scroll: 0,
            detail_scroll: 0,
            retime_cue: 0,
            last_click: None,
            help: false,
            line_break: None,
            show_cost: true,
            editor: None,
            ticks: 0,
            open_follows: false,
        }
    }
}

impl Screen {
    /// A screen of `area`, scrolled to show `m`'s selection as the view will draw it: a click maps
    /// rows with `scroll` before any message has moved it.
    pub fn set_area(&mut self, m: &Review, area: Rect) {
        self.area = area;
        self.scroll = self.list_scroll(m, area);
        self.scroll_line_break(0);
    }

    fn scroll_line_break(&mut self, by: i16) {
        if let Some(dialog) = &mut self.line_break {
            let last = view::line_break_last(&dialog.offer, self.area);
            dialog.scroll = dialog.scroll.saturating_add_signed(by).min(last);
        }
    }

    /// The list's scroll offset on a screen of `area`: `scroll`, moved just enough to show `m`'s
    /// selection. The view draws with it and `screen::update` keeps it.
    pub fn list_scroll(&self, m: &Review, area: Rect) -> usize {
        self.list_scroll_among(m, area, m.entries().len())
    }

    /// [`Screen::list_scroll`], for a caller that has put `m`'s list together already and knows
    /// it is `len` entries long: the view, which would else do so twice a draw.
    pub(super) fn list_scroll_among(&self, m: &Review, area: Rect, len: usize) -> usize {
        let rows = layout::list_rows(&layout::panes(area)).height;
        layout::keep_in_view(self.scroll, m.selected, usize::from(rows), len)
    }

    /// The files list's scroll offset on a screen of `area`, as [`Screen::list_scroll`] is
    /// the findings'.
    pub fn files_scroll(&self, m: &Review, area: Rect) -> usize {
        let rows = layout::list_rows(&layout::panes(area)).height;
        layout::keep_in_view(
            self.file_scroll,
            m.file_selected,
            usize::from(rows),
            m.progress.files.len(),
        )
    }

    /// The buttons at the end of the status line `status`, when they show there: the editor's while
    /// it is open, beside its prompt and [`layout::EDIT_FIELD`] columns of text; else, or while a
    /// question takes the line from the editor, `? help`, beside the message.
    pub fn buttons(&self, m: &Review, status: Rect) -> Option<&'static [Item]> {
        let (items, left) = match &self.editor {
            Some(_) if m.confirm.is_none() => (
                EDIT_KEYS,
                layout::width(layout::PROMPT) + layout::EDIT_FIELD,
            ),
            _ => (
                HELP,
                self.status_text(m, status).map_or(0, |s| layout::width(&s)),
            ),
        };
        layout::right_shown(status, items, left).then_some(items)
    }

    /// The spinner's step, beside what a job is doing or after what the status line says while a
    /// check waits.
    pub fn spinner(&self) -> char {
        SPINNER[self.ticks % SPINNER.len()]
    }

    /// What the status line `line` says: review's ([`status`]); else what the run's LLM calls
    /// cost while [`Screen::show_cost`] holds, as much of it as fits beside `? help`. While `o`'s
    /// file check waits ([`Review::stamping`]), then while mpv opens its file
    /// ([`Screen::open_follows`]), or while `v`'s view is read ([`Review::switching`]), the spinner
    /// after it, or alone with nothing said: on a share that does not answer the wait has no end in
    /// sight, and a line that never moves would read as a screen that hung.
    pub fn status_text(&self, m: &Review, line: Rect) -> Option<String> {
        let text = status(m).or_else(|| {
            self.show_cost
                .then(|| cost_status(&m.run.spent, line))
                .flatten()
        });
        if m.stamping.is_none() && m.switching.is_none() && !self.open_follows {
            return text;
        }
        let spinner = self.spinner();
        Some(text.map_or_else(|| spinner.to_string(), |text| format!("{text} {spinner}")))
    }
}

/// The status line's text from review: the open question, as the terminal asks it ([`asked`]);
/// else review's message ([`words`](subcheck_core::review::words::words)); else how far the
/// latest scan or apply is, or how it ended ([`Progress::line`]). With none, the screen may show
/// its own there.
///
/// [`Progress::line`]: subcheck_core::review::progress::Progress::line
pub fn status(m: &Review) -> Option<String> {
    m.question()
        .map(|q| asked(&q))
        .or_else(|| m.status.as_ref().map(subcheck_core::review::words::words))
        .or_else(|| m.progress.line())
}

/// Question `q` as the status line asks it, ending in `y/n`: `y` answers it.
pub fn asked(q: &Question) -> String {
    match q {
        Question::Quit(Stopping::Scan {
            done,
            queued,
            again,
        }) => {
            let again = match again {
                0 => String::new(),
                n => format!(" · {n} queued to check again"),
            };
            format!("scan is on {done}/{queued}{again} — stop it and quit? y/n")
        }
        Question::Quit(Stopping::Apply {
            kind,
            done,
            queued,
            at,
        }) => {
            let noun = match kind {
                ApplyKind::Apply => "apply",
                ApplyKind::DryRun => "dry run",
                ApplyKind::TracksOnly => "export",
                ApplyKind::Check => "check",
            };
            let at = match at {
                ApplyAt::On { file, stage } => {
                    format!("on {file} ({}), {done}/{queued}", stage.word())
                }
                ApplyAt::Before { file } => format!("starting {file}, {done}/{queued}"),
                ApplyAt::Finishing => format!("finishing, {done}/{queued}"),
                ApplyAt::Starting => "starting".into(),
            };
            format!("{noun} is {at} — stop it and quit? y/n")
        }
        Question::Recheck { label, backend } => format!("check {label} again with {backend}? y/n"),
        Question::Apply {
            fixes,
            files,
            applied,
        } => {
            let fixes = match fixes {
                1 => "1 fix".to_string(),
                n => format!("{n} fixes"),
            };
            let applied = match applied {
                0 => String::new(),
                n => format!(" ({n} applied already)"),
            };
            format!(
                "apply {fixes} in {}{applied}, keeping each .orig? y/n",
                scan::files(*files)
            )
        }
    }
}

/// What the run's LLM calls cost, for the status line `status`: all of it if it fits beside
/// `? help`, else without the tokens, else the price alone, which is what it is there for. The
/// shortest when none fits. `None` with no calls recorded.
fn cost_status(spent: &Spent, status: Rect) -> Option<String> {
    let calls = spent.calls_part()?;
    let (tokens, price) = (spent.tokens_part(), spent.price_part());
    let shapes = [
        vec![Some(calls.clone()), tokens, price.clone()],
        vec![Some(calls), price.clone()],
        vec![price],
    ];
    let lines: Vec<String> = shapes
        .into_iter()
        .filter_map(|parts| {
            let parts: Vec<String> = parts.into_iter().flatten().collect();
            (!parts.is_empty()).then(|| format!("LLM: {}", parts.join(" · ")))
        })
        .collect();
    lines
        .iter()
        .find(|line| layout::right_shown(status, HELP, layout::width(line)))
        .or(lines.last())
        .cloned()
}

/// Take one message, and give the effects to run for it.
pub fn update(m: &mut Review, s: &mut Screen, msg: Msg, now: Timestamp) -> Vec<Effect> {
    let before = (m.selected_entry(), m.pane, m.file_selected);
    let before_focus = m.focus().map(|i| m.finding(i).id);
    let by_user = matches!(
        msg,
        Msg::Key(_) | Msg::KillLine | Msg::Interrupt | Msg::Mouse(..)
    );
    // A double-click is two clicks with nothing the user did in between: a key or another click
    // starts over. Background messages leave the first click be (`follow` keeps it on its entry
    // as rows come and go).
    let last_click = if by_user { s.last_click.take() } else { None };
    let effects = match msg {
        Msg::Input(input) => follow(m, s, input, now),
        Msg::Key(key) => key_press(m, s, key, now),
        Msg::KillLine => {
            kill_line(s);
            Vec::new()
        }
        Msg::Interrupt => act(m, Action::Interrupt, now),
        Msg::Resize(width, height) => {
            s.set_area(m, Rect::new(0, 0, width, height));
            Vec::new()
        }
        Msg::Mouse(kind, x, y) => mouse(m, s, kind, Position::new(x, y), last_click, now),
        Msg::Tick => {
            s.ticks += 1;
            Vec::new()
        }
        Msg::Wake => act(m, Action::Wake, now),
    };
    // The editor shows while the review edits an entry: it opens on the edit's wording
    // (`Review::edit_wording`), the cursor at its end, and closes when the edit ends, however it
    // ended (a refresh can end it).
    match (m.editing.is_some(), s.editor.is_some()) {
        (true, false) => {
            s.editor = m.edit_wording().map(|text| Editor {
                text: text.to_string(),
                cursor: text.chars().count(),
            });
        }
        (false, true) => s.editor = None,
        _ => {}
    }
    match m.line_break_preview() {
        Some(offer)
            if s.line_break
                .as_ref()
                .is_none_or(|dialog| dialog.offer.id != offer.id) =>
        {
            s.help = false;
            s.line_break = Some(LineBreakDialog { offer, scroll: 0 });
        }
        // UseLineBreak withdraws the offer while validating it; a Cancel here would abort that read.
        None => s.line_break = None,
        _ => {}
    }
    // The cost line review opened with ends at the first key (Ctrl+U, Ctrl+C and Ctrl+D too),
    // click or turn of the wheel, the box of keys open or not: once the message is handled, so a
    // click lands on the status line as it was drawn.
    if by_user {
        s.show_cost = false;
    }
    if (m.selected_entry(), m.pane, m.file_selected) != before {
        s.detail_scroll = 0;
        s.retime_cue = 0;
    } else if m.focus().map(|i| m.finding(i).id) != before_focus {
        s.retime_cue = 0;
    }
    let max_retime_cue = keymap::focused_retime_flagged(m).len().saturating_sub(1);
    s.retime_cue = s.retime_cue.min(max_retime_cue);
    // No further than the detail's last line, however that moved: the wheel, a wider screen, a
    // decision or a filter that shortened the text.
    s.detail_scroll = s.detail_scroll.min(detail_last(m, s));
    // The list scrolls no further than it takes to keep the selection in view.
    s.scroll = s.list_scroll(m, s.area);
    s.file_scroll = s.files_scroll(m, s.area);
    // Set by every message, so it ends with the Open's own answer, which gives no Open.
    s.open_follows = effects
        .iter()
        .any(|e| matches!(e, Effect::Player(PlayerCommand::Open { .. })));
    effects
}

/// A job's step or an effect's result, taken by `update::update`; then the screen follows what it
/// did to the list.
fn follow(m: &mut Review, s: &mut Screen, input: Input, now: Timestamp) -> Vec<Effect> {
    // Another view is taken only on the newest switch's answer: an older one's changes nothing.
    let view = m.view_number;
    let effects = update::update(m, input, now);
    if m.view_number != view {
        // Another view: its lists and its detail start at the top, no click came in it yet, and
        // the spinner starts over.
        s.scroll = 0;
        s.file_scroll = 0;
        s.detail_scroll = 0;
        s.retime_cue = 0;
        s.last_click = None;
        s.ticks = 0;
        return effects;
    }
    // The rows came or went around the selection: the list scrolls as far as the selection moved,
    // so the selection stays on the line where the user was looking.
    if let Some(was) = m.kept_from {
        s.scroll = (s.scroll + m.selected).saturating_sub(was);
    }
    // The first click of a double-click stays on its entry, which the rows may have moved.
    s.last_click = s
        .last_click
        .take()
        .and_then(|(key, at)| Some((m.entry_key(m.resolve(&key)?), at)));
    effects
}

/// `action`, taken by `update::update` as from any UI.
fn act(m: &mut Review, action: Action, now: Timestamp) -> Vec<Effect> {
    update::update(m, Input::Action(action), now)
}

/// A key: what the key map makes of it ([`keymap::press`]).
fn key_press(m: &mut Review, s: &mut Screen, key: KeyCode, now: Timestamp) -> Vec<Effect> {
    if let Some(dialog) = &s.line_break {
        let preview = dialog.offer.id;
        match key {
            KeyCode::Char('y') => return act(m, Action::UseLineBreak { preview }, now),
            KeyCode::Esc | KeyCode::Char('n') => {
                return act(m, Action::CancelLineBreak { preview }, now);
            }
            KeyCode::Up | KeyCode::Char('k') => s.scroll_line_break(-1),
            KeyCode::Down | KeyCode::Char('j') => s.scroll_line_break(1),
            _ => {}
        }
        return Vec::new();
    }
    match keymap::press(m, s, key) {
        Press::Act(action) => act(m, action, now),
        Press::OpenHelp => {
            s.help = true;
            act(m, Action::Dismiss, now)
        }
        Press::CloseHelp(then) => {
            s.help = false;
            then.map_or_else(Vec::new, |action| act(m, action, now))
        }
        Press::Type(key) => {
            edit_text(s, key);
            Vec::new()
        }
        Press::RetimeCue(delta) => {
            let max = keymap::focused_retime_flagged(m).len().saturating_sub(1);
            let step = usize::try_from(delta.unsigned_abs()).unwrap_or(usize::MAX);
            let prev = s.retime_cue;
            s.retime_cue = if delta < 0 {
                s.retime_cue.saturating_sub(step)
            } else {
                s.retime_cue.saturating_add(step).min(max)
            };
            if s.retime_cue != prev {
                scroll_retime_cue_into_view(m, s);
            }
            act(m, Action::Dismiss, now)
        }
    }
}

/// Ctrl+U: in the editor, delete back to the start.
fn kill_line(s: &mut Screen) {
    if let Some(ed) = &mut s.editor {
        ed.text = ed.text.chars().skip(ed.cursor).collect();
        ed.cursor = 0;
    }
}

/// A key the editor takes: a character typed at the cursor, Backspace or Delete taking one out on
/// either side of it, or a move of the cursor. Any other does nothing.
fn edit_text(s: &mut Screen, key: KeyCode) {
    let Some(ed) = &mut s.editor else {
        return;
    };
    let at = |text: &str, cursor: usize| {
        text.char_indices()
            .nth(cursor)
            .map_or(text.len(), |(i, _)| i)
    };
    match key {
        KeyCode::Char(c) => {
            let i = at(&ed.text, ed.cursor);
            ed.text.insert(i, c);
            ed.cursor += 1;
        }
        KeyCode::Backspace if ed.cursor > 0 => {
            ed.cursor -= 1;
            let i = at(&ed.text, ed.cursor);
            ed.text.remove(i);
        }
        KeyCode::Delete if ed.cursor < ed.text.chars().count() => {
            let i = at(&ed.text, ed.cursor);
            ed.text.remove(i);
        }
        KeyCode::Left => ed.cursor = ed.cursor.saturating_sub(1),
        KeyCode::Right => ed.cursor = (ed.cursor + 1).min(ed.text.chars().count()),
        KeyCode::Home => ed.cursor = 0,
        KeyCode::End => ed.cursor = ed.text.chars().count(),
        _ => {}
    }
}

/// The furthest the detail pane scrolls: its last line, wrapped as drawn, on top.
fn detail_last(m: &Review, s: &Screen) -> u16 {
    // Inside the border, where the lines wrap.
    let width = layout::panes(s.area).detail.width.saturating_sub(2);
    let lines = view::detail_height_at(m, s.spinner(), s.retime_cue, width);
    u16::try_from(lines.saturating_sub(1)).unwrap_or(u16::MAX)
}

/// Adjust `s.detail_scroll` so the focused flagged Retime cue (and its conflict line, if any)
/// stays within the detail pane's inner viewport.
fn scroll_retime_cue_into_view(m: &Review, s: &mut Screen) {
    let detail = layout::panes(s.area).detail;
    let width = detail.width.saturating_sub(2);
    let view_height = usize::from(detail.height.saturating_sub(2));
    if width == 0 || view_height == 0 {
        return;
    }
    let Some((start_row, end_row)) = view::retime_cue_rows(m, s.spinner(), s.retime_cue, width)
    else {
        return;
    };
    let scroll = usize::from(s.detail_scroll);
    let next = if start_row < scroll {
        start_row
    } else if end_row > scroll.saturating_add(view_height) {
        end_row.saturating_sub(view_height).min(start_row)
    } else {
        scroll
    };
    s.detail_scroll = u16::try_from(next).unwrap_or(u16::MAX);
}

/// A click does what its key does; the wheel moves the selection over the list and scrolls the
/// detail pane. While the editor is open only its own buttons work, so a stray click cannot lose
/// the edit; while the box of keys shows, a click closes it and the wheel does nothing.
fn mouse(
    m: &mut Review,
    s: &mut Screen,
    kind: Mouse,
    at: Position,
    last_click: Option<(EntryKey, Timestamp)>,
    now: Timestamp,
) -> Vec<Effect> {
    if s.line_break.is_some() {
        match kind {
            Mouse::WheelUp => s.scroll_line_break(-WHEEL_LINES),
            Mouse::WheelDown => s.scroll_line_break(WHEEL_LINES),
            Mouse::Click => {}
        }
        return Vec::new();
    }
    let p = layout::panes(s.area);
    let press = |m: &mut Review, s: &mut Screen, key: Option<KeyCode>| match key {
        Some(key) => key_press(m, s, key, now),
        None => Vec::new(),
    };
    if s.help {
        s.help = !matches!(kind, Mouse::Click);
        return Vec::new();
    }
    if s.editor.is_some() {
        return match kind {
            Mouse::Click => {
                let key = status_button(m, s, p.status, at);
                press(m, s, key)
            }
            _ => Vec::new(),
        };
    }
    match kind {
        Mouse::WheelUp if p.list.contains(at) => press(m, s, Some(KeyCode::Up)),
        Mouse::WheelDown if p.list.contains(at) => press(m, s, Some(KeyCode::Down)),
        Mouse::WheelUp if p.detail.contains(at) => {
            s.detail_scroll = s.detail_scroll.saturating_add_signed(-WHEEL_LINES);
            Vec::new()
        }
        Mouse::WheelDown if p.detail.contains(at) => {
            // `screen::update` stops it at the last line.
            s.detail_scroll = s.detail_scroll.saturating_add_signed(WHEEL_LINES);
            Vec::new()
        }
        Mouse::Click if layout::list_rows(&p).contains(at) => {
            let row = usize::from(at.y - layout::list_rows(&p).y);
            match m.pane {
                Pane::Findings => {
                    let index = s.scroll + row;
                    click_row(m, s, index, last_click, now)
                }
                Pane::Files => match m.progress.files.get(s.file_scroll + row) {
                    Some(file) => {
                        let path = file.path.clone();
                        act(m, Action::SelectFile(path), now)
                    }
                    None => Vec::new(),
                },
            }
        }
        Mouse::Click => {
            let key = status_button(m, s, p.status, at);
            press(m, s, key)
        }
        _ => Vec::new(),
    }
}

/// The key the button at `at` on the status line `status` presses, while the buttons show.
fn status_button(m: &Review, s: &Screen, status: Rect, at: Position) -> Option<KeyCode> {
    let items = s.buttons(m, status).filter(|_| status.contains(at))?;
    layout::bar_hit(items, layout::bar_left(status, items), at.x)
}

/// A click on the list's `index`th entry selects it; the second click of a double-click opens it.
/// Under a question, review lets the question go and selects nothing.
fn click_row(
    m: &mut Review,
    s: &mut Screen,
    index: usize,
    last_click: Option<(EntryKey, Timestamp)>,
    now: Timestamp,
) -> Vec<Effect> {
    let Some(&entry) = m.entries().get(index) else {
        return Vec::new();
    };
    let key = m.entry_key(entry);
    let asked = m.confirm.is_some();
    let mut effects = act(m, Action::Select(key.clone()), now);
    // No first click of a double-click: a second click would then open the row the click only let
    // the question go from.
    if asked {
        return effects;
    }
    // The wall clock can step back between two clicks: a negative gap is not a short one.
    let double = last_click.is_some_and(|(clicked, at)| {
        clicked == key && (SignedDuration::ZERO..=DOUBLE_CLICK).contains(&now.duration_since(at))
    });
    if double {
        effects.extend(act(m, Action::Play, now));
    } else {
        s.last_click = Some((key, now));
    }
    effects
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use subcheck_core::apply::Stage;
    use subcheck_core::list::Filter;
    use subcheck_core::player::{Opened, PlayState, Playback, PlayerCommand, PlayerError};
    use subcheck_core::review::model::tests_support::{self, finding, path, sample};
    use subcheck_core::review::model::{Confirm, Entry};
    use subcheck_core::review::status::Status;
    use subcheck_core::review::update::Task;
    use subcheck_core::review::update::tests_support::{
        FIXED, TYPO, decide_as, decided, not_saved, now, saved, scanning, states, taken,
    };
    use subcheck_core::scan::Event;
    use subcheck_core::store::{Run, State};

    /// `msg` as the screen's loop takes it.
    pub(crate) fn send(
        m: &mut Review,
        s: &mut Screen,
        msg: impl Into<Msg>,
        now: Timestamp,
    ) -> Vec<Effect> {
        update(m, s, msg.into(), now)
    }

    fn key(m: &mut Review, s: &mut Screen, code: KeyCode) -> Vec<Effect> {
        send(m, s, Msg::Key(code), now())
    }

    fn press(m: &mut Review, s: &mut Screen, c: char) -> Vec<Effect> {
        key(m, s, KeyCode::Char(c))
    }

    /// `sample()` on a 110×20 screen: the list's rows are y 1 to 17 from x 1, the detail pane is
    /// x 55 on, and the status line y 19, with `? help` from x 104.
    fn on_screen() -> (Review, Screen) {
        let mut m = sample();
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(110, 20), now());
        (m, s)
    }

    /// A click at `x`, `y`, `ms` milliseconds after `now()`.
    fn click(m: &mut Review, s: &mut Screen, x: u16, y: u16, ms: i64) -> Vec<Effect> {
        let at = now() + SignedDuration::from_millis(ms);
        send(m, s, Msg::Mouse(Mouse::Click, x, y), at)
    }

    fn wheel(m: &mut Review, s: &mut Screen, kind: Mouse, x: u16, y: u16) {
        assert_eq!(send(m, s, Msg::Mouse(kind, x, y), now()), []);
    }

    #[test]
    fn the_status_line_follows_the_scan_then_gives_its_summary() {
        let mut m = scanning();
        let mut s = Screen::default();
        assert_eq!(status(&m).as_deref(), Some("scan 0/2 · 0 findings"));
        let failed = Event::Finished {
            path: path(4).into(),
            error: Some("LLM: boom".into()),
            findings: 0,
            lines: vec![],
        };
        send(&mut m, &mut s, Input::Scan(failed), now());
        assert_eq!(
            status(&m).as_deref(),
            Some("scan 1/2 · 0 findings · 1 failed")
        );
        // A message of its own takes the line until the next key.
        m.status = Some(Status::Closed);
        assert_eq!(status(&m).as_deref(), Some("closed mpv"));
        press(&mut m, &mut s, 'j');
        let summary = subcheck_core::scan::Summary {
            run: "r".into(),
            files: 2,
            checked: 1,
            failed: 1,
            ..subcheck_core::scan::Summary::default()
        };
        send(
            &mut m,
            &mut s,
            Input::ScanEnded(subcheck_core::review::jobs::JobEnd::Done(summary)),
            now(),
        );
        assert_eq!(
            status(&m).as_deref(),
            Some(
                "run r: 2 files, 1 checked, 1 failed, 0 unchanged since an earlier scan; 0 findings"
            )
        );
        send(&mut m, &mut s, Msg::Tick, now());
        assert_eq!((s.ticks, s.spinner()), (1, '⠙'));
    }

    #[test]
    fn tab_shows_the_files_and_enter_goes_to_a_files_first_finding() {
        let mut m = sample();
        let mut s = Screen::default();
        m.selected = 1;
        key(&mut m, &mut s, KeyCode::Tab);
        assert_eq!(m.pane, Pane::Files);
        press(&mut m, &mut s, 'j');
        assert_eq!(m.file_selected, 1);
        // The decision and mpv keys belong to the findings.
        assert_eq!(press(&mut m, &mut s, 'a'), []);
        assert_eq!(press(&mut m, &mut s, 'o'), []);
        // E02's first entry is the lyric's row, which has its finding.
        key(&mut m, &mut s, KeyCode::Enter);
        assert_eq!((m.pane, m.selected), (Pane::Findings, 0));
        key(&mut m, &mut s, KeyCode::Tab);
        key(&mut m, &mut s, KeyCode::Tab);
        assert_eq!(m.pane, Pane::Findings);
    }

    #[test]
    fn editing_accepts_with_the_new_wording() {
        let mut m = sample();
        let mut s = Screen::default();
        m.selected = 1;
        press(&mut m, &mut s, 'e');
        assert_eq!(
            s.editor.as_ref().map(|e| e.text.as_str()),
            Some("Let's have snacks together every day.")
        );
        // Typed keys are text, `q` included.
        key(&mut m, &mut s, KeyCode::Home);
        key(&mut m, &mut s, KeyCode::Delete);
        press(&mut m, &mut s, 'q');
        assert!(!m.should_quit);
        key(&mut m, &mut s, KeyCode::Backspace);
        press(&mut m, &mut s, 'l');
        let effects = key(&mut m, &mut s, KeyCode::Enter);
        assert_eq!(
            decided(&effects),
            [(
                3,
                State::Accepted,
                Some("let's have snacks together every day.")
            )]
        );
        // The words stay until the save says they are kept.
        assert_eq!(
            s.editor.as_ref().map(|e| e.text.as_str()),
            Some("let's have snacks together every day.")
        );
        send(&mut m, &mut s, taken(effects), now());
        assert!(s.editor.is_none());
    }

    // Nothing was kept: the words typed stay for another Return, and Esc lets them go with the
    // failure still on the line.
    #[test]
    fn a_failed_save_keeps_the_editor_and_its_words() {
        let mut m = sample();
        let mut s = Screen::default();
        m.selected = 1;
        press(&mut m, &mut s, 'e');
        key(&mut m, &mut s, KeyCode::Home);
        key(&mut m, &mut s, KeyCode::Delete);
        press(&mut m, &mut s, 'l');
        let effects = key(&mut m, &mut s, KeyCode::Enter);
        send(&mut m, &mut s, not_saved(effects, "disk full"), now());
        assert_eq!(
            s.editor.as_ref().map(|e| e.text.as_str()),
            Some("let's have snacks together every day.")
        );
        key(&mut m, &mut s, KeyCode::Esc);
        assert!(s.editor.is_none());
        assert_eq!(status(&m).as_deref(), Some("not saved: disk full"));
    }

    /// E02 as a re-check reads it back: its record, and `findings`.
    fn e02(findings: Vec<subcheck_core::store::Finding>) -> Input {
        Input::ReadBack {
            path: path(2),
            layout_replacements: [].into(),
            view: Ok(Run {
                files: vec![tests_support::file(2)],
                findings,
                ..Run::default()
            }),
        }
    }

    /// E02's snacks line, as finding `id`.
    fn snacks(id: u64) -> subcheck_core::store::Finding {
        finding(
            id,
            2,
            "Let's have snacks together everyday.",
            "Let's have snacks together every day.",
            894_190,
        )
    }

    #[test]
    fn a_refresh_keeps_the_editor_on_its_finding_and_closes_it_when_the_finding_went() {
        let mut m = sample();
        let mut s = Screen::default();
        m.selected = 1;
        press(&mut m, &mut s, 'e');
        press(&mut m, &mut s, '!');
        // E02 checked again: its snacks line comes back as finding 9, and the edit goes on.
        let lyric = finding(2, 2, TYPO, FIXED, 165_060);
        send(&mut m, &mut s, e02(vec![lyric.clone(), snacks(9)]), now());
        assert_eq!(
            s.editor.as_ref().map(|e| e.text.as_str()),
            Some("Let's have snacks together every day.!")
        );
        // Checked again without it: the edit ends, and the status line says why.
        send(&mut m, &mut s, e02(vec![lyric]), now());
        assert_eq!((&m.editing, &s.editor), (&None, &None));
        assert_eq!(
            status(&m).as_deref(),
            Some("E02 was checked again; its finding changed")
        );
    }

    #[test]
    fn a_row_edit_decides_only_its_finding_once_a_recheck_decides_the_rest_of_its_row() {
        let mut m = sample();
        let mut s = Screen::default();
        // E01's and E03's lyric accepted as written: `e` on the lyric row edits E02's 2.
        decide_as(&mut m, &[1, 4], State::Accepted, None);
        press(&mut m, &mut s, 'e');
        press(&mut m, &mut s, '!');
        // E02 checked again: 2 comes back as 9, which takes the row's decision, so no member of
        // the row is pending.
        let back = e02(vec![finding(9, 2, TYPO, FIXED, 165_060), snacks(3)]);
        let effects = send(&mut m, &mut s, back, now());
        send(&mut m, &mut s, taken(effects), now());
        let reworded = format!("{FIXED}!");
        assert_eq!(
            decided(&key(&mut m, &mut s, KeyCode::Enter)),
            [(9, State::Accepted, Some(reworded.as_str()))]
        );
    }

    #[test]
    fn a_row_edit_ends_when_its_finding_went_though_the_row_stays() {
        let mut m = sample();
        let mut s = Screen::default();
        decide_as(&mut m, &[1, 4], State::Accepted, None);
        press(&mut m, &mut s, 'e');
        // E02 checked again without its lyric: E01's and E03's keep the row in the list.
        send(&mut m, &mut s, e02(vec![snacks(3)]), now());
        assert_eq!(m.entries(), [Entry::Row(0), Entry::Row(1)]);
        assert_eq!((&m.editing, &s.editor), (&None, &None));
        assert_eq!(
            status(&m).as_deref(),
            Some("E02 was checked again; its finding changed")
        );
    }

    #[test]
    fn a_row_edit_leaves_out_a_finding_that_went_and_decides_the_rest() {
        let mut m = sample();
        let mut s = Screen::default();
        // The lyric row pending in E01, E02 and E03: `e` edits all three.
        press(&mut m, &mut s, 'e');
        press(&mut m, &mut s, '!');
        // E02 checked again without its lyric: the edit goes on with E01's and E03's.
        send(&mut m, &mut s, e02(vec![snacks(3)]), now());
        assert_eq!(
            m.editing.as_ref().map(|e| e.findings.as_slice()),
            Some(&[1, 4][..])
        );
        assert!(s.editor.is_some());
        let reworded = format!("{FIXED}!");
        assert_eq!(
            decided(&key(&mut m, &mut s, KeyCode::Enter)),
            [
                (1, State::Accepted, Some(reworded.as_str())),
                (4, State::Accepted, Some(reworded.as_str()))
            ]
        );
    }

    #[test]
    fn a_row_edit_leaves_a_member_that_joined_while_it_was_open_pending() {
        let mut m = scanning();
        let mut s = Screen::default();
        press(&mut m, &mut s, 'e');
        press(&mut m, &mut s, '!');
        // The scan saves E04, whose lyric joins the row, pending like the rest.
        let joined = saved(&m, 4, vec![finding(30, 4, TYPO, FIXED, 165_060)]);
        assert_eq!(send(&mut m, &mut s, joined, now()), []);
        let effects = key(&mut m, &mut s, KeyCode::Enter);
        let reworded = format!("{FIXED}!");
        assert_eq!(
            decided(&effects),
            [1, 2, 4].map(|id| (id, State::Accepted, Some(reworded.as_str())))
        );
        send(&mut m, &mut s, taken(effects), now());
        assert_eq!(
            status(&m).as_deref(),
            Some("accepted 3 findings, 1 kept as pending")
        );
    }

    #[test]
    fn a_row_edit_ends_once_a_recheck_takes_the_row_out_of_the_list() {
        let mut m = sample();
        let mut s = Screen::default();
        // Under Pending, the lyric row shows for E02's finding 2 alone.
        decide_as(&mut m, &[1, 4], State::Accepted, None);
        m.filter = Filter::Only(State::Pending);
        press(&mut m, &mut s, 'e');
        press(&mut m, &mut s, '!');
        // E02 checked again while the editor is open: 2 comes back as 9, which takes the row's
        // decision, so the filter shows none of the row's members and the edit ends.
        let back = e02(vec![finding(9, 2, TYPO, FIXED, 165_060), snacks(3)]);
        let effects = send(&mut m, &mut s, back, now());
        send(&mut m, &mut s, taken(effects), now());
        assert_eq!(m.entries(), [Entry::Row(1)]);
        assert_eq!((&m.editing, &s.editor), (&None, &None));
        assert_eq!(
            status(&m).as_deref(),
            Some("E02 was checked again; its finding changed")
        );
        assert_eq!(key(&mut m, &mut s, KeyCode::Enter), []);
    }

    #[test]
    fn a_row_edit_decides_every_new_finding_of_its_findings_carry_key() {
        let mut m = sample();
        let mut s = Screen::default();
        // E02 sings the lyric twice: 2 and 7 have one carry key.
        let lyric = |id, ms| finding(id, 2, TYPO, FIXED, ms);
        let twice = e02(vec![lyric(2, 165_060), lyric(7, 200_000), snacks(3)]);
        send(&mut m, &mut s, twice, now());
        decide_as(&mut m, &[1, 4], State::Accepted, None);
        press(&mut m, &mut s, 'e');
        press(&mut m, &mut s, '!');
        // Checked again, both come back with new IDs, each the replacement of both.
        let back = e02(vec![lyric(9, 165_060), lyric(10, 200_000), snacks(3)]);
        let effects = send(&mut m, &mut s, back, now());
        send(&mut m, &mut s, taken(effects), now());
        let reworded = format!("{FIXED}!");
        assert_eq!(
            decided(&key(&mut m, &mut s, KeyCode::Enter)),
            [
                (9, State::Accepted, Some(reworded.as_str())),
                (10, State::Accepted, Some(reworded.as_str()))
            ]
        );
    }

    #[test]
    fn a_member_edit_ends_once_a_recheck_hides_it() {
        let mut m = sample();
        let mut s = Screen::default();
        // Under Pending, the lyric row expanded shows E02's finding 2 as its one member.
        decide_as(&mut m, &[1, 4], State::Accepted, None);
        m.filter = Filter::Only(State::Pending);
        m.expanded.insert(0);
        m.selected = 1;
        assert_eq!(m.selected_entry(), Some(Entry::Member(0, 1)));
        press(&mut m, &mut s, 'e');
        press(&mut m, &mut s, '!');
        let back = e02(vec![finding(9, 2, TYPO, FIXED, 165_060), snacks(3)]);
        let effects = send(&mut m, &mut s, back, now());
        send(&mut m, &mut s, taken(effects), now());
        assert_eq!(m.entries(), [Entry::Row(1)]);
        assert_eq!((&m.editing, &s.editor), (&None, &None));
        assert_eq!(
            status(&m).as_deref(),
            Some("E02 was checked again; its finding changed")
        );
        assert_eq!(key(&mut m, &mut s, KeyCode::Enter), []);
    }

    #[test]
    fn in_the_editor_playback_keys_edit() {
        let mut m = sample();
        m.following = Some(true);
        let mut s = Screen::default();
        m.selected = 1;
        press(&mut m, &mut s, 'e');
        assert_eq!(key(&mut m, &mut s, KeyCode::Left), []);
        assert_eq!(press(&mut m, &mut s, ' '), []);
        assert_eq!(press(&mut m, &mut s, '.'), []);
        assert_eq!(press(&mut m, &mut s, 'F'), []);
        assert_eq!(
            s.editor.as_ref().map(|e| e.text.as_str()),
            Some("Let's have snacks together every day .F.")
        );
        assert_eq!(m.following, Some(true));
    }

    #[test]
    fn a_click_selects_the_entry_under_it() {
        let (mut m, mut s) = on_screen();
        key(&mut m, &mut s, KeyCode::Enter);
        // Row 0, its members E01 E02 E03, then row 1: y 3 is E02's member.
        assert_eq!(click(&mut m, &mut s, 5, 3, 0), []);
        assert_eq!(m.selected_entry(), Some(Entry::Member(0, 1)));
        // The border, the title, below the last entry, the detail pane: nothing.
        for (x, y) in [(0, 2), (5, 0), (5, 9), (70, 2)] {
            click(&mut m, &mut s, x, y, 1000);
            assert_eq!(m.selected_entry(), Some(Entry::Member(0, 1)), "{x},{y}");
        }
    }

    #[test]
    fn a_click_lands_on_the_entry_drawn_there_when_the_list_is_scrolled() {
        let mut m = subcheck_core::review::model::tests_support::many(30);
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(110, 20), now());
        key(&mut m, &mut s, KeyCode::End);
        // 17 rows, ending at entry 29: entry 13 is on the first row.
        assert_eq!(s.scroll, 13);
        click(&mut m, &mut s, 5, 1, 0);
        assert_eq!(m.selected, 13);
        click(&mut m, &mut s, 5, 17, 1000);
        assert_eq!(m.selected, 29);
    }

    #[test]
    fn the_first_click_lands_on_the_row_drawn_there_when_review_opens_scrolled() {
        // Review opened on the first pending row, entry 25, before any message: the screen it
        // first draws is scrolled to show it.
        let mut m = subcheck_core::review::model::tests_support::many(30);
        let mut s = Screen::default();
        m.selected = 25;
        s.set_area(&m, Rect::new(0, 0, 110, 20));
        assert_eq!(s.scroll, 9);
        click(&mut m, &mut s, 5, 1, 0);
        assert_eq!(m.selected, 9);
    }

    #[test]
    fn a_double_click_opens_and_a_slow_or_moved_one_does_not() {
        let (mut m, mut s) = on_screen();
        let opens = |effects: Vec<Effect>| matches!(effects[..], [Effect::Task(Task::Stamp(_))]);
        assert_eq!(click(&mut m, &mut s, 5, 2, 0), []);
        assert!(opens(click(&mut m, &mut s, 5, 2, 500)), "within 500 ms");
        assert_eq!(m.selected_entry(), Some(Entry::Row(1)));
        // A third click starts over.
        assert_eq!(click(&mut m, &mut s, 5, 2, 600), []);
        // Too slow.
        assert_eq!(click(&mut m, &mut s, 5, 2, 2000), []);
        assert_eq!(click(&mut m, &mut s, 5, 2, 2501), []);
        // Two rows.
        assert_eq!(click(&mut m, &mut s, 5, 1, 4000), []);
        assert_eq!(click(&mut m, &mut s, 5, 2, 4100), []);
        // Something in between.
        assert_eq!(click(&mut m, &mut s, 5, 2, 6000), []);
        key(&mut m, &mut s, KeyCode::Char('f'));
        assert_eq!(click(&mut m, &mut s, 5, 2, 6100), []);
        // The clock stepped back between them (NTP, a resume): not a double-click.
        assert_eq!(click(&mut m, &mut s, 5, 2, 8000), []);
        assert_eq!(click(&mut m, &mut s, 5, 2, 7000), []);
    }

    // Space with no video of review's open opens the finding as o does, and it will play.
    #[test]
    fn space_with_no_video_opens_the_finding_to_play() {
        let mut m = sample();
        let mut s = Screen::default();
        let effects = press(&mut m, &mut s, ' ');
        assert!(
            matches!(effects[..], [Effect::Task(Task::Stamp(_))]),
            "{effects:?}"
        );
        assert!(matches!(m.status, Some(Status::Opening { play: true, .. })));
    }

    fn open_video(m: &mut Review, s: &mut Screen, paused: bool) {
        let effects = press(m, s, 'o');
        let [Effect::Task(Task::Stamp(moment))] = &effects[..] else {
            panic!("{effects:?}");
        };
        let effects = send(
            m,
            s,
            Input::Stamped {
                moment: moment.clone(),
                stamp: Some((1, now())),
            },
            now(),
        );
        assert!(
            matches!(effects[..], [Effect::Player(PlayerCommand::Open { .. })]),
            "{effects:?}"
        );
        send(m, s, Input::Opened(Ok(Opened { paused })), now());
    }

    #[test]
    fn f_cancels_a_follow_then_catches_up_when_turned_back_on() {
        let mut m = sample();
        let mut s = Screen::default();
        send(
            &mut m,
            &mut s,
            Input::Action(Action::SetFollowing(true)),
            now(),
        );
        open_video(&mut m, &mut s, true);
        assert_eq!(press(&mut m, &mut s, 'j'), []);
        assert_eq!(m.selected_entry(), Some(Entry::Row(1)));
        let due = now() + SignedDuration::from_millis(250);
        assert_eq!(m.wake(), Some(due));

        assert_eq!(press(&mut m, &mut s, 'F'), []);
        assert_eq!(
            status(&m).as_deref(),
            Some("the video stays put; o or a double-click shows a row")
        );
        assert_eq!(m.following, Some(false));
        assert_eq!(m.wake(), None);
        assert_eq!(send(&mut m, &mut s, Msg::Wake, due), []);

        let on = due + SignedDuration::from_millis(1);
        assert_eq!(send(&mut m, &mut s, Msg::Key(KeyCode::Char('F')), on), []);
        let follows = Some("the video follows the selection");
        assert_eq!(status(&m).as_deref(), follows);
        assert_eq!(m.following, Some(true));
        assert_eq!(m.wake(), Some(on));
        let effects = send(&mut m, &mut s, Msg::Wake, on);
        let [Effect::Task(Task::Stamp(moment))] = &effects[..] else {
            panic!("{effects:?}");
        };
        assert_eq!(moment.file, path(2));
        let effects = send(
            &mut m,
            &mut s,
            Input::Stamped {
                moment: moment.clone(),
                stamp: Some((1, on)),
            },
            on,
        );
        assert!(
            matches!(
                effects[..],
                [Effect::Player(PlayerCommand::Open {
                    existing_only: true,
                    play: false,
                    ..
                })]
            ),
            "{effects:?}"
        );
        send(
            &mut m,
            &mut s,
            Input::Opened(Ok(Opened { paused: true })),
            on,
        );
        assert_eq!(status(&m).as_deref(), follows);
    }

    #[test]
    fn f_also_toggles_following_in_the_files_pane() {
        let mut m = sample();
        let mut s = Screen::default();
        send(
            &mut m,
            &mut s,
            Input::Action(Action::SetFollowing(true)),
            now(),
        );
        key(&mut m, &mut s, KeyCode::Tab);
        assert_eq!(m.pane, Pane::Files);
        press(&mut m, &mut s, 'F');
        assert_eq!(m.following, Some(false));
    }

    #[test]
    fn a_question_takes_f_without_toggling_following() {
        let mut m = sample();
        let mut s = Screen::default();
        m.following = Some(true);
        m.confirm = Some(Confirm::Apply);
        assert_eq!(press(&mut m, &mut s, 'F'), []);
        assert_eq!(m.confirm, None);
        assert_eq!(m.following, Some(true));
    }

    #[test]
    fn two_spaces_with_following_off_pause_then_open_the_selected_row() {
        let mut m = sample();
        let mut s = Screen::default();
        send(
            &mut m,
            &mut s,
            Input::Action(Action::SetFollowing(true)),
            now(),
        );
        press(&mut m, &mut s, 'F');
        open_video(&mut m, &mut s, false);
        assert_eq!(press(&mut m, &mut s, 'j'), []);
        assert_eq!(m.wake(), None);
        assert_eq!(
            press(&mut m, &mut s, ' '),
            [Effect::Player(PlayerCommand::Playback(Playback::Pause))]
        );
        // The next key sees the pause reply because the loop runs playback effects before reading it.
        assert_eq!(
            send(
                &mut m,
                &mut s,
                Input::Played(Ok(PlayState {
                    paused: true,
                    at_ms: 10
                })),
                now(),
            ),
            []
        );
        let effects = press(&mut m, &mut s, ' ');
        let [Effect::Task(Task::Stamp(moment))] = &effects[..] else {
            panic!("{effects:?}");
        };
        assert_eq!(moment.file, path(2));
        let opened = send(
            &mut m,
            &mut s,
            Input::Stamped {
                moment: moment.clone(),
                stamp: Some((1, now())),
            },
            now(),
        );
        assert!(
            matches!(
                &opened[..],
                [Effect::Player(PlayerCommand::Open {
                    moment: opened, existing_only: false, play: true, ..
                })] if opened == moment
            ),
            "{opened:?}"
        );
    }

    #[test]
    fn a_wake_follows_only_the_final_selection_once_it_settles() {
        let mut m = tests_support::many(3);
        let mut s = Screen::default();
        let at = |ms| now() + SignedDuration::from_millis(ms);
        assert_eq!(
            send(
                &mut m,
                &mut s,
                Input::Action(Action::SetFollowing(true)),
                at(-1)
            ),
            []
        );
        let effects = send(&mut m, &mut s, Msg::Key(KeyCode::Char('o')), at(-1));
        let [Effect::Task(Task::Stamp(moment))] = &effects[..] else {
            panic!("{effects:?}");
        };
        assert_eq!(moment.file, path(1));
        let checked = Input::Stamped {
            moment: moment.clone(),
            stamp: Some((1, at(-1))),
        };
        let effects = send(&mut m, &mut s, checked, at(-1));
        assert!(
            matches!(effects[..], [Effect::Player(PlayerCommand::Open { .. })]),
            "{effects:?}"
        );
        send(
            &mut m,
            &mut s,
            Input::Opened(Ok(Opened { paused: true })),
            at(-1),
        );

        for (ms, row) in [(0, 1), (100, 2)] {
            assert_eq!(send(&mut m, &mut s, Msg::Key(KeyCode::Down), at(ms)), []);
            assert_eq!(m.selected_entry(), Some(Entry::Row(row)));
        }
        assert_eq!(send(&mut m, &mut s, Msg::Wake, at(349)), []);
        let effects = send(&mut m, &mut s, Msg::Wake, at(350));
        assert!(
            matches!(&effects[..], [Effect::Task(Task::Stamp(moment))] if moment.file == path(3)),
            "{effects:?}"
        );
        assert_eq!(s.ticks, 0);
    }

    #[test]
    fn a_double_click_survives_background_messages_between_its_clicks() {
        let opens = |effects: Vec<Effect>| matches!(effects[..], [Effect::Task(Task::Stamp(_))]);
        // The spinner's tick, which comes after 250 ms without a message while a job runs.
        let (mut m, mut s) = on_screen();
        assert_eq!(click(&mut m, &mut s, 5, 2, 0), []);
        send(&mut m, &mut s, Msg::Tick, now());
        assert!(opens(click(&mut m, &mut s, 5, 2, 300)), "a tick in between");
        let (mut m, mut s) = on_screen();
        assert_eq!(click(&mut m, &mut s, 5, 2, 0), []);
        assert_eq!(
            send(
                &mut m,
                &mut s,
                Msg::Wake,
                now() + SignedDuration::from_millis(250)
            ),
            []
        );
        assert!(opens(click(&mut m, &mut s, 5, 2, 300)), "a wake in between");
        // A file's findings, a row of them above the snacks row, which moves down a line: the
        // second click lands on it there.
        let (mut m, mut s) = on_screen();
        assert_eq!(click(&mut m, &mut s, 5, 2, 0), []);
        let msg = saved(
            &m,
            1,
            vec![finding(5, 1, "An erly line.", "An early line.", 1000)],
        );
        send(&mut m, &mut s, msg, now());
        assert_eq!(m.entries()[2], Entry::Row(2));
        assert!(opens(click(&mut m, &mut s, 5, 3, 300)), "a row in above it");
    }

    #[test]
    fn a_double_click_survives_its_file_being_checked_again() {
        let opens = |effects: Vec<Effect>| matches!(effects[..], [Effect::Task(Task::Stamp(_))]);
        let (mut m, mut s) = on_screen();
        assert_eq!(click(&mut m, &mut s, 5, 2, 0), []);
        // E02 checked again: its snacks line, at y 2, comes back as finding 9.
        let snacks = finding(
            9,
            2,
            "Let's have snacks together everyday.",
            "Let's have snacks together every day.",
            894_190,
        );
        let view = Run {
            files: vec![tests_support::file(2)],
            findings: vec![finding(2, 2, TYPO, FIXED, 165_060), snacks],
            ..Run::default()
        };
        let back = Input::ReadBack {
            path: path(2),
            view: Ok(view),
            layout_replacements: [].into(),
        };
        send(&mut m, &mut s, back, now());
        assert!(
            opens(click(&mut m, &mut s, 5, 2, 300)),
            "its row, with finding 9"
        );
    }

    // Under a question, as a key but `y` does: the click lets it go and nothing else, and no
    // double-click starts from it, so the second click selects as a click of its own.
    #[test]
    fn a_click_under_a_question_only_lets_it_go() {
        let opens = |effects: &[Effect]| matches!(effects, [Effect::Task(Task::Stamp(_))]);
        let (mut m, mut s) = on_screen();
        m.confirm = Some(Confirm::Apply);
        m.status = Some(Status::Opened { paused: true });
        assert_eq!(click(&mut m, &mut s, 5, 2, 0), []);
        assert_eq!(m.confirm, None);
        assert_eq!(m.selected, 0);
        assert_eq!(status(&m).as_deref(), Some("opened in mpv, paused"));
        // A double-click under it: the first click lets it go, the second selects.
        m.confirm = Some(Confirm::Apply);
        assert_eq!(click(&mut m, &mut s, 5, 2, 1000), []);
        let second = click(&mut m, &mut s, 5, 2, 1300);
        assert!(!opens(&second), "{second:?}");
        assert_eq!(m.selected, 1);
        // That one starts a double-click: it is under no question.
        assert!(opens(&click(&mut m, &mut s, 5, 2, 1600)));
        // A file's row.
        key(&mut m, &mut s, KeyCode::Tab);
        m.confirm = Some(Confirm::Apply);
        assert_eq!(click(&mut m, &mut s, 5, 3, 3000), []);
        assert_eq!((m.confirm.clone(), m.file_selected), (None, 0));
    }

    // The terminal's own words for each question, which review's data must not move.
    #[test]
    fn each_question_is_asked_in_the_terminals_words() {
        let scan = |again| {
            Question::Quit(Stopping::Scan {
                done: 0,
                queued: 2,
                again,
            })
        };
        let quit = |kind, done, queued, at| {
            Question::Quit(Stopping::Apply {
                kind,
                done,
                queued,
                at,
            })
        };
        let on = |file: &str, stage| ApplyAt::On {
            file: file.into(),
            stage,
        };
        let before = |file: &str| ApplyAt::Before { file: file.into() };
        let apply = |fixes, files, applied| Question::Apply {
            fixes,
            files,
            applied,
        };
        for (q, said) in [
            (scan(0), "scan is on 0/2 — stop it and quit? y/n"),
            (
                scan(2),
                "scan is on 0/2 · 2 queued to check again — stop it and quit? y/n",
            ),
            (
                quit(ApplyKind::Apply, 1, 2, on("E02", Stage::Remux)),
                "apply is on E02 (remux), 1/2 — stop it and quit? y/n",
            ),
            (
                quit(ApplyKind::DryRun, 0, 1, on("E01", Stage::Plan)),
                "dry run is on E01 (plan), 0/1 — stop it and quit? y/n",
            ),
            (
                quit(ApplyKind::TracksOnly, 1, 2, on("E02", Stage::Plan)),
                "export is on E02 (plan), 1/2 — stop it and quit? y/n",
            ),
            (
                quit(ApplyKind::Check, 0, 1, on("E01", Stage::Check)),
                "check is on E01 (check), 0/1 — stop it and quit? y/n",
            ),
            (
                quit(ApplyKind::Apply, 0, 0, ApplyAt::Starting),
                "apply is starting — stop it and quit? y/n",
            ),
            (
                quit(ApplyKind::DryRun, 0, 2, before("E01")),
                "dry run is starting E01, 0/2 — stop it and quit? y/n",
            ),
            (
                quit(ApplyKind::Apply, 2, 2, ApplyAt::Finishing),
                "apply is finishing, 2/2 — stop it and quit? y/n",
            ),
            (
                Question::Recheck {
                    label: "E02".into(),
                    backend: "claude".into(),
                },
                "check E02 again with claude? y/n",
            ),
            (
                apply(2, 2, 1),
                "apply 2 fixes in 2 files (1 applied already), keeping each .orig? y/n",
            ),
            (
                apply(1, 1, 0),
                "apply 1 fix in 1 file, keeping each .orig? y/n",
            ),
        ] {
            assert_eq!(asked(&q), said);
        }
    }

    // The question first, over a message that came while it was open.
    #[test]
    fn the_status_line_asks_the_open_question_over_reviews_message() {
        let mut m = scanning();
        m.status = Some(Status::Opened { paused: true });
        m.confirm = Some(Confirm::Quit);
        assert_eq!(
            status(&m).as_deref(),
            Some("scan is on 0/2 — stop it and quit? y/n")
        );
        m.confirm = None;
        assert_eq!(status(&m).as_deref(), Some("opened in mpv, paused"));
    }

    #[test]
    fn the_wheel_moves_the_selection_over_the_list_and_scrolls_the_detail() {
        let (mut m, mut s) = on_screen();
        wheel(&mut m, &mut s, Mouse::WheelDown, 10, 5);
        assert_eq!(m.selected, 1);
        wheel(&mut m, &mut s, Mouse::WheelUp, 10, 5);
        assert_eq!(m.selected, 0);
        // The ×3 row's detail is 11 lines: the wheel stops with the last one on top.
        for _ in 0..5 {
            wheel(&mut m, &mut s, Mouse::WheelDown, 70, 5);
        }
        assert_eq!(s.detail_scroll, 10);
        wheel(&mut m, &mut s, Mouse::WheelUp, 70, 5);
        assert_eq!(s.detail_scroll, 7);
        // A new selection starts at the top.
        key(&mut m, &mut s, KeyCode::Down);
        assert_eq!(s.detail_scroll, 0);
    }

    #[test]
    fn a_detail_that_got_shorter_is_scrolled_back_to_its_last_line() {
        let (mut m, mut s) = on_screen();
        // Scrolled for a longer text: a decision or a filter can shorten it while the same entry
        // stays selected.
        s.detail_scroll = 100;
        send(
            &mut m,
            &mut s,
            Input::Played(Err(PlayerError::NotOpen)),
            now(),
        );
        assert_eq!(
            s.detail_scroll, 10,
            "the ×3 row's 11 lines, the last on top"
        );
    }

    #[test]
    fn question_mark_shows_the_keys_and_any_key_closes_them() {
        let (mut m, mut s) = on_screen();
        assert!(!s.help);
        press(&mut m, &mut s, '?');
        assert!(s.help);
        // Closing is all the key does: no decision.
        assert_eq!(press(&mut m, &mut s, 'a'), []);
        assert!(!s.help);
        assert_eq!(states(&m), [State::Pending; 4]);
        press(&mut m, &mut s, '?');
        m.following = Some(true);
        assert_eq!(press(&mut m, &mut s, 'F'), []);
        assert!(!s.help);
        assert_eq!(m.following, Some(true));
        press(&mut m, &mut s, '?');
        key(&mut m, &mut s, KeyCode::Esc);
        assert!(!s.help);
        // But `q` quits, as the box says.
        press(&mut m, &mut s, '?');
        press(&mut m, &mut s, 'q');
        assert!(m.should_quit);
        m.should_quit = false;
        // `? help` at the end of the status line opens them; a click anywhere closes them, and the
        // wheel does nothing under them.
        click(&mut m, &mut s, 105, 19, 0);
        assert!(s.help);
        wheel(&mut m, &mut s, Mouse::WheelDown, 10, 5);
        assert_eq!(m.selected, 0);
        click(&mut m, &mut s, 5, 2, 1000);
        assert!(!s.help);
        assert_eq!(m.selected, 0, "the click only closed them");
    }

    #[test]
    fn question_mark_lets_the_message_go_as_any_key_in_a_pane_does() {
        let mut m = sample();
        let mut s = Screen::default();
        m.status = Some(Status::Closed);
        press(&mut m, &mut s, '?');
        assert!(s.help);
        assert_eq!(m.status, None);
    }

    #[test]
    fn while_editing_only_the_editors_buttons_work() {
        let (mut m, mut s) = on_screen();
        m.selected = 1;
        press(&mut m, &mut s, 'e');
        assert_eq!(click(&mut m, &mut s, 5, 1, 0), []);
        wheel(&mut m, &mut s, Mouse::WheelUp, 5, 1);
        assert_eq!(click(&mut m, &mut s, 50, 19, 1000), [], "the text");
        assert_eq!(click(&mut m, &mut s, 98, 19, 1500), [], "the separator");
        assert_eq!(m.selected, 1);
        assert!(s.editor.is_some());
        // "⏎ accept · Esc cancel" at the end of the status line: Esc from x 100.
        click(&mut m, &mut s, 100, 19, 2000);
        assert!(s.editor.is_none());
        press(&mut m, &mut s, 'e');
        assert_eq!(
            decided(&click(&mut m, &mut s, 89, 19, 3000)),
            [(3, State::Accepted, None)]
        );
    }

    #[test]
    fn the_selection_keeps_its_place_on_screen_as_entries_come_and_go_above_it() {
        let mut m = tests_support::many(20);
        let mut s = Screen::default();
        // 12 lines: the status line and the list's border leave 9 rows.
        s.set_area(&m, Rect::new(0, 0, 120, 12));
        m.selected = 15;
        s.scroll = s.list_scroll(&m, s.area);
        let on_screen = m.selected - s.scroll;
        let e01 = tests_support::path(1);
        let first = m.run.findings[0].clone();
        let zero = tests_support::finding(100, 1, "Zero.", "Zero!", 500);
        let with_zero = Run {
            files: vec![tests_support::file(1)],
            findings: vec![first.clone(), zero],
            ..Run::default()
        };
        let read_back = |view| Input::ReadBack {
            path: e01.clone(),
            view: Ok(view),
            layout_replacements: [].into(),
        };
        send(&mut m, &mut s, read_back(with_zero), now());
        assert_eq!(m.selected, 16);
        assert_eq!(m.selected - s.scroll, on_screen);
        let without = Run {
            files: vec![tests_support::file(1)],
            findings: vec![first],
            ..Run::default()
        };
        send(&mut m, &mut s, read_back(without), now());
        assert_eq!(m.selected, 15);
        assert_eq!(m.selected - s.scroll, on_screen);
    }

    #[test]
    fn a_late_join_that_hides_a_row_above_the_selection_keeps_its_row_on_the_same_screen_line() {
        // Ten more rows, pending: the list is taller than the five rows the screen shows.
        let mut m = sample();
        let mut s = Screen::default();
        let more: Vec<subcheck_core::store::Finding> = (0..10_u64)
            .map(|n| {
                let line = format!("Line {n} has an erly typo.");
                finding(
                    10 + n,
                    3,
                    &line,
                    "Fixed.",
                    3_000_000 + 10_000 * i64::try_from(n).unwrap(),
                )
            })
            .collect();
        let view = tests_support::read_back(&m, 3, more);
        m.refresh(&path(3), view);
        decide_as(&mut m, &[1, 2, 4], State::Accepted, None);
        m.filter = Filter::Only(State::Pending);
        m.selected = 8;
        s.set_area(&m, Rect::new(0, 0, 100, 8));
        let line = |m: &Review, s: &Screen| m.selected - s.list_scroll(m, s.area);
        let selected = m.selected_entry();
        assert_eq!(line(&m, &s), 4, "scrolled to the bottom of the screen");
        // E04's lyric joins the decided lyric row: the row shows above the selection for a
        // moment, then the inherited decision hides it again.
        let msg = saved(&m, 4, vec![finding(30, 4, TYPO, FIXED, 165_060)]);
        let effects = send(&mut m, &mut s, msg, now());
        send(&mut m, &mut s, taken(effects), now());
        assert_eq!(m.selected_entry(), selected);
        assert_eq!(m.selected, 8);
        assert_eq!(line(&m, &s), 4, "the selected row did not move on screen");
    }

    #[test]
    fn c_in_the_findings_does_nothing() {
        let mut m = sample();
        let mut s = Screen::default();
        assert_eq!(press(&mut m, &mut s, 'c'), []);
        assert_eq!(m.confirm, None);
    }

    fn retime_finding_with_flagged(
        cue_count: usize,
        flagged_order: Vec<usize>,
    ) -> subcheck_core::store::Finding {
        use subcheck_core::asr::place::{CueFlag, PlaceSummary, PlacementClass};
        use subcheck_core::store::{Finding, RetimeCue, RetimeFix, RetimeTrackKind};

        let cues: Vec<RetimeCue> = (0..cue_count)
            .map(|i| {
                let start = i64::try_from(i).unwrap() * 2_000 + 1_000;
                RetimeCue {
                    block: i,
                    style: String::new(),
                    raw: format!("Dialogue line {i}"),
                    before_ns: (start * 1_000_000, (start + 1_000) * 1_000_000),
                    after_ns: ((start + 500) * 1_000_000, (start + 1_500) * 1_000_000),
                    old_start_ms: start,
                    old_end_ms: start + 1_000,
                    new_start_ms: start + 500,
                    new_end_ms: start + 1_500,
                    class: PlacementClass::WordOnly,
                    move_ms: 500,
                    text_preview: format!("Dialogue line {i}"),
                    flags: vec![CueFlag::LowConfWordOnly],
                }
            })
            .collect();
        Finding {
            id: 1,
            file: path(1),
            style: String::new(),
            original: "ASR retime: median 500 ms".into(),
            suggestion: format!("retime {cue_count} cues"),
            reason: "90% word match".into(),
            source: "asr".into(),
            occurrences: vec![],
            before: vec![],
            after: vec![],
            timing: None,
            retime: Some(Box::new(RetimeFix {
                track: 5,
                kind: RetimeTrackKind::Srt,
                block_count: cue_count,
                phase_ms: 0,
                untouched_blocks: 0,
                audio_track: 1,
                audio_name: "English Dub".into(),
                audio_language: "eng".into(),
                lead_ms: 150,
                summary: PlaceSummary {
                    total_cues: cue_count,
                    total_words: 50,
                    matched_words: 45,
                    word_match_pct: 90,
                    has_vad: true,
                    median_move_ms: 500,
                    p90_move_ms: 500,
                    max_move_ms: 500,
                    vad_confirmed: 0,
                    word_only: cue_count,
                    gap_filled: 0,
                    shifted: 0,
                    sound: 0,
                    flagged: flagged_order.len(),
                },
                cues,
                flagged_order,
                paired: vec![],
            })),
        }
    }

    #[test]
    fn stepping_retime_cues_clamps_and_resets_on_selection_change() {
        use std::collections::HashMap;

        let retime = retime_finding_with_flagged(4, vec![1, 2, 3]);
        let other = finding(2, 2, TYPO, FIXED, 10_000);
        let mut m = Review::new(
            Run {
                files: vec![tests_support::file(1), tests_support::file(2)],
                findings: vec![retime, other],
                ..Run::default()
            },
            HashMap::new(),
        );
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(110, 20), now());

        m.status = Some(Status::Closed);
        assert_eq!(s.retime_cue, 0);
        press(&mut m, &mut s, '}');
        assert_eq!(s.retime_cue, 1);
        assert_eq!(m.status, None);
        press(&mut m, &mut s, '}');
        assert_eq!(s.retime_cue, 2);
        press(&mut m, &mut s, '}');
        assert_eq!(s.retime_cue, 2, "clamped at flagged.len() - 1");

        press(&mut m, &mut s, '{');
        assert_eq!(s.retime_cue, 1);
        press(&mut m, &mut s, '{');
        assert_eq!(s.retime_cue, 0);
        press(&mut m, &mut s, '{');
        assert_eq!(s.retime_cue, 0, "clamped at 0");

        press(&mut m, &mut s, '}');
        assert_eq!(s.retime_cue, 1);
        key(&mut m, &mut s, KeyCode::Tab);
        assert_eq!(m.pane, Pane::Files);
        assert_eq!(s.retime_cue, 0, "resets when switching panes");

        key(&mut m, &mut s, KeyCode::Tab);
        assert_eq!(m.pane, Pane::Findings);
        press(&mut m, &mut s, '}');
        assert_eq!(s.retime_cue, 1);
        press(&mut m, &mut s, 'j');
        assert_eq!(m.selected, 1);
        assert_eq!(s.retime_cue, 0, "resets when moving to another finding");
    }

    #[test]
    fn stepping_retime_cues_scrolls_detail_pane_to_keep_focused_cue_visible() {
        use std::collections::HashMap;

        let cue_count = 14;
        let retime = retime_finding_with_flagged(cue_count, (0..cue_count).collect());
        let mut m = Review::new(
            Run {
                files: vec![tests_support::file(1)],
                findings: vec![retime],
                ..Run::default()
            },
            HashMap::new(),
        );
        let mut s = Screen::default();
        send(&mut m, &mut s, Msg::Resize(110, 16), now());

        let detail = layout::panes(s.area).detail;
        let width = detail.width.saturating_sub(2);
        let view_height = usize::from(detail.height.saturating_sub(2));
        assert!(view_height > 0);
        assert_eq!(s.detail_scroll, 0);

        let assert_visible = |m: &Review, s: &Screen| {
            let (start_row, end_row) =
                view::retime_cue_rows(m, s.spinner(), s.retime_cue, width).unwrap();
            let top = usize::from(s.detail_scroll);
            assert!(
                start_row >= top && end_row <= top + view_height,
                "cue {} ({start_row}..{end_row}) outside viewport {top}..{}",
                s.retime_cue,
                top + view_height
            );
        };

        // Step down past the fold to the last flagged cue.
        for _ in 1..cue_count {
            press(&mut m, &mut s, '}');
            assert_visible(&m, &s);
        }
        let scrolled_down = s.detail_scroll;
        assert!(
            scrolled_down > 0,
            "expected detail_scroll to move down past the fold"
        );

        // Step back up to the first flagged cue.
        for _ in 1..cue_count {
            press(&mut m, &mut s, '{');
            assert_visible(&m, &s);
        }
        assert!(
            s.detail_scroll < scrolled_down,
            "expected detail_scroll ({}) to move back up from {scrolled_down}",
            s.detail_scroll
        );
    }
}
