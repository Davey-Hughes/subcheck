//! What a command prints: on stdout so that a reader that has gone ends the command quietly instead
//! of with `print!`'s panic, and nowhere with a character the terminal would act on.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::{self, Write};

/// `text` with its control characters, but for line ends and tabs, written out (`\u{1b}`). The name
/// of a file or a track, a line of subtitles, and all that an import brought in can hold them, and
/// a terminal obeys them: one sequence sets the clipboard.
pub fn escaped(text: &str) -> Cow<'_, str> {
    let acted_on = |c: char| c.is_control() && !matches!(c, '\n' | '\t');
    if !text.contains(acted_on) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if acted_on(c) {
            let _ = write!(out, "{}", c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// An output that takes text, in whole characters as `write!` gives it, and writes it [`escaped`].
pub struct Escaped<W>(pub W);

impl<W: Write> Write for Escaped<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(bytes);
        self.0.write_all(escaped(&text).as_bytes())?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// `line` on stderr, [`escaped`]. Nothing is left to say it on when that fails.
pub fn say(line: &str) {
    let _ = io::stderr().write_all(escaped(&format!("{line}\n")).as_bytes());
}

/// [`print`], for text, which is [`escaped`].
pub fn print_text(text: &str) -> io::Result<bool> {
    print(escaped(text).as_bytes())
}

/// `bytes` written to stdout and flushed. `Ok(false)` when stdout is a pipe whose reader has gone
/// (`subcheck list | head`, a pager quit early). That is no error: whoever closed it has read all
/// they wanted, so the caller prints no more and ends with the status it has earned so far.
pub fn print(bytes: &[u8]) -> io::Result<bool> {
    write(&mut io::stdout().lock(), bytes)
}

/// [`print`], to `out`.
fn write(out: &mut dyn Write, bytes: &[u8]) -> io::Result<bool> {
    match out.write_all(bytes).and_then(|()| out.flush()) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stdout every write to which fails the `0` way.
    struct Failing(io::ErrorKind);

    impl Write for Failing {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(self.0))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_control_character_is_written_out_and_the_rest_is_as_it_was() {
        let plain = "Pokémon\t– 01\n日本語\n";
        assert!(matches!(escaped(plain), Cow::Borrowed(text) if text == plain));
        // The last is the one-character form of ESC [.
        let acted_on = "é\u{1b}]52;c;eA==\u{7}\r\n\u{9b}2J";
        let shown = "é\\u{1b}]52;c;eA==\\u{7}\\u{d}\n\\u{9b}2J";
        assert_eq!(escaped(acted_on), shown);
        let mut out = Escaped(Vec::new());
        writeln!(out, "why: {acted_on}").unwrap();
        assert_eq!(String::from_utf8(out.0).unwrap(), format!("why: {shown}\n"));
    }

    #[test]
    fn what_is_written_reaches_the_reader_whole() {
        let mut out = Vec::new();
        assert!(write(&mut out, b"a report\nof two lines\n").unwrap());
        assert_eq!(out, b"a report\nof two lines\n");
    }

    #[test]
    fn a_reader_that_has_gone_is_no_error_and_any_other_failure_is() {
        let gone = write(&mut Failing(io::ErrorKind::BrokenPipe), b"a report\n");
        assert!(!gone.unwrap());
        let full = write(&mut Failing(io::ErrorKind::StorageFull), b"a report\n");
        assert_eq!(full.unwrap_err().kind(), io::ErrorKind::StorageFull);
    }
}
