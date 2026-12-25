//! The browser's stand-in for `std::fs` ([`super`]), as far as `scan` and `apply` use it: a tree
//! of files by absolute path. A file is either one the person picked, read through its [`ReadAt`]
//! and never written, or one subcheck wrote, held in memory. A directory is there while it holds a
//! file or was made. Everything runs on the one thread that holds the tree, a worker's.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

/// A picked file's bytes, at any offset.
pub trait ReadAt {
    /// Fill `buf` from `offset`; an error when the file ends before it is full.
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
}

impl ReadAt for Vec<u8> {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        let bytes = usize::try_from(offset)
            .ok()
            .and_then(|at| self.get(at..at.checked_add(buf.len())?))
            .ok_or(ErrorKind::UnexpectedEof)?;
        buf.copy_from_slice(bytes);
        Ok(())
    }
}

#[derive(Clone)]
struct Node {
    /// Told apart from any other file the tree has held, as an inode is.
    id: u64,
    size: u64,
    modified: SystemTime,
    bytes: Bytes,
}

#[derive(Clone)]
enum Bytes {
    Picked(Rc<dyn ReadAt>),
    Written(Rc<RefCell<Vec<u8>>>),
}

#[derive(Default)]
struct Tree {
    next: u64,
    files: BTreeMap<PathBuf, Node>,
    made: BTreeSet<PathBuf>,
}

impl Tree {
    fn put(&mut self, path: PathBuf, size: u64, modified: SystemTime, bytes: Bytes) {
        self.next += 1;
        let id = self.next;
        self.files.insert(
            path,
            Node {
                id,
                size,
                modified,
                bytes,
            },
        );
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.made.iter().any(|d| d.starts_with(path))
            || self.files.keys().any(|f| f != path && f.starts_with(path))
    }
}

thread_local! {
    static TREE: RefCell<Tree> = RefCell::default();
}

/// Put a picked file of `size` bytes, last changed at `modified`, at `path`, in place of any there.
pub fn pick(path: &Path, size: u64, modified: SystemTime, bytes: Rc<dyn ReadAt>) {
    let path = clean(path);
    TREE.with_borrow_mut(|t| t.put(path, size, modified, Bytes::Picked(bytes)));
}

/// Forget every file, picked and written.
pub fn clear() {
    TREE.with_borrow_mut(|t| {
        t.files.clear();
        t.made.clear();
    });
}

/// The files subcheck wrote under `dir`, by path; taken out of the tree.
pub fn take_written(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let dir = clean(dir);
    TREE.with_borrow_mut(|t| {
        let (taken, kept) = std::mem::take(&mut t.files)
            .into_iter()
            .partition(|(p, n)| p.starts_with(&dir) && matches!(n.bytes, Bytes::Written(_)));
        t.files = kept;
        t.made.retain(|d| !d.starts_with(&dir));
        let taken: BTreeMap<PathBuf, Node> = taken;
        taken
            .into_iter()
            .filter_map(|(path, node)| match node.bytes {
                Bytes::Written(bytes) => Some((path, bytes.take())),
                Bytes::Picked(_) => None,
            })
            .collect()
    })
}

/// `path` from the root, each `.` dropped and each `..` taking the name before it.
fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::ParentDir => {
                out.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    out
}

/// There is no current directory: a relative path is from the root.
pub fn absolute(path: &Path) -> io::Result<PathBuf> {
    Ok(clean(path))
}

fn node(path: &Path) -> io::Result<Node> {
    let path = clean(path);
    TREE.with_borrow(|t| t.files.get(&path).cloned())
        .ok_or_else(|| {
            io::Error::new(
                ErrorKind::NotFound,
                "not among the files this page has open",
            )
        })
}

pub fn is_file(path: &Path) -> bool {
    node(path).is_ok()
}

pub fn is_dir(path: &Path) -> bool {
    let path = clean(path);
    TREE.with_borrow(|t| t.is_dir(&path))
}

pub fn is_there(path: &Path) -> bool {
    is_file(path) || is_dir(path)
}

/// What there is to know of a file.
#[derive(Debug, Clone)]
pub struct Metadata {
    id: u64,
    size: u64,
    modified: SystemTime,
}

#[allow(clippy::len_without_is_empty)] // `std::fs::Metadata`'s names
impl Metadata {
    pub fn len(&self) -> u64 {
        self.size
    }

    pub fn modified(&self) -> io::Result<SystemTime> {
        Ok(self.modified)
    }

    pub fn is_symlink(&self) -> bool {
        false
    }

