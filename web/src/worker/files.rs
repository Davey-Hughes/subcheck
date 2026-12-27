//! The files the person opened, read where the library asks and nowhere else: a
//! [`FileReaderSync`], which only a worker has, waits for the bytes of a slice.

use std::cell::RefCell;
use std::io;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use jiff::Timestamp;
use js_sys::Uint8Array;
use subcheck_core::disk::{self, ReadAt};
use web_sys::{Blob, File, FileReaderSync};

/// How much is read at once when less is asked for: the library reads an index in small pieces, and
/// each read waits for the browser.
const AHEAD: u64 = 64 << 10;

struct Picked {
    file: File,
    size: u64,
    reader: FileReaderSync,
    /// The last piece read, and where it starts.
    last: RefCell<(u64, Vec<u8>)>,
}

impl Picked {
    fn read(&self, from: u64, to: u64) -> io::Result<Vec<u8>> {
        #[allow(clippy::cast_precision_loss)] // no file has 2^53 bytes
        let slice = self
            .file
            .slice_with_f64_and_f64(from as f64, to as f64)
            .map_err(|e| failed(&e))?;
        read(&self.reader, &slice)
    }
}

fn read(reader: &FileReaderSync, blob: &Blob) -> io::Result<Vec<u8>> {
    let bytes = reader.read_as_array_buffer(blob).map_err(|e| failed(&e))?;
    Ok(Uint8Array::new(&bytes).to_vec())
}

/// Why the browser could not read: the file was moved or changed since it was opened, as a rule.
fn failed(error: &wasm_bindgen::JsValue) -> io::Error {
    let said = js_sys::Reflect::get(error, &"message".into())
        .ok()
        .and_then(|m| m.as_string())
        .unwrap_or_else(|| "the browser gave no reason".into());
    io::Error::other(format!("{said} (open its folder again?)"))
}

impl ReadAt for Picked {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        let end = offset
            .checked_add(buf.len() as u64)
            .filter(|end| *end <= self.size)
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        let mut last = self.last.borrow_mut();
        let (from, bytes) = &*last;
        if !(*from <= offset && end <= from + bytes.len() as u64) {
            let to = end.max(offset + AHEAD).min(self.size);
            *last = (offset, self.read(offset, to)?);
        }
        let (from, bytes) = &*last;
        let at = usize::try_from(offset - from).map_err(io::Error::other)?;
        let part = bytes
            .get(at..at + buf.len())
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        buf.copy_from_slice(part);
        Ok(())
    }
}

/// Has the library find `file` at `path`.
pub fn pick(path: &Path, size: u64, time: Timestamp, file: File) -> anyhow::Result<()> {
    let reader = FileReaderSync::new().map_err(|e| failed(&e))?;
    let last = RefCell::default();
    let since = u64::try_from(time.as_nanosecond()).unwrap_or(0);
    let modified: SystemTime = UNIX_EPOCH + Duration::from_nanos(since);
    let picked = Picked {
        file,
        size,
        reader,
        last,
    };
    disk::pick(path, size, modified, Rc::new(picked));
    Ok(())
}

/// All of `file`, for one that is small.
pub fn whole(file: &File) -> anyhow::Result<Vec<u8>> {
    let reader = FileReaderSync::new().map_err(|e| failed(&e))?;
    Ok(read(&reader, file)?)
}
