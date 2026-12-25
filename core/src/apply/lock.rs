//! One apply of a file at a time: the command beside a window, or two of either, on one machine
//! and one state directory. Two at once would each remove the other's remux for its own.
//!
//! The lock is on a small file of subcheck's own, in the state directory, that stands for the
//! file: never on the remux or the original. Some mounts make a lock of byte-range locks that
//! refuse every read and write through another descriptor (SMB, flock(2)), and mkvmerge and the
//! check each open the remux for themselves. Nothing is made in the user's folder for it.
//!
//! What it does not do: an apply under another state directory (another user, `XDG_STATE_HOME`)
//! or on another machine that has the folder mounted takes a lock of its own and is not kept out.
//!
//! mkvmerge is given the lock too ([`Held::fd`]). One that outlives its apply, which `kill -9` can
//! leave writing for minutes, so holds it until it is done, and no second one starts beside it.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::FlockOperation;
use rustix::io::Errno;
use sha2::{Digest, Sha256};

/// Why a file fails that another apply has.
pub(super) const BUSY: &str = "another apply is working on this file";

/// How many times [`hold`] opens the lock's file while it finds it gone or another's once locked.
const TRIES: usize = 3;

/// This apply's hold on a file, until it is dropped: the lock's file is then removed, still
/// locked, so that the next apply starts on one of its own. A signal that ends subcheck leaves
/// the file, as `kill -9` does: it is empty, no one's once subcheck is gone, and taken again by
/// the next apply. Removed by the signal's cleanup it would let that apply in while this one is
/// still being ended.
pub(super) struct Held {
    path: PathBuf,
    file: fs::File,
}

impl Held {
    /// The lock itself, for mkvmerge to hold as well: it lasts until every copy of the descriptor
    /// is closed.
    pub(super) fn fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // Only ours: one removed by hand meanwhile may have another apply's in its place.
        if names(&self.path, &self.file) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Take the lock for `file` under `state` ([`path_for`], [`hold`]) for this apply, or say why
/// not: another apply has it ([`BUSY`]), or the lock's file could not be made or locked.
pub(super) fn hold_for(state: &Path, file: &Path) -> Result<Held, String> {
    let path =
        path_for(state, file).map_err(|e| format!("locking the file for this apply: {e}"))?;
    match hold(&path) {
        Ok(Some(held)) => Ok(held),
        Ok(None) => Err(BUSY.into()),
        Err(e) => Err(format!(
            "locking the file for this apply: {}: {e}",
            path.display()
        )),
    }
}

/// Where the lock for `file` is under `state`. Named by a hash of the file's folder, with links
/// and `..` resolved, and its name as given: the remux is made beside that name and swapped onto
/// it, whatever the name leads to.
pub(super) fn path_for(state: &Path, file: &Path) -> io::Result<PathBuf> {
    let mut hasher = Sha256::new();
    hasher.update(
        fs::canonicalize(super::dir_of(file))?
            .as_os_str()
            .as_bytes(),
    );
    hasher.update(b"/");
    hasher.update(file.file_name().unwrap_or_default().as_bytes());
    let mut name = String::new();
    for byte in &hasher.finalize()[..16] {
        let _ = write!(name, "{byte:02x}");
    }
    Ok(state.join("locks").join(format!("{name}.lock")))
}

/// Take the lock at `path` for this apply, making its file and folder if they are not there.
/// `None` when another apply has it ([`BUSY`]). On a filesystem with no locks the hold is one in
/// name only, and apply goes on as it did before there was a lock.
pub(super) fn hold(path: &Path) -> io::Result<Option<Held>> {
    hold_with(path, &flock, &mut || {})
}

fn flock(file: &fs::File) -> rustix::io::Result<()> {
    rustix::fs::flock(file, FlockOperation::NonBlockingLockExclusive)
}

/// [`hold`], locking with `flock`, and with `between` run between the file's open and its lock
/// (for a test to end another hold there). A lock is on the file that was opened, and what
/// `flock` says of it, ours or another's, counts only if `path` still names that file: an apply
/// that had it removes the file as it lets go, and a lock on that one keeps no later apply out.
fn hold_with(
    path: &Path,
    flock: &dyn Fn(&fs::File) -> rustix::io::Result<()>,
    between: &mut dyn FnMut(),
) -> io::Result<Option<Held>> {
    if let Some(dir) = path.parent() {
        super::state_folder(dir)?;
    }
    for _ in 0..TRIES {
        let file = open(path)?;
        between();
        let locked = lock(&file, flock)?;
        if names(path, &file) {
            if locked == Lock::Theirs {
                return Ok(None);
            }
            // Made only now: dropped, a `Held` removes the lock's file.
            let path = path.to_path_buf();
            return Ok(Some(Held { path, file }));
        }
    }
    // The file went each time: others are taking the lock and letting it go.
    Ok(None)
}

/// Open the lock's file, made if it is not there; a link in its place is not followed. For
/// writing, which NFS asks of an exclusive lock; but one that a killed `sudo subcheck` left in
/// the user's own state directory is root's, and is opened as it can be: it would otherwise stop
/// every later apply of its file.
fn open(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.custom_flags(libc::O_NOFOLLOW);
    let made = options.clone().write(true).create(true).open(path);
    match made {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            options.read(true).open(path).map_err(|_| e)
        }
        made => made,
    }
}