    pub fn permissions(&self) -> Permissions {
        Permissions(())
    }
}

/// `std::os::unix::fs::MetadataExt`'s, as far as `apply` compares two looks at one file: the tree
/// has no links and no change times, so a file is told by its id, its size and its mtime.
pub trait MetadataExt {
    fn dev(&self) -> u64;
    fn ino(&self) -> u64;
    fn ctime(&self) -> i64;
    fn ctime_nsec(&self) -> i64;
    fn nlink(&self) -> u64;
}

impl MetadataExt for Metadata {
    fn dev(&self) -> u64 {
        0
    }

    fn ino(&self) -> u64 {
        self.id
    }

    fn ctime(&self) -> i64 {
        0
    }

    fn ctime_nsec(&self) -> i64 {
        0
    }

    fn nlink(&self) -> u64 {
        1
    }
}

/// Every file here has the same.
#[derive(Debug, Clone)]
pub struct Permissions(());

pub fn metadata(path: &Path) -> io::Result<Metadata> {
    let n = node(path)?;
    let size = match &n.bytes {
        Bytes::Picked(_) => n.size,
        Bytes::Written(bytes) => bytes.borrow().len() as u64,
    };
    Ok(Metadata {
        id: n.id,
        size,
        modified: n.modified,
    })
}

pub fn symlink_metadata(path: &Path) -> io::Result<Metadata> {
    metadata(path)
}

/// An open file: one to read, or one just made to write.
pub struct File {
    path: PathBuf,
    node: Node,
}

impl std::fmt::Debug for File {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("File").field(&self.path).finish()
    }
}

impl File {
    pub fn open(path: &Path) -> io::Result<File> {
        Ok(File {
            path: clean(path),
            node: node(path)?,
        })
    }

    /// A new, empty file, in place of one subcheck wrote there; a picked file is never replaced.
    pub fn create(path: &Path) -> io::Result<File> {
        if let Ok(Node {
            bytes: Bytes::Picked(_),
            ..
        }) = node(path)
        {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "a file the page has open is only read",
            ));
        }
        let at = clean(path);
        TREE.with_borrow_mut(|t| {
            t.put(at, 0, SystemTime::UNIX_EPOCH, Bytes::Written(Rc::default()));
        });
        File::open(path)
    }

    pub fn create_new(path: &Path) -> io::Result<File> {
        if is_there(path) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        File::create(path)
    }

    pub fn metadata(&self) -> io::Result<Metadata> {
        metadata(&self.path)
    }

    pub fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        match &self.node.bytes {
            Bytes::Picked(bytes) => bytes.read_exact_at(buf, offset),
            Bytes::Written(bytes) => bytes.borrow().read_exact_at(buf, offset),
        }
    }
}

impl Write for File {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match &self.node.bytes {
            Bytes::Picked(_) => Err(ErrorKind::PermissionDenied.into()),
            Bytes::Written(bytes) => {
                bytes.borrow_mut().extend_from_slice(buf);
                Ok(buf.len())
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn create_dir_all(path: &Path) -> io::Result<()> {
    let path = clean(path);
    TREE.with_borrow_mut(|t| t.made.insert(path));
    Ok(())
}

/// Forgets a file, a picked one too: the person's own is untouched.
pub fn remove_file(path: &Path) -> io::Result<()> {
    let path = clean(path);
    TREE.with_borrow_mut(|t| t.files.remove(&path))
        .map(drop)
        .ok_or_else(|| ErrorKind::NotFound.into())
}

/// Why nothing changes a picked file.
pub const ONLY_READ: &str = "a browser cannot change the files it is given";

fn only_read<T>() -> io::Result<T> {
    Err(io::Error::new(ErrorKind::Unsupported, ONLY_READ))
}

/// No path here is a link.
pub fn read_link(_: &Path) -> io::Result<PathBuf> {
    Err(ErrorKind::InvalidInput.into())
}

pub fn rename(_: &Path, _: &Path) -> io::Result<()> {
    only_read()
}

pub fn hard_link(_: &Path, _: &Path) -> io::Result<()> {
    only_read()
}

pub fn set_permissions(_: &Path, _: Permissions) -> io::Result<()> {
    only_read()
}

/// One name in a directory.
pub struct DirEntry {
    path: PathBuf,
    is_dir: bool,
}

/// What a name in a directory is.
#[derive(Debug, Clone, Copy)]
pub struct FileType {
    is_dir: bool,
}

impl FileType {
    pub fn is_dir(self) -> bool {
        self.is_dir
    }
}

impl DirEntry {
    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }

    pub fn file_name(&self) -> std::ffi::OsString {
        self.path.file_name().unwrap_or_default().to_os_string()
    }

    pub fn file_type(&self) -> io::Result<FileType> {
        Ok(FileType {
            is_dir: self.is_dir,
        })
    }
}

/// The names in `dir`, in order.
pub fn read_dir(dir: &Path) -> io::Result<impl Iterator<Item = io::Result<DirEntry>>> {
    let dir = clean(dir);
    if !is_dir(&dir) {
        return Err(ErrorKind::NotFound.into());
    }
    let names: BTreeMap<PathBuf, bool> = TREE.with_borrow(|t| {
        let files = t.files.keys().map(|f| (f, false));
        let made = t.made.iter().map(|d| (d, true));
        files
            .chain(made)
            .filter_map(|(path, made)| {
                let mut below = path.strip_prefix(&dir).ok()?.components();
                let name = below.next()?;
                Some((dir.join(name), made || below.next().is_some()))
            })
            .collect()
    });
    Ok(names
        .into_iter()
        .map(|(path, is_dir)| Ok(DirEntry { path, is_dir })))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn picked(path: &str, bytes: &[u8]) {
        pick(
            Path::new(path),
            bytes.len() as u64,
            SystemTime::UNIX_EPOCH + Duration::from_secs(5),
            Rc::new(bytes.to_vec()),
        );
    }

    fn names(dir: &str) -> Vec<(String, bool)> {
        read_dir(Path::new(dir))
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                let name = e.file_name().to_string_lossy().into_owned();
                (name, e.file_type().unwrap().is_dir())
            })
            .collect()
    }

