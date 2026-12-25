//! What a command prints on stdout, written so that a reader that has gone ends the command
//! quietly instead of with `print!`'s panic.

use std::io::{self, Write};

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
