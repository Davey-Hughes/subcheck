//! What a call to an LLM waits on besides the LLM's answer, and the lines that say so.

use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

/// How long a wait lasts before [`WaitLines`] says it. Most waits are over well within it, and a
/// line for each of those would be noise about something nobody had to wait for.
pub const HOLD: Duration = Duration::from_secs(1);

/// What a call waits on before the LLM can answer. Each holds its line, worded where the wait
/// starts, so everything that shows a wait shows the same words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wait {
    /// An entry's key command running: `<entry>: waiting for its key command`.
    KeyCommand(String),
    /// A server asked what it serves: `<entry>: asking <entry url> what it serves`. Or one about
    /// to be asked again, after a wait, for a chunk it was too busy to take or was away for:
    /// `<llm>: HTTP 503, waiting 4s to ask again`.
    Asking(String),
    /// Ollama loading a model: `loading <model> into Ollama at <root>`.
    Loading(String),
}

impl Wait {
    /// The line that names the wait.
    pub fn line(&self) -> &str {
        match self {
            Wait::KeyCommand(line) | Wait::Asking(line) | Wait::Loading(line) => line,
        }
    }

    /// Whether the wait is worth saying as it starts rather than once it has lasted [`HOLD`]:
    /// only a load, which always takes a while.
    pub fn at_once(&self) -> bool {
        matches!(self, Wait::Loading(_))
    }
}

/// Where a call reports its waits: `Some` as one starts, `None` once the wait under way ends.
/// There is one wait at a time: a `Some` while another is under way replaces it. Calls made side by
/// side each need their own ([`CallWaits`]), or the end of one's wait would end another's. `Sync`,
/// since a scan's workers report from their own threads.
pub type Waits<'a> = &'a (dyn Fn(Option<Wait>) + Sync);

/// The waits of calls made side by side, reported as one call's are: of those still under way, a
/// key command's, which may be waiting for the person, or else the newest; and `None` only once no
/// call waits. An older wait is reported again when a newer one ends, so a wait's line has to hold
/// for as long as the wait lasts: it gives no time left.
pub(crate) struct CallWaits<'a> {
    report: Waits<'a>,
    calls: Mutex<Calls>,
}

#[derive(Default)]
struct Calls {
    /// How many calls have been given a place to report to: the next one's number.
    numbered: usize,
    /// Each waiting call's number and wait, the newest wait last.
    waiting: Vec<(usize, Wait)>,
}

impl Calls {
    /// The wait to report ([`CallWaits`]).
    fn shown(&self) -> Option<&Wait> {
        let newest_first = || self.waiting.iter().rev().map(|(_, wait)| wait);
        newest_first()
            .find(|wait| matches!(wait, Wait::KeyCommand(_)))
            .or_else(|| newest_first().next())
    }
}

impl<'a> CallWaits<'a> {
    /// The calls' waits, what they come to reported through `report`.
    pub(crate) fn new(report: Waits<'a>) -> Self {
        CallWaits {
            report,
            calls: Mutex::default(),
        }
    }

    /// Where one call, or calls made one after another, reports its waits ([`Waits`]).
    pub(crate) fn call(&self) -> impl Fn(Option<Wait>) + Sync + use<'_, 'a> {
        let mut calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
        let number = calls.numbered;
        calls.numbered += 1;
        move |wait| self.say(number, wait)
    }

    fn say(&self, number: usize, wait: Option<Wait>) {
        let mut calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
        let before = calls.shown().cloned();
        calls.waiting.retain(|(call, _)| *call != number);
        calls.waiting.extend(wait.map(|wait| (number, wait)));
        let now = calls.shown().cloned();
        // Reported under the lock, so that what two threads report comes in the order it happened.
        if now != before {
            (self.report)(now);
        }
    }
}

/// Says waits as lines on an output: a wait [`Wait::at_once`] as it starts, any other once it has
/// been the one under way for the hold, so one that is replaced or ends before then says nothing.
/// A line is said once until no wait is under way: a wait another took the place of comes back when
/// that one ends ([`CallWaits`]), and is not news, nor is another call's in the same words. A key
/// command's is said each time: it may be waiting for the person, who has to know.
pub struct WaitLines {
    said: Arc<Mutex<Said>>,
    hold: Duration,
}

struct Said {
    out: Box<dyn Write + Send>,
    /// How many waits have started or ended. A held line is written only while this is still what
    /// its wait made it, which is while that wait is the one under way.
    changes: u64,
    /// The lines written since no wait was last under way.
    written: Vec<String>,
}

impl Said {
    /// Writes `wait`'s line, unless it is one to say once ([`WaitLines`]). It and its line end go
    /// in one write, so that nothing else written to the same output lands between them, and are
    /// flushed, since the wait the line names is under way now. An error is ignored: a line that
    /// cannot be said must not fail the call that waits.
    fn write(&mut self, wait: &Wait) {
        let line = wait.line();
        let each_time = matches!(wait, Wait::KeyCommand(_));
        if !each_time && self.written.iter().any(|written| written == line) {
            return;
        }
        self.written.push(line.into());
        let _ = self.out.write_all(format!("{line}\n").as_bytes());
        let _ = self.out.flush();
    }
}