    #[test]
    fn a_picked_file_reads_at_any_offset_and_is_never_written() {
        picked("/Show/E01.mkv", b"0123456789");
        let path = Path::new("Show/./x/../E01.mkv");
        let file = File::open(path).unwrap();
        let mut buf = [0; 3];
        file.read_exact_at(&mut buf, 7).unwrap();
        assert_eq!(&buf, b"789");
        let past = file.read_exact_at(&mut buf, 8).unwrap_err();
        assert_eq!(past.kind(), ErrorKind::UnexpectedEof);
        let meta = file.metadata().unwrap();
        assert_eq!(meta.len(), 10);
        assert!(File::create(path).is_err());
        assert!(File::open(path).unwrap().write_all(b"x").is_err());
        assert!(rename(path, Path::new("/other")).is_err());
        assert_eq!(metadata(path).unwrap().ino(), meta.ino());
        // The same path picked again is another file.
        picked("/Show/E01.mkv", b"0123456789");
        assert_ne!(metadata(path).unwrap().ino(), meta.ino());
    }

    #[test]
    fn directories_are_what_the_files_are_in() {
        picked("/Show/S1/E01.mkv", b"a");
        picked("/Show/notes.txt", b"b");
        create_dir_all(Path::new("/Show/made")).unwrap();
        assert_eq!(names("/"), [("Show".to_string(), true)]);
        assert_eq!(
            names("/Show"),
            [
                ("S1".to_string(), true),
                ("made".to_string(), true),
                ("notes.txt".to_string(), false)
            ]
        );
        assert!(is_dir(Path::new("/Show/S1")) && !is_file(Path::new("/Show/S1")));
        assert!(!is_dir(Path::new("/Show/S1/E01.mkv")));
        // A name that only starts the same is no directory's.
        assert!(!is_there(Path::new("/Sho")));
        assert!(read_dir(Path::new("/gone")).is_err());
    }

    #[test]
    fn what_was_written_is_taken_and_picked_files_stay() {
        picked("/out/E01.mkv", b"a");
        create_dir_all(Path::new("/out")).unwrap();
        let at = Path::new("/out/E01.track2.ass");
        File::create_new(at).unwrap().write_all(b"one").unwrap();
        assert!(File::create_new(at).is_err());
        let mut file = File::create(at).unwrap();
        file.write_all(b"tw").unwrap();
        file.write_all(b"o").unwrap();
        assert_eq!(metadata(at).unwrap().len(), 3);
        assert_eq!(
            take_written(Path::new("/out")),
            [(at.to_path_buf(), b"two".to_vec())]
        );
        assert!(!is_there(at) && is_file(Path::new("/out/E01.mkv")));
        remove_file(Path::new("/out/E01.mkv")).unwrap();
        assert!(remove_file(Path::new("/out/E01.mkv")).is_err());
        picked("/out/E01.mkv", b"a");
        clear();
        assert!(!is_there(Path::new("/out")));
    }
}