/// Whether `path` names `file`, the file itself and not a link to it.
fn names(path: &Path, file: &fs::File) -> bool {
    let (Ok(named), Ok(held)) = (fs::symlink_metadata(path), file.metadata()) else {
        return false;
    };
    (named.dev(), named.ino()) == (held.dev(), held.ino())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lock {
    Ours,
    Theirs,
    /// The filesystem has no locks to give.
    NoLocks,
}

/// What `flock` says of a lock on `file`, asked again when a signal interrupted it. Another's
/// when it would have to wait, and when it is refused outright, as a mount that makes the lock of
/// byte-range locks refuses one that is held (EACCES). Any refusal that is neither that nor "no
/// locks here" is an error: taken for no lock to be had, it would let two applies at one file.
fn lock(file: &fs::File, flock: &dyn Fn(&fs::File) -> rustix::io::Result<()>) -> io::Result<Lock> {
    // Lists, not patterns: EAGAIN is EWOULDBLOCK on Linux and macOS, and ENOTSUP is EOPNOTSUPP
    // on Linux alone.
    let held = [Errno::WOULDBLOCK, Errno::AGAIN, Errno::ACCESS];
    let none = [Errno::NOLCK, Errno::NOTSUP, Errno::OPNOTSUPP, Errno::NOSYS];
    loop {
        match flock(file) {
            Ok(()) => return Ok(Lock::Ours),
            Err(e) if e == Errno::INTR => {}
            Err(e) if held.contains(&e) => return Ok(Lock::Theirs),
            Err(e) if none.contains(&e) => return Ok(Lock::NoLocks),
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    use super::*;

    /// [`hold`], tried for a while: a descriptor this test just closed can live on for a moment
    /// in a child another test's thread forked and has not yet exec'd, and its lock with it.
    fn hold_soon(path: &Path) -> Held {
        for _ in 0..100 {
            if let Some(held) = hold(path).unwrap() {
                return held;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("{} is still locked", path.display());
    }

    #[test]
    fn a_file_another_apply_holds_is_refused_until_that_apply_is_done() {
        let dir = tempfile::tempdir().unwrap();
        // Its folder is made with it.
        let path = dir.path().join("locks/0123.lock");
        let first = hold(&path).unwrap().expect("no one has it");
        assert!(hold(&path).unwrap().is_none());
        assert!(hold(&path).unwrap().is_none(), "a refusal changes nothing");
        // Done: the lock's file goes with it, and the next apply makes its own.
        drop(first);
        assert!(!path.exists());
        let second = hold_soon(&path);
        assert!(hold(&path).unwrap().is_none());
        drop(second);
        assert!(!path.exists());
    }

    #[test]
    fn the_lock_a_killed_apply_left_is_no_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("0123.lock");
        // Killed: the lock went with the process, and its file stayed.
        let killed = fs::File::create(&path).unwrap();
        flock(&killed).unwrap();
        assert!(hold(&path).unwrap().is_none());
        drop(killed);
        assert!(path.exists());
        drop(hold_soon(&path));
        assert!(!path.exists());
    }

    #[test]
    fn a_lock_let_go_between_the_open_and_the_lock_is_taken_on_a_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("0123.lock");
        let mut first = Some(hold(&path).unwrap().unwrap());
        let mut opens = 0;
        // The other apply ends once this one has its file open: this one's lock would be on a
        // file with no name, which would keep no one out.
        let held = hold_with(&path, &flock, &mut || {
            opens += 1;
            first = None;
        })
        .unwrap()
        .expect("the lock is free");
        assert_eq!(opens, 2);
        assert!(names(&path, &held.file));
        assert!(hold(&path).unwrap().is_none());
        drop(held);
        // The same when the lock is refused, as while a child forked just then has a copy of the
        // other's descriptor: a lock on a file with no name is no one's hold on this one.
        let mut first = Some(hold_soon(&path));
        let refused_first = Cell::new(true);
        let held = hold_with(
            &path,
            &|file| {
                if refused_first.replace(false) {
                    return Err(Errno::WOULDBLOCK);
                }
                flock(file)
            },
            &mut || first = None,
        )
        .unwrap()
        .expect("the lock is free");
        assert!(names(&path, &held.file));
        // A lock whose file goes every time is given up as another's.
        drop(held);
        let mut opens = 0;
        let gone = hold_with(&path, &flock, &mut || {
            opens += 1;
            fs::remove_file(&path).unwrap();
        })
        .unwrap();
        assert!(gone.is_none());
        assert_eq!(opens, TRIES);
    }

    #[test]
    fn letting_go_removes_only_the_file_that_was_locked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("0123.lock");
        let held = hold(&path).unwrap().unwrap();
        // Removed by hand, and another apply's made in its place.
        fs::remove_file(&path).unwrap();
        let other = hold(&path).unwrap().unwrap();
        drop(held);
        assert!(names(&path, &other.file));
        assert!(hold(&path).unwrap().is_none());
    }

    #[test]
    fn a_link_where_the_lock_goes_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let (path, theirs) = (dir.path().join("0123.lock"), dir.path().join("theirs"));
        fs::write(&theirs, "theirs").unwrap();
        std::os::unix::fs::symlink(&theirs, &path).unwrap();
        assert!(hold(&path).is_err());
        assert!(path.is_symlink());
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "theirs");
    }

    #[test]
    fn what_flock_refuses_with_says_whether_the_lock_is_anothers_or_there_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let file = fs::File::create(dir.path().join("0123.lock")).unwrap();
        let said = |errno: Errno| lock(&file, &|_| Err(errno));
        for errno in [Errno::WOULDBLOCK, Errno::AGAIN, Errno::ACCESS] {
            assert_eq!(said(errno).unwrap(), Lock::Theirs, "{errno:?}");
        }
        for errno in [Errno::NOLCK, Errno::NOTSUP, Errno::OPNOTSUPP, Errno::NOSYS] {
            assert_eq!(said(errno).unwrap(), Lock::NoLocks, "{errno:?}");
        }
        // Nothing else is taken for either.
        for errno in [Errno::IO, Errno::BADF, Errno::INVAL, Errno::PERM] {
            let err = said(errno).unwrap_err();
            assert_eq!(err.raw_os_error(), Some(errno.raw_os_error()));
        }
        // Interrupted, it is asked again.
        let asked = Cell::new(0);
        let interrupted_twice = |_: &fs::File| {
            asked.set(asked.get() + 1);
            if asked.get() < 3 {
                Err(Errno::INTR)
            } else {
                Ok(())
            }
        };
        assert_eq!(lock(&file, &interrupted_twice).unwrap(), Lock::Ours);
        assert_eq!(asked.get(), 3);
    }

    #[test]
    fn a_hold_follows_what_the_lock_says() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("0123.lock");
        let with = |errno: Errno| hold_with(&path, &|_| Err(errno), &mut || {});
        // Another's: refused, and its file left where it is.
        fs::write(&path, "").unwrap();
        assert!(with(Errno::ACCESS).unwrap().is_none());
        assert!(path.exists());
        // An error: no hold, and no going on without one.
        assert_eq!(
            with(Errno::IO).err().and_then(|e| e.raw_os_error()),
            Some(libc::EIO)
        );
        assert!(path.exists());
        // No locks here: apply goes on, as it did before there was one.
        let unlocked = with(Errno::NOLCK).unwrap().expect("a hold in name");
        assert!(hold(&path).unwrap().is_some(), "nothing is locked");
        drop(unlocked);
    }

    #[test]
    fn the_lock_for_a_file_says_when_another_apply_has_it_and_goes_when_it_is_done() {
        let dir = tempfile::tempdir().unwrap();
        let (state, file) = (dir.path().join("state"), dir.path().join("a.mkv"));
        let path = path_for(&state, &file).unwrap();
        let first = hold_for(&state, &file).unwrap_or_else(|e| panic!("{e}"));
        assert!(path.exists());
        assert_eq!(hold_for(&state, &file).err().as_deref(), Some(BUSY));
        // The refusal took nothing of the first one's.
        assert!(names(&path, &first.file));
        drop(first);
        assert!(!path.exists());
        // A lock that cannot be made is said as that, with its path, not as another apply.
        fs::remove_dir(state.join("locks")).unwrap();
        fs::write(state.join("locks"), "no folder").unwrap();
        let err = hold_for(&state, &file).err().unwrap();
        let said = format!("locking the file for this apply: {}: ", path.display());
        assert!(err.starts_with(&said), "{err}");
    }

    #[test]
    fn a_lock_file_that_cannot_be_written_is_locked_all_the_same() {
        if rustix::process::geteuid().is_root() {
            eprintln!("skipped: root can write any file");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("0123.lock");
        // As the one a killed `sudo subcheck` left is to the user.
        fs::File::create(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        let held = hold(&path).unwrap().expect("no one has it");
        assert!(hold(&path).unwrap().is_none());
        drop(held);
        assert!(!path.exists());
        // A folder that takes no lock file says why, not that a file is missing.
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        let refused = hold(&path).err().map(|e| e.kind());
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(refused, Some(io::ErrorKind::PermissionDenied));
    }

    #[test]
    fn the_locks_folder_root_makes_is_the_state_directorys_owners() {
        if !rustix::process::geteuid().is_root() {
            eprintln!("skipped: only root can give a folder away");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        fs::create_dir(&state).unwrap();
        std::os::unix::fs::chown(&state, Some(1234), Some(2345)).unwrap();
        drop(hold_for(&state, &dir.path().join("a.mkv")).unwrap_or_else(|e| panic!("{e}")));
        let locks = fs::metadata(state.join("locks")).unwrap();
        assert_eq!((locks.uid(), locks.gid()), (1234, 2345));
    }

    #[test]
    fn a_files_lock_is_under_the_state_directory_and_one_for_every_way_to_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (state, library) = (dir.path().join("state"), dir.path().join("library"));
        fs::create_dir_all(library.join("show")).unwrap();
        std::os::unix::fs::symlink(library.join("show"), dir.path().join("link")).unwrap();
        let file = library.join("show/a.mkv");
        let path = path_for(&state, &file).unwrap();
        assert_eq!(path.parent().unwrap(), state.join("locks"));
        assert_eq!(path.file_name().unwrap().len(), 32 + ".lock".len());
        for same in ["library/show/../show/a.mkv", "link/a.mkv"] {
            assert_eq!(path_for(&state, &dir.path().join(same)).unwrap(), path);
        }
        for other in ["library/show/b.mkv", "library/a.mkv"] {
            assert_ne!(path_for(&state, &dir.path().join(other)).unwrap(), path);
        }
        // Asking makes nothing, and the lock itself nothing beside the file.
        assert!(!state.exists());
        drop(hold(&path).unwrap().unwrap());
        assert_eq!(fs::read_dir(library.join("show")).unwrap().count(), 0);
        // A folder that is not there has no file to lock.
        assert!(path_for(&state, &dir.path().join("none/a.mkv")).is_err());
    }
}
