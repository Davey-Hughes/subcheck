//! `subcheck review`: accept, reject or reword each finding of a run, with a key that opens the
//! moment in mpv. This is its screen, the terminal's UI over review's core
//! (`subcheck_core::review`): `keymap` and `screen` turn the terminal's keys and clicks into the
//! core's actions, `view` draws it, and `run_effect` runs what the core asks for, a task through
//! the core's runner and a player command on mpv.

pub mod files;
pub mod keymap;
pub mod layout;
pub mod screen;
pub mod view;

use std::collections::{HashMap, VecDeque};
use std::io::{self, IsTerminal, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use anyhow::Context;
use crossterm::cursor::Show;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    MouseButton, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use jiff::Timestamp;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};

use crate::mpv::{self, Player};
use crate::out::Escaped;
use jobs::JobEnd;
use model::Review;
use progress::Scan;
use runner::Runner;
use screen::{Mouse, Msg, Screen};
use subcheck_core::group;
use subcheck_core::player::{PlayerCommand, PlayerError};
use subcheck_core::review::status::Status;
use subcheck_core::review::{jobs, model, progress, runner, update};
use subcheck_core::scan;
use subcheck_core::store::{Run, Store};
use update::{Action, Effect, Input};

/// A terminal event as a `Msg`. Ctrl and Alt chords never reach the plain-key handlers, so Ctrl+C
/// quits instead of reading as `c`; with the mouse they are ignored.
pub fn map_event(ev: &Event) -> Option<Msg> {
    let k = match ev {
        Event::Key(k) => k,
        Event::Mouse(me) => {
            if me
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            {
                return None;
            }
            let kind = match me.kind {
                MouseEventKind::Down(MouseButton::Left) => Mouse::Click,
                MouseEventKind::ScrollUp => Mouse::WheelUp,
                MouseEventKind::ScrollDown => Mouse::WheelDown,
                _ => return None,
            };
            return Some(Msg::Mouse(kind, me.column, me.row));
        }
        Event::Resize(w, h) => return Some(Msg::Resize(*w, *h)),
        _ => return None,
    };
    if k.kind != KeyEventKind::Press {
        return None;
    }
    if k.modifiers.contains(KeyModifiers::CONTROL) {
        return match k.code {
            KeyCode::Char('c' | 'd') => Some(Msg::Interrupt),
            KeyCode::Char('u') => Some(Msg::KillLine),
            _ => None,
        };
    }
    if k.modifiers.contains(KeyModifiers::ALT) {
        return None;
    }
    Some(Msg::Key(k.code))
}

/// The next event from `read` that is a `Msg`. With the mouse captured, every movement of the
/// pointer is an event too; reading past those here saves a redraw for each.
fn next_msg(mut read: impl FnMut() -> io::Result<Event>) -> io::Result<Msg> {
    loop {
        if let Some(msg) = map_event(&read()?) {
            return Ok(msg);
        }
    }
}

/// Read the terminal on a thread of its own, each key, click or resize sent as its `Msg`. A
/// terminal that cannot be read ends the screen (`Input::Fatal`), and so does a panic: with this
/// thread gone no key reaches the loop, `q` and Ctrl+C among them.
fn input(tx: Sender<Msg>) -> io::Result<()> {
    std::thread::Builder::new()
        .name("input".into())
        .spawn(move || {
            let read = panic::catch_unwind(AssertUnwindSafe(|| {
                loop {
                    let msg = next_msg(event::read).unwrap_or_else(|e| {
                        Input::Fatal(format!("reading the terminal: {e}")).into()
                    });
                    let fatal = matches!(msg, Msg::Input(Input::Fatal(_)));
                    if tx.send(msg).is_err() || fatal {
                        return;
                    }
                }
            }));
            if let Err(panic) = read {
                let _ = tx.send(
                    Input::Fatal(format!(
                        "reading the terminal panicked: {}",
                        jobs::panic_text(panic.as_ref())
                    ))
                    .into(),
                );
            }
        })?;
    Ok(())
}

/// Run one effect and say how it went: a task through `runner`, a player command on mpv. A disk
/// check says nothing here: the runner hands it to a lane of its own, whose answer comes later
/// through the loop's channel, as a job's do.
pub fn run_effect(effect: Effect, runner: &mut Runner<Msg>, player: &mut Player) -> Option<Input> {
    Some(match effect {
        Effect::Task(task) => return runner.run(task),
        Effect::Player(PlayerCommand::Open {
            moment,
            how,
            options,
            play,
            force_pause,
            existing_only,
        }) => {
            if existing_only {
                match player.open_existing(&moment, how, &options, play, force_pause) {
                    Err(PlayerError::NotOpen | PlayerError::NoFile | PlayerError::HungUp) => {
                        Input::FollowFoundNoVideo
                    }
                    result => Input::Opened(result),
                }
            } else {
                Input::Opened(player.open(&moment, how, &options, play, force_pause))
            }
        }
        Effect::Player(PlayerCommand::Playback(p)) => played(player.playback(p)),
        Effect::Player(PlayerCommand::Close) => Input::Closed(player.close()),
    })
}

/// A playback key's result as the input core takes: a pause for a file still opening is a
/// report of how the open lands, since the Open's own report said what it could not yet know.
fn played(result: Result<mpv::Played, PlayerError>) -> Input {
    match result {
        Ok(mpv::Played::At(at)) => Input::Played(Ok(at)),
        Ok(mpv::Played::Opening(opened)) => Input::Opened(Ok(opened)),
        Err(e) => Input::Played(Err(e)),
    }
}

/// Restores the terminal on every exit path: normal return, `?`, or panic; and, registered with
/// `group`, when a signal ends subcheck (`kill`, `timeout`, the session's end), whose default
/// action would leave the user's shell in a raw terminal on the alternate screen.
struct TerminalGuard(Option<group::Restoring>);