impl WaitLines {
    /// Lines on `out`. `hold` is [`HOLD`] but in tests, which cannot wait that long for each line.
    pub fn new(out: Box<dyn Write + Send>, hold: Duration) -> WaitLines {
        WaitLines {
            said: Arc::new(Mutex::new(Said {
                out,
                changes: 0,
                written: Vec::new(),
            })),
            hold,
        }
    }

    /// Takes what a [`Waits`] reports: the wait that has started, or `None` for the end of the one
    /// under way.
    pub fn say(&self, wait: Option<Wait>) {
        let mut said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        said.changes += 1;
        let Some(wait) = wait else {
            said.written.clear();
            return;
        };
        if wait.at_once() {
            said.write(&wait);
            return;
        }
        let mine = said.changes;
        drop(said);
        let said = Arc::clone(&self.said);
        let hold = self.hold;
        // A thread the OS cannot start drops the line: a wait that cannot be said must not fail the
        // call that waits.
        let _ = thread::Builder::new().spawn(move || {
            thread::sleep(hold);
            // Checked and written under the one lock, which `say` takes to end a wait: the line
            // is never written after its wait has ended.
            let mut said = said.lock().unwrap_or_else(PoisonError::into_inner);
            if said.changes == mine {
                said.write(&wait);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::time::Instant;

    use super::*;
    use crate::test_support::tries;

    /// Shorter than [`HOLD`], so the tests are quick; they wait three of it for a line that must
    /// not come.
    const SHORT: Duration = Duration::from_millis(100);

    /// What reached the lines' output and was flushed: bytes written wait here until a flush, so a
    /// line never flushed is a line the tests never see.
    #[derive(Default)]
    struct Out {
        written: Vec<u8>,
        flushed: Arc<Mutex<Vec<u8>>>,
    }

    impl Write for Out {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushed.lock().unwrap().append(&mut self.written);
            Ok(())
        }
    }

    fn lines() -> (WaitLines, Arc<Mutex<Vec<u8>>>) {
        let out = Out::default();
        let flushed = Arc::clone(&out.flushed);
        (WaitLines::new(Box::new(out), SHORT), flushed)
    }

    fn said(flushed: &Mutex<Vec<u8>>) -> String {
        String::from_utf8(flushed.lock().unwrap().clone()).unwrap()
    }

    /// What has been said once `enough` holds of it, or after 5 seconds whatever has been.
    fn said_when(flushed: &Mutex<Vec<u8>>, enough: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let text = said(flushed);
            if enough(&text) || Instant::now() >= deadline {
                return text;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn key_command() -> Wait {
        Wait::KeyCommand("srv: waiting for its key command".into())
    }

    fn a_load() -> Wait {
        Wait::Loading("loading m into Ollama at http://h".into())
    }

    #[test]
    fn a_wait_gives_its_line_and_only_a_load_is_said_at_once() {
        let asking = Wait::Asking("srv: asking http://h/v1 what it serves".into());
        assert_eq!(key_command().line(), "srv: waiting for its key command");
        assert_eq!(asking.line(), "srv: asking http://h/v1 what it serves");
        assert_eq!(a_load().line(), "loading m into Ollama at http://h");
        assert!(!key_command().at_once());
        assert!(!asking.at_once());
        assert!(a_load().at_once());
    }

    #[test]
    fn a_load_is_said_at_once() {
        let (lines, flushed) = lines();
        lines.say(Some(a_load()));
        assert_eq!(said(&flushed), "loading m into Ollama at http://h\n");
    }

    #[test]
    fn a_wait_that_lasts_the_hold_is_said_once() {
        let (lines, flushed) = lines();
        let started = Instant::now();
        lines.say(Some(key_command()));
        let first = said_when(&flushed, |text| !text.is_empty());
        assert!(started.elapsed() >= SHORT, "said before the hold was over");
        assert_eq!(first, "srv: waiting for its key command\n");
        thread::sleep(3 * SHORT);
        assert_eq!(said(&flushed), "srv: waiting for its key command\n");
    }

    #[test]
    fn a_wait_over_within_the_hold_says_nothing() {
        // The wait must end before its hold is up, or its line would be right.
        tries(|| {
            let (lines, flushed) = lines();
            let started = Instant::now();
            lines.say(Some(key_command()));
            lines.say(None);
            if started.elapsed() >= SHORT {
                return false;
            }
            thread::sleep(3 * SHORT);
            assert_eq!(said(&flushed), "");
            true
        });
    }

    #[test]
    fn a_wait_that_replaces_another_within_the_hold_is_the_only_one_said() {
        // The second wait must start before the first's hold is up, or the first's line would be
        // right.
        tries(|| {
            let (lines, flushed) = lines();
            let started = Instant::now();
            lines.say(Some(key_command()));
            lines.say(Some(Wait::Asking(
                "srv: asking http://h/v1 what it serves".into(),
            )));
            if started.elapsed() >= SHORT {
                return false;
            }
            said_when(&flushed, |text| !text.is_empty());
            thread::sleep(3 * SHORT);
            assert_eq!(said(&flushed), "srv: asking http://h/v1 what it serves\n");
            true
        });
    }

    #[test]
    fn a_load_that_replaces_a_held_wait_is_the_only_one_said() {
        // The load must start before the held wait's hold is up, or the held wait's line would be
        // right.
        tries(|| {
            let (lines, flushed) = lines();
            let started = Instant::now();
            lines.say(Some(key_command()));
            lines.say(Some(a_load()));
            if started.elapsed() >= SHORT {
                return false;
            }
            thread::sleep(3 * SHORT);
            assert_eq!(said(&flushed), "loading m into Ollama at http://h\n");
            true
        });
    }

    #[test]
    fn a_wait_said_again_after_it_ended_is_said_again() {
        let (lines, flushed) = lines();
        let line = "srv: waiting for its key command\n";
        lines.say(Some(key_command()));
        assert_eq!(said_when(&flushed, |text| !text.is_empty()), line);
        lines.say(None);
        lines.say(Some(key_command()));
        let twice = line.repeat(2);
        assert_eq!(said_when(&flushed, |text| text == twice), twice);
    }

    #[test]
    fn a_wait_that_comes_back_when_another_ends_is_not_said_again() {
        let (lines, flushed) = lines();
        let line = "srv: HTTP 429, waiting 60s to ask again\n";
        lines.say(Some(again_in(60)));
        assert_eq!(said_when(&flushed, |text| !text.is_empty()), line);
        lines.say(Some(a_load()));
        lines.say(Some(again_in(60)));
        thread::sleep(3 * SHORT);
        let once = format!("{line}loading m into Ollama at http://h\n");
        assert_eq!(said(&flushed), once);
    }

    #[test]
    fn a_key_command_is_said_each_time_though_other_waits_go_on() {
        let (lines, flushed) = lines();
        let line = "srv: waiting for its key command\n";
        lines.say(Some(key_command()));
        assert_eq!(said_when(&flushed, |text| !text.is_empty()), line);
        lines.say(Some(again_in(60)));
        lines.say(Some(key_command()));
        let ends = |text: &str| text.matches(line).count() == 2;
        let text = said_when(&flushed, ends);
        assert!(ends(&text), "{text}");
    }

    fn again_in(secs: u32) -> Wait {
        Wait::Asking(format!("srv: HTTP 429, waiting {secs}s to ask again"))
    }

    #[test]
    fn the_end_of_one_calls_wait_leaves_anothers_shown() {
        let heard = Mutex::new(Vec::new());
        let report = |wait| heard.lock().unwrap().push(wait);
        let waits = CallWaits::new(&report);
        let (a, b) = (waits.call(), waits.call());
        a(Some(again_in(60)));
        b(Some(again_in(2)));
        b(None);
        b(Some(again_in(4)));
        // An older wait's end changes nothing shown.
        a(None);
        b(None);
        assert_eq!(
            *heard.lock().unwrap(),
            [
                Some(again_in(60)),
                Some(again_in(2)),
                Some(again_in(60)),
                Some(again_in(4)),
                None
            ]
        );
    }

    #[test]
    fn a_calls_next_wait_replaces_its_last_and_two_alike_are_one() {
        let heard = Mutex::new(Vec::new());
        let report = |wait| heard.lock().unwrap().push(wait);
        let waits = CallWaits::new(&report);
        let (a, b) = (waits.call(), waits.call());
        a(Some(again_in(2)));
        a(Some(key_command()));
        b(Some(key_command()));
        a(None);
        b(None);
        assert_eq!(
            *heard.lock().unwrap(),
            [Some(again_in(2)), Some(key_command()), None]
        );
    }

    #[test]
    fn a_key_command_is_reported_ahead_of_any_other_wait_until_it_ends() {
        let heard = Mutex::new(Vec::new());
        let report = |wait| heard.lock().unwrap().push(wait);
        let waits = CallWaits::new(&report);
        let (a, b, c) = (waits.call(), waits.call(), waits.call());
        a(Some(key_command()));
        // Others start and end under it: it is still the one shown, so nothing is reported.
        b(Some(again_in(2)));
        b(None);
        b(Some(again_in(60)));
        c(Some(again_in(4)));
        a(None);
        // One that starts while others wait is reported over them.
        a(Some(key_command()));
        a(None);
        c(None);
        b(None);
        assert_eq!(
            *heard.lock().unwrap(),
            [
                Some(key_command()),
                Some(again_in(4)),
                Some(key_command()),
                Some(again_in(4)),
                Some(again_in(60)),
                None
            ]
        );
    }

    #[test]
    fn waits_are_said_from_any_thread_through_one_set_of_lines() {
        let (lines, flushed) = lines();
        let waits: Waits = &|wait| lines.say(wait);
        thread::scope(|scope| {
            scope.spawn(|| waits(Some(a_load())));
        });
        assert_eq!(said(&flushed), "loading m into Ollama at http://h\n");
    }
}