impl TerminalGuard {
    fn enter() -> io::Result<TerminalGuard> {
        stop_in_background();
        let entered = group::restoring(
            || {
                enable_raw_mode()?;
                if let Err(e) = execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture) {
                    leave();
                    return Err(e);
                }
                Ok(())
            },
            leave_by_signal,
        )?;
        Ok(TerminalGuard(Some(entered)))
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        // Left and forgotten with no signal between: one that came first has left already, and
        // ends subcheck before this does so again.
        if let Some(entered) = self.0.take() {
            entered.forget_after(leave);
        }
    }
}

/// Stop here, by the terminal's SIGTTOU, when subcheck is not in its foreground group (`subcheck
/// review &`, or `timeout` in a script), until it is brought there: the terminal's modes are set to
/// what they are. The screen's first change would stop it as well, but with the signals taken: a
/// SIGTERM could then not end it, each SIGCONT only letting it try that change, and stop, again.
/// So a command that runs another before its screen opens, which takes them too, calls this first.
pub fn stop_in_background() {
    let out = io::stdout();
    if let Ok(modes) = tcgetattr(&out) {
        let _ = tcsetattr(&out, OptionalActions::Now, &modes);
    }
}

/// The terminal as it was: no raw mode, no mouse capture, the main screen.
fn leave() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), DisableMouseCapture, LeaveAlternateScreen);
}

/// [`leave`], for a signal that ends subcheck while the screen is up: run on a thread of the
/// signal's, while the screen's own may be drawing. The cursor, which a draw hides and the
/// screen's `Terminal` shows again only when it is dropped, is shown here. And stdout is held from
/// here on: what the screen's thread goes on to draw, in the moment before subcheck dies, would
/// land on the main screen, in the user's shell.
fn leave_by_signal() {
    let mut out = io::stdout().lock();
    let _ = disable_raw_mode();
    let _ = execute!(out, DisableMouseCapture, LeaveAlternateScreen, Show);
    std::mem::forget(out);
}

/// What review's screen opens on.
#[allow(clippy::large_enum_variant)] // one per process, moved once: a box would save nothing
pub enum Open {
    /// A run, as `subcheck review` names it, put together from the store.
    View(Run),
    /// A scan, as `subcheck scan` planned it: the screen runs it, on the run it records under. `paths`
    /// are the arguments it was given, for the command that finishes it if it is stopped;
    /// `warnings`, what planning it wrote to the terminal (see [`Tee`]), which the screen covers.
    Scan {
        plan: scan::Plan,
        opts: scan::Options,
        paths: Vec<PathBuf>,
        warnings: Vec<String>,
    },
}

/// A log passed on to `inner` as it is written, and kept line by line: what `scan` warns of before
/// its screen opens stays on the terminal, and the screen, which covers it, can say so too.
pub struct Tee<W> {
    inner: W,
    /// What is written after the last newline.
    partial: Vec<u8>,
    lines: Vec<String>,
}

impl<W: Write> Tee<W> {
    pub fn new(inner: W) -> Tee<W> {
        Tee {
            inner,
            partial: Vec::new(),
            lines: Vec::new(),
        }
    }

    /// Each whole line written, without its newline.
    pub fn into_lines(self) -> Vec<String> {
        self.lines
    }
}

impl<W: Write> Write for Tee<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // Kept as far as `inner` took it, so the two never differ.
        let n = self.inner.write(buf)?;
        self.partial.extend_from_slice(&buf[..n]);
        while let Some(end) = self.partial.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=end).collect();
            self.lines
                .push(String::from_utf8_lossy(&line[..end]).into_owned());
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// What the status line opens with: the first of what `scan` warned of before the screen covered
/// it, and how many warnings are more. A message as others are, until the next key.
fn opening_status(warnings: &[String]) -> Option<Status> {
    let (first, rest) = warnings.split_first()?;
    Some(Status::Warned {
        first: first.clone(),
        more: rest.len(),
    })
}

/// How long the loop waits for a message while a job runs, or `o`'s file check waits, before the
/// spinner turns.
const TICK: Duration = Duration::from_millis(250);

/// The review the screen opens on: `run`, with no file notes yet, and what review asks for first
/// ([`update::first_effects`]): the notes, which a lane checks while the screen is up, so that a
/// share that does not answer holds neither the screen shut nor a key. `karaoke`: apply re-spaces
/// per-letter karaoke; `warnings`, what planning a scan warned of ([`opening_status`]).
fn opening_review(run: Run, karaoke: bool, warnings: &[String]) -> (Review, Vec<Effect>) {
    let mut model = Review::new(run, HashMap::new());
    model.karaoke = karaoke;
    model.status = opening_status(warnings);
    update::update(
        &mut model,
        Input::Action(Action::SetFollowing(true)),
        Timestamp::now(),
    );
    let first = update::first_effects(&mut model);
    (model, first)
}

/// What [`run`] fails with when stdout is not a terminal.
const NO_TERMINAL: &str = "review's screen needs a terminal, and stdout is not one: \
                           `subcheck list` prints the findings";

/// Open the screen on `open`, writing decisions through `store`. `state` is the state directory,
/// where mpv's socket goes when there is no runtime directory, and apply writes the fixed tracks.
/// `karaoke`: the screen's apply re-spaces per-letter karaoke. Exit status 1 when a scan or an
/// apply failed, or a file in one did. A run with no findings is said on stdout, and no screen
/// opens; one with findings needs stdout to be a terminal, and fails before the screen without.
pub fn run(open: Open, store: Store, state: &Path, karaoke: bool) -> anyhow::Result<ExitCode> {
    let (run, scanning, warnings) = match open {
        Open::View(run) => (run, None, Vec::new()),
        Open::Scan {
            plan,
            opts,
            paths,
            warnings,
        } => (
            runner::opening(&store, &plan).context("reading the run")?,
            Some((plan, opts, paths)),
            warnings,
        ),
    };
    if run.findings.is_empty() && scanning.is_none() {
        // A reader that has gone has what it wanted, as `list`'s has.
        crate::out::print_text(&format!("No findings in {}.\n", run.called()))
            .context("writing to stdout")?;
        return Ok(ExitCode::SUCCESS);
    }
    // The screen is drawn on stdout. Sent to a file or a pipe (`subcheck review > out.txt`), its
    // escape sequences would be written there, and the terminal left raw behind a screen no one
    // sees. The keys need no such check: with stdin not a terminal they are read from /dev/tty.
    if !io::stdout().is_terminal() {
        anyhow::bail!(NO_TERMINAL);
    }
    let mut player = Player::new("mpv", mpv::socket_path(state));
    let (mut model, first) = opening_review(run, karaoke, &warnings);

    // The terminal is restored should the screen's own thread panic. A job's panic comes to the
    // loop as `Input::Fatal`, which ends the screen in order.
    let screen_thread = std::thread::current().id();
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == screen_thread {
            leave();
        }
        prev_hook(info);
    }));
    let guard = TerminalGuard::enter().context("entering the alternate screen")?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let size = terminal.size()?;
    // With no scan, the status line opens on what the run's LLM calls cost (`Screen::show_cost`).
    let mut screen = Screen::default();
    screen.set_area(&model, Rect::new(0, 0, size.width, size.height));
    // The runner keeps a sender of its own, for the jobs `c`, `A` and `D` start: the channel
    // cannot close while the screen runs, and each job says why it ends before it does
    // (`Input::ScanEnded`, `Input::ApplyEnded`, `Input::Fatal`), as the input thread does.
    let (tx, rx) = mpsc::channel();
    if let Some((plan, opts, paths)) = scanning {
        // Running from the start, so a `q` before the scan's first word still asks.
        let name = model.run.name.clone();
        let resume = progress::resume_command(&name, &paths);
        model.progress.start(&name, resume, opts.into.is_some());
        let scans = store.reopen()?;
        jobs::scan(plan, opts, scans, tx.clone()).context("starting the scan")?;
    }
    let mut runner = Runner::new(store, state.to_path_buf(), tx.clone());
    // A scan may be running from here, so every way out goes through the teardown below, which
    // ends its LLM calls: an input thread that does not start, the loop's error, and a panic on
    // this thread, caught here (the hook has restored the terminal) and resumed once they are
    // ended. Not a drop guard: one made here would end the groups before `player`, made earlier,
    // let go of its own.
    let looped = match input(tx.clone()) {
        Ok(()) => panic::catch_unwind(AssertUnwindSafe(|| {
            screen_loop(
                &mut terminal,
                &mut model,
                &mut screen,
                first,
                &rx,
                &mut runner,
                &mut player,
            )
        })),
        Err(e) => Ok(Err(e).context("reading the terminal")),
    };
    drop(terminal);
    drop(guard);
    // The mpv this review started is closed, and its registration let go, before `group::end`: one
    // let go after it would wait forever.
    drop(player);
    if model.ending(false).groups {
        group::end();
    }
    let looped = looped.unwrap_or_else(|panic| panic::resume_unwind(panic));
    outcome(
        &mut model,
        looped,
        &mut Escaped(io::stdout().lock()),
        &mut Escaped(io::stderr().lock()),
    )
}

/// What the terminal gets as the screen ends, and the exit status. On an error (the loop's, or the
/// model's fatal one), the error, returned; a job it stopped says first how far it got and the
/// command that finishes it. Otherwise the outro on `err`, then the decisions' counts on `out`:
/// exit status 1 when any scan or apply the screen ran failed, or a file in it did.
fn outcome(
    model: &mut Review,
    looped: anyhow::Result<()>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> anyhow::Result<ExitCode> {
    if model.ending(looped.is_err()).outro {
        for line in model.outro() {
            writeln!(err, "{line}")?;
        }
    }
    if let Some(e) = looped
        .err()
        .or_else(|| model.fatal.take().map(anyhow::Error::msg))
    {
        return Err(e);
    }
    let (pending, accepted, rejected) = model.counts();
    writeln!(
        out,
        "{}: {accepted} accepted, {rejected} rejected, {pending} pending",
        model.run.called()
    )?;
    let failed = model.progress.earlier_failed
        || model.progress.failed > 0
        || matches!(model.progress.scan, Scan::Ended(JobEnd::Failed(_)))
        || model.progress.apply_failed();
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// Run review's `first` effects, then draw, take the next message, update, and run the effects,
/// until the model quits.
fn screen_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    model: &mut Review,
    screen: &mut Screen,
    first: Vec<Effect>,
    rx: &mpsc::Receiver<Msg>,
    runner: &mut Runner<Msg>,
    player: &mut Player,
) -> anyhow::Result<()> {
    run_effects(first, model, screen, runner, player);
    while !model.should_quit {
        terminal.draw(|f| view::view(model, screen, f))?;
        let msg = receive(rx, ticking(model), follow_deadline(model));
        let effects = screen::update(model, screen, msg, Timestamp::now());
        // Show what is about to happen (`opening E02 at …`) before an effect holds the loop:
        // starting mpv can take seconds. With an Open among the effects the spinner stays in this
        // frame (`Screen::open_follows`): the file check has answered, but the wait goes on until
        // mpv has opened, and a line without the spinner would read as an open already done.
        if !effects.is_empty() {
            terminal.draw(|f| view::view(model, screen, f))?;
        }
        run_effects(effects, model, screen, runner, player);
    }
    Ok(())
}

/// Run `effects` in order, and the effects each one's input leads to after them. A disk check
/// gives no input here: its answer comes later, through the loop's channel.
fn run_effects(
    effects: Vec<Effect>,
    model: &mut Review,
    screen: &mut Screen,
    runner: &mut Runner<Msg>,
    player: &mut Player,
) {
    let mut queue: VecDeque<Effect> = effects.into();
    while let Some(effect) = queue.pop_front() {
        let Some(input) = run_effect(effect, runner, player) else {
            continue;
        };
        queue.extend(screen::update(
            model,
            screen,
            input.into(),
            jiff::Timestamp::now(),
        ));
    }
}

/// Whether the loop ticks, so that the spinner turns: while a job runs, while `o`'s file check
/// waits and while `v`'s view is read, which on a share that does not answer go on until it does.
/// Only a job makes `q` ask first (`Progress::busy`): quitting leaves a check or a read to end on
/// its own, and loses nothing.
fn ticking(model: &Review) -> bool {
    model.progress.busy() || model.stamping.is_some() || model.switching.is_some()
}

fn follow_deadline(model: &Review) -> Option<Timestamp> {
    // Only the explicit first open can launch mpv; leave the deadline armed until it succeeds.
    if model.shown { model.wake() } else { None }
}

/// How long to wait for a message, and what to return if none comes: a wake at review's deadline
/// or a spinner tick, whichever is first. A wake wins a tie.
fn next_wait(tick: bool, wake: Option<Timestamp>, now: Timestamp) -> Option<(Duration, Msg)> {
    if let Some(due) = wake {
        let wait = if due <= now {
            Duration::ZERO
        } else {
            due.duration_since(now).unsigned_abs()
        };
        if !tick || wait <= TICK {
            return Some((wait, Msg::Wake));
        }
    }
    tick.then_some((TICK, Msg::Tick))
}

/// The loop's next message. A wake already due comes before queued messages, which could otherwise
/// keep it waiting. The runner holds a `Sender` of its own (for the jobs `c`, `A` and `D` start),
/// so the channel cannot close while the screen runs; a disconnect is fatal, a backstop: each job
/// (the input thread, each scan and apply) reports why it ends before it does
/// (`Input::Fatal`, `Input::ScanEnded`, `Input::ApplyEnded`), and with the input thread gone no
/// key can quit.
fn receive(rx: &mpsc::Receiver<Msg>, tick: bool, wake: Option<Timestamp>) -> Msg {
    let got = match next_wait(tick, wake, Timestamp::now()) {
        Some((Duration::ZERO, timed_out)) => return timed_out,
        Some((wait, timed_out)) => match rx.recv_timeout(wait) {
            Err(mpsc::RecvTimeoutError::Timeout) => return timed_out,
            got => got.ok(),
        },
        None => rx.recv().ok(),
    };
    got.unwrap_or_else(|| Input::Fatal("the screen's input stopped".into()).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Instant;

    use crossterm::event::{KeyEvent, MouseEvent};
    use model::FileNote;
    use subcheck_core::apply;
    use subcheck_core::player::{How, Opened};
    use subcheck_core::review::checks::Stat;
    use update::Task;

    #[test]
    fn keys_map_to_msgs_and_chords_do_not_leak() {
        let key = |code, mods| Event::Key(KeyEvent::new(code, mods));
        assert_eq!(
            map_event(&key(KeyCode::Char('a'), KeyModifiers::NONE)),
            Some(Msg::Key(KeyCode::Char('a')))
        );
        assert_eq!(
            map_event(&key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(Msg::Interrupt)
        );
        assert_eq!(
            map_event(&key(KeyCode::Char('d'), KeyModifiers::CONTROL)),
            Some(Msg::Interrupt)
        );
        assert_eq!(
            map_event(&key(KeyCode::Char('u'), KeyModifiers::CONTROL)),
            Some(Msg::KillLine)
        );
        // Ctrl+A is not `a`: it must not accept.
        assert_eq!(
            map_event(&key(KeyCode::Char('a'), KeyModifiers::CONTROL)),
            None
        );
        assert_eq!(map_event(&key(KeyCode::Char('a'), KeyModifiers::ALT)), None);
        let release = Event::Key(KeyEvent::new_with_kind(
            KeyCode::Char('a'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        ));
        assert_eq!(map_event(&release), None);
        assert_eq!(map_event(&Event::Resize(80, 24)), Some(Msg::Resize(80, 24)));
        assert_eq!(map_event(&Event::FocusGained), None);
    }

    #[test]
    fn events_that_mean_nothing_are_read_past_without_a_redraw() {
        let moved = Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: 7,
            row: 3,
            modifiers: KeyModifiers::NONE,
        });
        let j = Event::Key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        let mut events = vec![moved.clone(), moved, Event::FocusGained, j].into_iter();
        let mut reads = 0;
        let msg = next_msg(|| {
            reads += 1;
            Ok(events.next().unwrap())
        });
        assert_eq!(msg.unwrap(), Msg::Key(KeyCode::Char('j')));
        assert_eq!(reads, 4);
    }

    #[test]
    fn left_clicks_and_the_wheel_map_to_msgs() {
        let mouse = |kind, modifiers| {
            Event::Mouse(MouseEvent {
                kind,
                column: 7,
                row: 3,
                modifiers,
            })
        };
        let none = KeyModifiers::NONE;
        assert_eq!(
            map_event(&mouse(MouseEventKind::Down(MouseButton::Left), none)),
            Some(Msg::Mouse(Mouse::Click, 7, 3))
        );
        assert_eq!(
            map_event(&mouse(MouseEventKind::ScrollUp, none)),
            Some(Msg::Mouse(Mouse::WheelUp, 7, 3))
        );
        assert_eq!(
            map_event(&mouse(MouseEventKind::ScrollDown, none)),
            Some(Msg::Mouse(Mouse::WheelDown, 7, 3))
        );
        for kind in [
            MouseEventKind::Down(MouseButton::Right),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::Moved,
        ] {
            assert_eq!(map_event(&mouse(kind, none)), None, "{kind:?}");
        }
        // Ctrl+wheel zooms the terminal; it is not a scroll.
        assert_eq!(
            map_event(&mouse(MouseEventKind::ScrollUp, KeyModifiers::CONTROL)),
            None
        );
    }

    #[test]
    fn a_scans_screen_opens_with_its_warnings_on_the_status_line() {
        let status = screen::status;
        let warnings = vec![
            "warning: /m/locked: skipped: Permission denied (os error 13)".to_string(),
            "warning: /m/lost: skipped: Input/output error (os error 5)".to_string(),
        ];
        let mut m = scanning();
        m.status = opening_status(&warnings);
        assert_eq!(
            status(&m).as_deref(),
            Some("warning: /m/locked: skipped: Permission denied (os error 13) · +1 more")
        );
        // A message as others are: the next key ends it, and the scan's progress shows.
        let mut s = Screen::default();
        screen::update(
            &mut m,
            &mut s,
            Msg::Key(KeyCode::Char('j')),
            jiff::Timestamp::now(),
        );
        assert_eq!(status(&m).as_deref(), Some("scan 0/2 · 0 findings"));
        // One warning alone, or none.
        m.status = opening_status(&warnings[..1]);
        assert_eq!(status(&m), Some(warnings[0].clone()));
        assert_eq!(opening_status(&[]), None);
    }

    #[test]
    fn a_tee_passes_the_log_on_and_keeps_each_whole_line() {
        let mut tee = Tee::new(Vec::new());
        write!(tee, "warning: a").unwrap();
        writeln!(tee, " b").unwrap();
        tee.write_all(b"c\nd").unwrap();
        assert_eq!(tee.inner, b"warning: a b\nc\nd");
        assert_eq!(tee.into_lines(), ["warning: a b", "c"]);
    }

    #[test]
    fn a_channel_no_job_sends_on_any_more_ends_the_screen() {
        let (tx, rx) = mpsc::channel();
        tx.send(Msg::Key(KeyCode::Char('j'))).unwrap();
        drop(tx);
        assert_eq!(receive(&rx, true, None), Msg::Key(KeyCode::Char('j')));
        // Every job gone without a word: busy or not, the screen cannot go on.
        for running in [true, false] {
            assert_eq!(
                receive(&rx, running, None),
                Msg::Input(Input::Fatal("the screen's input stopped".into()))
            );
        }
        let (_tx, rx) = mpsc::channel();
        assert_eq!(receive(&rx, true, None), Msg::Tick);
    }

    #[test]
    fn the_next_wait_chooses_the_earlier_timeout_favoring_a_wake_on_a_tie() {
        let now = update::tests_support::now();
        let in_ms = |ms| Some(now + jiff::SignedDuration::from_millis(ms));
        assert_eq!(next_wait(false, None, now), None);
        assert_eq!(next_wait(true, None, now), Some((TICK, Msg::Tick)));
        assert_eq!(
            next_wait(true, in_ms(40), now),
            Some((Duration::from_millis(40), Msg::Wake))
        );
        assert_eq!(next_wait(true, in_ms(250), now), Some((TICK, Msg::Wake)));
        assert_eq!(next_wait(true, in_ms(400), now), Some((TICK, Msg::Tick)));
        assert_eq!(
            next_wait(false, in_ms(0), now),
            Some((Duration::ZERO, Msg::Wake))
        );
        assert_eq!(
            next_wait(true, in_ms(-1), now),
            Some((Duration::ZERO, Msg::Wake))
        );
    }

    #[test]
    fn a_key_queued_before_a_future_wake_is_taken_first() {
        let (tx, rx) = mpsc::channel();
        let key = Msg::Key(KeyCode::Char('j'));
        tx.send(key.clone()).unwrap();
        let future = Timestamp::now() + jiff::SignedDuration::from_secs(60);
        assert_eq!(receive(&rx, false, Some(future)), key);
    }

    #[test]
    fn a_due_wake_leaves_job_messages_queued() {
        let (tx, rx) = mpsc::channel();
        let jobs = (1..=3).map(|ep| {
            Msg::Input(Input::Scan(scan::Event::Queued(vec![
                model::tests_support::path(ep).into(),
            ])))
        });
        for msg in jobs.clone() {
            tx.send(msg).unwrap();
        }
        let due = Timestamp::now() - jiff::SignedDuration::from_secs(60);
        assert_eq!(receive(&rx, true, Some(due)), Msg::Wake);
        for msg in jobs {
            assert_eq!(rx.try_recv().unwrap(), msg);
        }
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
    }

    #[test]
    fn a_quiet_live_channel_wakes_at_the_deadline() {
        let (_tx, rx) = mpsc::channel();
        let started = Instant::now();
        let due = Timestamp::now() + jiff::SignedDuration::from_millis(40);
        assert_eq!(receive(&rx, true, Some(due)), Msg::Wake);
        assert!(started.elapsed() >= Duration::from_millis(40));
    }

    fn first_open_survives_a_settled_move(key: char, play: bool) {
        let (mut m, _) = opening_review(model::tests_support::run(), false, &[]);
        let mut s = Screen::default();
        let now = update::tests_support::now();
        let effects = screen::update(&mut m, &mut s, Msg::Key(KeyCode::Char(key)), now);
        let [Effect::Task(Task::Stamp(first))] = effects.as_slice() else {
            panic!("expected an explicit file check, got {effects:?}");
        };
        assert_eq!(first.file, model::tests_support::path(1));
        assert!(m.video_open);
        assert_eq!(
            screen::update(&mut m, &mut s, Msg::Key(KeyCode::Down), now),
            []
        );

        let due = now + jiff::SignedDuration::from_millis(250);
        let answered = due + jiff::SignedDuration::from_secs(1);
        assert_eq!(m.wake(), Some(due));
        assert_eq!(
            next_wait(ticking(&m), follow_deadline(&m), answered),
            Some((TICK, Msg::Tick)),
            "a settled selection must not displace the launch-capable check"
        );

        let stamped = Input::Stamped {
            moment: first.clone(),
            stamp: Some((1, now)),
        };
        assert_eq!(
            screen::update(&mut m, &mut s, stamped.into(), answered),
            [Effect::Player(PlayerCommand::Open {
                moment: first.clone(),
                how: How::Load,
                options: subcheck_core::player::load_options(),
                play,
                force_pause: false,
                existing_only: false,
            })]
        );
        assert_eq!(follow_deadline(&m), None);
        let opened = Input::Opened(Ok(Opened { paused: !play }));
        assert_eq!(screen::update(&mut m, &mut s, opened.into(), answered), []);
        assert_eq!(follow_deadline(&m), Some(due));
        assert_eq!(
            next_wait(ticking(&m), follow_deadline(&m), answered),
            Some((Duration::ZERO, Msg::Wake))
        );

        let effects = screen::update(&mut m, &mut s, Msg::Wake, answered);
        let [Effect::Task(Task::Stamp(follow))] = effects.as_slice() else {
            panic!("expected a catch-up file check, got {effects:?}");
        };
        assert_eq!(follow.file, model::tests_support::path(2));
        let stamped = Input::Stamped {
            moment: follow.clone(),
            stamp: Some((1, now)),
        };
        assert!(matches!(
            screen::update(&mut m, &mut s, stamped.into(), answered)[..],
            [Effect::Player(PlayerCommand::Open {
                existing_only: true,
                play: false,
                ..
            })]
        ));
        assert_eq!(follow_deadline(&m), None);
    }

    #[test]
    fn first_open_with_o_stays_launchable_while_the_selection_settles() {
        first_open_survives_a_settled_move('o', false);
    }

    #[test]
    fn first_open_with_space_stays_launchable_while_the_selection_settles() {
        first_open_survives_a_settled_move(' ', true);
    }

    /// A disk check that blocks, as one on a share that does not answer does, until the sender it
    /// comes with is dropped (a failing test drops it as it unwinds); then it finds nothing.
    fn stuck() -> (mpsc::Sender<()>, Stat) {
        let (release, held) = mpsc::channel::<()>();
        let held = Mutex::new(held);
        let stat: Stat = Arc::new(move |_: &Path| {
            let _ = held.lock().unwrap_or_else(PoisonError::into_inner).recv();
            None
        });
        (release, stat)
    }

    /// A runner on a store in `dir` whose disk checks read with `stat`, the channel its lanes
    /// answer on, and a player with no mpv to start.
    fn checking(dir: &Path, stat: Stat) -> (Runner<Msg>, mpsc::Receiver<Msg>, Player) {
        let store = Store::open_at(&dir.join("subcheck.db")).unwrap();
        let (tx, rx) = mpsc::channel();
        let runner = Runner::new(store, dir.into(), tx).with_stat(stat);
        let player = Player::new(dir.join("no-mpv"), dir.join("mpv.sock"));
        (runner, rx, player)
    }

    // The files' check stuck, as on a share that does not answer: made before the screen opened,
    // it would hold it shut. Asked for on a lane, it leaves the screen to open at once, with no
    // notes until it answers.
    #[test]
    fn the_screen_opens_before_its_files_are_checked() {
        let warnings = ["warning: /m/locked: skipped: Permission denied (os error 13)".to_string()];
        let (mut m, first) = opening_review(model::tests_support::run(), true, &warnings);
        let (fresh_review, _) = opening_review(model::tests_support::run(), false, &[]);
        for fresh in [&m, &fresh_review] {
            assert_eq!(fresh.following, Some(true));
            assert_eq!(fresh.wake(), None);
        }
        assert_eq!(fresh_review.status, None);
        assert!(m.notes.is_empty(), "{:?}", m.notes);
        assert!(m.karaoke);
        assert_eq!(m.status, opening_status(&warnings));
        let paths: Vec<String> = (1..=3).map(model::tests_support::path).collect();
        let asked = Task::Note {
            view: 0,
            paths: paths.clone(),
        };
        assert_eq!(first, [Effect::Task(asked)]);
        let dir = tempfile::tempdir().unwrap();
        let (release, stat) = stuck();
        let (mut runner, rx, mut player) = checking(dir.path(), stat);
        let mut s = Screen::default();
        let started = Instant::now();
        run_effects(first, &mut m, &mut s, &mut runner, &mut player);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(m.notes.is_empty(), "{:?}", m.notes);
        drop(release);
        let answer = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        screen::update(&mut m, &mut s, answer, jiff::Timestamp::now());
        let missing = paths.into_iter().map(|p| (p, FileNote::Missing)).collect();
        assert_eq!(m.notes, missing);
    }

    // `q` while `o`'s file check is stuck: the check held no key, `q` asks nothing since no job
    // runs, and the runner lets go of its lanes without waiting for the check, so the screen ends
    // at once.
    #[test]
    fn quitting_while_a_check_waits_does_not_wait_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let (release, stat) = stuck();
        let (mut runner, _rx, mut player) = checking(dir.path(), stat);
        // Held to the end, so that the runner's connection to the store is not the last: the last one
        // to close syncs the store to disk, which on a busy disk can outlast the bound below.
        let _store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let mut m = model::tests_support::sample();
        let mut s = Screen::default();
        let now = jiff::Timestamp::now();
        let effects = screen::update(&mut m, &mut s, Msg::Key(KeyCode::Char('o')), now);
        assert!(
            matches!(effects[..], [Effect::Task(Task::Stamp(_))]),
            "{effects:?}"
        );
        let started = Instant::now();
        for effect in effects {
            assert_eq!(run_effect(effect, &mut runner, &mut player), None);
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(m.stamping.is_some());
        let effects = screen::update(&mut m, &mut s, Msg::Key(KeyCode::Char('q')), now);
        assert_eq!(effects, []);
        assert!(m.should_quit);
        assert_eq!(m.confirm, None);
        drop(player);
        drop(runner);
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(release);
    }

    // The loop ticks while `o`'s file check waits, as it does while a job runs, so that the
    // spinner turns; `q` still asks first only while a job runs.
    #[test]
    fn the_terminal_ticks_while_a_check_waits() {
        let mut m = model::tests_support::sample();
        let mut s = Screen::default();
        let now = jiff::Timestamp::now();
        assert!(!ticking(&m));
        screen::update(&mut m, &mut s, Msg::Key(KeyCode::Char('o')), now);
        assert!(ticking(&m));
        assert!(!m.progress.busy());
        let (_tx, rx) = mpsc::channel();
        let started = Instant::now();
        assert_eq!(receive(&rx, ticking(&m), None), Msg::Tick);
        assert!(started.elapsed() >= TICK);
        let moment = m.stamping.clone().unwrap();
        let answered = Input::Stamped {
            moment,
            stamp: None,
        };
        screen::update(&mut m, &mut s, answered.into(), now);
        assert!(!ticking(&m));
        m.progress
            .start("r", "subcheck scan --run r /m".into(), false);
        assert!(ticking(&m));
    }

    // A view switch's read waits like a check, and `q` quits at once during it: nothing is lost.
    #[test]
    fn the_terminal_ticks_while_a_view_switch_waits() {
        let mut m = model::tests_support::sample();
        let mut s = Screen::default();
        let now = jiff::Timestamp::now();
        assert!(!ticking(&m));
        screen::update(&mut m, &mut s, Msg::Key(KeyCode::Char('v')), now);
        let asked = m.switching.expect("v waits for the view's read");
        assert!(ticking(&m));
        assert!(!m.progress.busy());
        let failed = Input::Switched {
            asked,
            result: Err("disk I/O error".into()),
        };
        screen::update(&mut m, &mut s, failed.into(), now);
        assert!(!ticking(&m));
        screen::update(&mut m, &mut s, Msg::Key(KeyCode::Char('v')), now);
        assert!(m.switching.is_some());
        screen::update(&mut m, &mut s, Msg::Key(KeyCode::Char('q')), now);
        assert!(m.should_quit);
        assert_eq!(m.confirm, None);
    }

    #[test]
    fn each_player_command_runs_on_mpv_and_comes_back_as_its_input() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let mut player = Player::new(dir.path().join("no-mpv"), dir.path().join("mpv.sock"));
        let (tx, _rx) = mpsc::channel();
        let mut runner = Runner::new(store, dir.path().into(), tx);
        let mut ran = |command| {
            let effect = Effect::Player(command);
            run_effect(effect, &mut runner, &mut player).expect("a player command says how it went")
        };
        let moment = subcheck_core::player::Moment {
            file: "/m/E01.mkv".into(),
            start_us: 0,
            sid: None,
            aid: None,
        };
        // No mpv to start, and none on the socket: each says so as its own input.
        let open = |existing_only| PlayerCommand::Open {
            moment: moment.clone(),
            how: How::Load,
            options: Vec::new(),
            play: false,
            force_pause: false,
            existing_only,
        };
        let opened = ran(open(false));
        let missing = "no-mpv not found: install mpv to open findings";
        assert!(
            matches!(&opened, Input::Opened(Err(PlayerError::Failed(e))) if e.ends_with(missing)),
            "{opened:?}"
        );
        assert_eq!(ran(open(true)), Input::FollowFoundNoVideo);
        assert_eq!(
            ran(PlayerCommand::Playback(
                subcheck_core::player::Playback::Pause
            )),
            Input::Played(Err(PlayerError::NotOpen))
        );
        assert_eq!(
            ran(PlayerCommand::Close),
            Input::Closed(Err(PlayerError::NotOpen))
        );
    }

    #[test]
    fn a_space_for_a_file_still_opening_comes_back_as_opened() {
        let at = subcheck_core::player::PlayState {
            paused: false,
            at_ms: 1,
        };
        assert_eq!(
            played(Ok(mpv::Played::Opening(Opened { paused: false }))),
            Input::Opened(Ok(Opened { paused: false }))
        );
        assert_eq!(played(Ok(mpv::Played::At(at))), Input::Played(Ok(at)));
        assert_eq!(
            played(Err(PlayerError::StillOpening)),
            Input::Played(Err(PlayerError::StillOpening))
        );
    }

    /// The sample run with a scan of two files under way, as the loop leaves it on a stop.
    fn scanning() -> Review {
        let mut m = model::tests_support::sample();
        m.progress.start(
            "2026-10-17T04-39-18",
            "subcheck scan --run r /m".into(),
            false,
        );
        m.progress.scan_event(&scan::Event::Queued(vec![
            "/m/E01.mkv".into(),
            "/m/E02.mkv".into(),
        ]));
        m
    }

    /// What `outcome` returns, and what it wrote to stdout and stderr.
    fn ended(
        m: &mut Review,
        looped: anyhow::Result<()>,
    ) -> (anyhow::Result<ExitCode>, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = outcome(m, looped, &mut out, &mut err);
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (code, text(out), text(err))
    }

    #[test]
    fn an_error_that_stops_the_scan_says_first_how_to_finish_it() {
        let stopped = "run 2026-10-17T04-39-18: stopped at 0/2 files, 0 failed; 0 findings\n\
                       Finish it with: subcheck scan --run r /m\n";
        let mut m = scanning();
        m.fatal = Some("the scan panicked: boom".into());
        let (code, out, err) = ended(&mut m, Ok(()));
        assert_eq!(code.unwrap_err().to_string(), "the scan panicked: boom");
        assert_eq!((out.as_str(), err.as_str()), ("", stopped));
        // The loop's own error: the terminal could not be drawn on, say.
        let (code, out, err) = ended(&mut scanning(), Err(anyhow::anyhow!("os error 5")));
        assert_eq!(code.unwrap_err().to_string(), "os error 5");
        assert_eq!((out.as_str(), err.as_str()), ("", stopped));
        // With no scan running, the error alone.
        let mut m = model::tests_support::sample();
        m.fatal = Some("reading the terminal: gone".into());
        let (code, out, err) = ended(&mut m, Ok(()));
        assert_eq!(code.unwrap_err().to_string(), "reading the terminal: gone");
        assert_eq!((out.as_str(), err.as_str()), ("", ""));
    }

    #[test]
    fn quitting_with_files_queued_gives_the_command_that_checks_them() {
        let mut m = scanning();
        m.progress.queue_again("/m/E03.mkv", "2026-10-17T04-39-18");
        let (code, _, err) = ended(&mut m, Ok(()));
        assert_eq!(code.unwrap(), ExitCode::SUCCESS);
        assert_eq!(
            err,
            "run 2026-10-17T04-39-18: stopped at 0/2 files, 0 failed; 0 findings\n\
             Finish it with: subcheck scan --run r /m\n\
             Not checked again: subcheck scan --run 2026-10-17T04-39-18 --force '/m/E03.mkv'\n"
        );
    }

    #[test]
    fn a_stop_alone_exits_0_and_a_failure_1() {
        let (code, out, err) = ended(&mut scanning(), Ok(()));
        assert_eq!(code.unwrap(), ExitCode::SUCCESS);
        assert!(
            err.contains("Finish it with: subcheck scan --run r /m"),
            "{err}"
        );
        assert_eq!(
            out,
            "run 2026-10-17T04-39-18: 0 accepted, 0 rejected, 4 pending\n"
        );
        let mut m = scanning();
        m.progress.scan_event(&scan::Event::Finished {
            path: "/m/E01.mkv".into(),
            error: Some("LLM: boom".into()),
            findings: 0,
            lines: vec![],
        });
        assert_eq!(ended(&mut m, Ok(())).0.unwrap(), ExitCode::FAILURE);
        let mut m = scanning();
        m.progress.scan = Scan::Ended(JobEnd::Failed("disk full".into()));
        assert_eq!(ended(&mut m, Ok(())).0.unwrap(), ExitCode::FAILURE);
        let mut m = scanning();
        m.progress.scan = Scan::Ended(JobEnd::Cancelled(scan::Summary::default()));
        assert_eq!(ended(&mut m, Ok(())).0.unwrap(), ExitCode::SUCCESS);
        let mut m = model::tests_support::sample();
        let (code, out, err) = ended(&mut m, Ok(()));
        assert_eq!(code.unwrap(), ExitCode::SUCCESS);
        assert_eq!(err, "");
        assert!(out.ends_with("4 pending\n"), "{out}");
    }

    #[test]
    fn an_earlier_scans_failure_still_exits_1_after_a_clean_one() {
        let mut m = scanning();
        m.progress.scan_event(&scan::Event::Finished {
            path: "/m/E01.mkv".into(),
            error: Some("LLM: boom".into()),
            findings: 0,
            lines: vec![],
        });
        m.progress.scan = Scan::Ended(JobEnd::Done(scan::Summary::default()));
        m.progress
            .start("r2", "subcheck scan --run r2 /m".into(), true);
        m.progress.scan = Scan::Ended(JobEnd::Done(scan::Summary::default()));
        assert_eq!(m.progress.failed, 0);
        assert_eq!(ended(&mut m, Ok(())).0.unwrap(), ExitCode::FAILURE);
    }

    #[test]
    fn an_apply_that_failed_a_file_is_in_the_outro_and_exits_1() {
        let mut m = model::tests_support::sample();
        let e01 = model::tests_support::path(1);
        m.progress
            .start_apply(apply::ApplyKind::Apply, "subcheck apply r".into(), None);
        m.progress
            .apply_event(&apply::Event::Queued(vec![e01.clone()]));
        m.progress.apply_event(&apply::Event::Failed {
            path: e01.clone(),
            error: "disk full".into(),
            text: String::new(),
            findings: vec![],
        });
        m.progress.apply_ended(JobEnd::Done(apply::Summary {
            failed: 1,
            ..apply::Summary::default()
        }));
        let (code, _, err) = ended(&mut m, Ok(()));
        assert_eq!(code.unwrap(), ExitCode::FAILURE);
        assert_eq!(
            err,
            format!(
                "{e01}: failed: disk full\n\
                 applied 0, already applied 0, by hand 0, not found 0; 0 remuxed, 1 failed\n"
            )
        );
    }

    #[test]
    fn quitting_during_apply_gives_the_command_that_finishes_it() {
        let mut m = model::tests_support::sample();
        let (e01, e02) = (model::tests_support::path(1), model::tests_support::path(2));
        m.progress.start_apply(
            apply::ApplyKind::Apply,
            "subcheck apply 2026-10-17T04-39-18".into(),
            None,
        );
        m.progress
            .apply_event(&apply::Event::Queued(vec![e01.clone(), e02]));
        m.progress
            .apply_event(&apply::Event::Stage(e01, apply::Stage::Remux));
        let (code, _, err) = ended(&mut m, Ok(()));
        assert_eq!(code.unwrap(), ExitCode::SUCCESS);
        assert_eq!(
            err,
            "apply stopped on E01 (remux), 0/2 files done:\n\
             applied 0, already applied 0, by hand 0, not found 0; 0 remuxed, 0 failed\n\
             Finish it with: subcheck apply 2026-10-17T04-39-18\n"
        );
    }
}
