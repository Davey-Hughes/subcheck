//! One database's records taken into another ([`Store::import`]), and a copy of a database to hand
//! over ([`Store::export`]): how the web app, whose database lives in the browser, and subcheck on
//! a computer give each other their scans and decisions.
//!
//! An import adds what the other records and this does not, so taking the same file twice, or one
//! that came from here and went on elsewhere, changes nothing it need not. Three rules settle the
//! rest:
//!
//! - The file may be anyone's. All of it is read by the types the store has for it before a row is
//!   written, and nothing in it is ever run ([`llm::imported`]).
//! - Records go to the file they were made of ([`Store::places`]), and a check of that file as it is
//!   here stays current over one of another state of it ([`settle`]).
//! - Of two acts on a finding the later counts, taking a decision back being one, and where the
//!   times do not say, the one that approves less ([`counting`]): at worst there is work to do again.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
#[cfg(not(target_family = "wasm"))]
use rusqlite::OpenFlags;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params, params_from_iter};

use super::db::{LATER, SCHEMA_VERSION, one_spaced, own_schema};
use super::view::{FINDING_COLUMNS, decision as decision_row, file_record, finding};
use super::write::{CALL_COLUMNS, SCAN_COLUMNS, call, from_json, insert_decision, scan_row, time};
use super::{CarryKey, Decision, Finding, State, Store};
use crate::{disk, llm, scan};

/// What [`Store::import`] took.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Imported {
    /// The files here that it took records of.
    pub files: usize,
    /// Findings that were not here.
    pub findings: usize,
    /// Findings that were here, or took a check's place, and were given a later decision.
    pub decided: usize,
    /// Files whose records went to another path, where the file is here: `(there, here)`.
    pub moved: Vec<(String, String)>,
    /// Files left out, and why.
    pub left_out: Vec<(String, LeftOut)>,
    /// What could not be read of the folders the files were looked for in.
    pub warnings: Vec<String>,
}

/// Why an import left a file's records out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftOut {
    /// No file like it is here.
    NotHere,
    /// A file of its name is here, of another size than its records were made of.
    Another,
    /// It could be any of several files here.
    Several,
}

/// What becomes of records whose file is not here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// They come in under the path they have, for a browser, which has no file until the person
    /// opens one.
    Keep,
    LeaveOut,
}

/// A file as another computer, or a browser, may know it: by a path of its own, and its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub path: String,
    pub size: u64,
}

/// Which of `candidates` is the file `file` names under another path: of those of its size and its
/// name, the one whose path shares the most folders with it, counted from the name back. `None`
/// with none, or when two share as many.
pub fn same_file<'a>(file: &Known, candidates: &'a [Known]) -> Option<&'a Known> {
    let of_its_size = candidates.iter().filter(|c| c.size == file.size);
    closest(&file.path, of_its_size, |c| &c.path).ok().flatten()
}

/// Of `candidates`, the one whose path shares the most with `path`, counted from the name back:
/// `None` when none has its name, and an error when two share as many.
fn closest<'a, T>(
    path: &str,
    candidates: impl Iterator<Item = &'a T>,
    path_of: impl Fn(&T) -> &str,
) -> Result<Option<&'a T>, LeftOut> {
    let shared = |other: &str| {
        let (a, b) = (Path::new(path), Path::new(other));
        a.iter()
            .rev()
            .zip(b.iter().rev())
            .take_while(|(a, b)| a == b)
            .count()
    };
    let mut best = None;
    let mut tied = false;
    for c in candidates {
        let n = shared(path_of(c));
        match best {
            _ if n == 0 => {}
            Some((most, _)) if n < most => {}
            Some((most, _)) if n == most => tied = true,
            _ => {
                best = Some((n, c));
                tied = false;
            }
        }
    }
    if tied {
        return Err(LeftOut::Several);
    }
    Ok(best.map(|(_, c)| c))
}

/// Whether two times are of one unchanged file: a browser gives a file's to the millisecond.
pub fn same_time(a: Timestamp, b: Timestamp) -> bool {
    a.duration_since(b).unsigned_abs() <= std::time::Duration::from_millis(1)
}

/// The tables' columns copied as they are, but for the IDs, scans and paths, which the import maps.
const CHECK_COLUMNS: &str =
    "size, mtime, backend, langs, version, lines, tracks, truncated, error, at";
const FINDING_VALUES: &str = r#"style, original, suggestion, reason, source, occurrences, "before",
    "after", timing, retime"#;
const USAGE_VALUES: &str = "lines, input_tokens, output_tokens, cache_read_tokens, \
                            cache_write_tokens, cost_usd";

impl Store {
    /// Write a copy of the whole database to `to`, one file that needs nothing beside it. An
    /// error when there is a file at `to`, and no file there after any other.
    ///
    /// The copy is made in a directory of its own beside `to`, and renamed: SQLite leaves a part
    /// of one behind when it fails, and would take a name such as `:memory:` for something else
    /// than a file.
    #[cfg(not(target_family = "wasm"))]
    pub fn export(&self, to: &Path) -> anyhow::Result<()> {
        let to = &super::absolute(to)?;
        let copying = || -> anyhow::Result<()> {
            let taken = "there is a file there already";
            anyhow::ensure!(to.symlink_metadata().is_err(), taken);
            let dir = to.parent().context("it is a directory")?;
            let beside = tempfile::Builder::new()
                .prefix(".subcheck-export-")
                .tempdir_in(dir)?;
            let copy = beside.path().join("export.db");
            let name = copy.to_str().context("the path is not valid UTF-8")?;
            self.conn.execute("VACUUM INTO ?1", [name])?;
            crate::apply::flush(&std::fs::File::open(&copy)?)?;
            match tempfile::TempPath::try_from_path(&copy)?.persist_noclobber(to) {
                Ok(()) => Ok(()),
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                    anyhow::bail!(taken)
                }
                // A filesystem with neither a rename that spares a file nor hard links (exFAT on
                // macOS): the name is claimed first, by a file only this makes.
                Err(e) => {
                    std::fs::File::create_new(to)?;
                    std::fs::rename(&e.path, to).inspect_err(|_| {
                        let _ = std::fs::remove_file(to);
                    })?;
                    Ok(())
                }
            }
        };
        copying().with_context(|| format!("writing {}", to.display()))
    }

    /// The whole database, as an export's file holds it.
    pub fn to_bytes(&self) -> anyhow::Result<Vec<u8>> {
        // Compacted first, into memory: SQLite hands over a database's free pages too. In one
        // step, as a browser cannot sleep between two.
        let mut copy = Connection::open_in_memory()?;
        let done = rusqlite::backup::Backup::new(&self.conn, &mut copy)?.step(-1)?;
        anyhow::ensure!(
            done == rusqlite::backup::StepResult::Done,
            "the database is busy"
        );
        copy.execute_batch("VACUUM")?;
        Ok(copy.serialize("main")?.to_vec())
    }

    /// A database in memory of the `bytes` of a file, brought up to this subcheck's schema.
    pub fn from_bytes(mut bytes: Vec<u8>) -> anyhow::Result<Store> {
        const MAGIC: &[u8] = b"SQLite format 3\0";
        anyhow::ensure!(
            bytes.len() >= 100 && bytes.starts_with(MAGIC),
            "not a database"
        );
        // The file format's versions (sqlite.org/fileformat2.html): 2 is WAL, which one in memory
        // cannot have.
        for version in &mut bytes[18..20] {
            *version = 1;
        }
        let mut conn = Connection::open_in_memory()?;
        conn.deserialize_read_exact("main", &bytes[..], bytes.len(), false)?;
        refuse_foreign(&conn)?;
        Store::of(conn, PathBuf::new())
    }

    /// Forget everything recorded, for the web app, whose database is no file the person can
    /// delete.
    pub fn clear(&mut self) -> rusqlite::Result<()> {
        let tx = self.write()?;
        // Each before what it refers to; a check refers to another, which the commit asks after.
        for table in [
            "applied",
            "decisions",
            "findings",
            "checks",
            "usage",
            "scan_files",
            "scans",
        ] {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
        }
        tx.commit()?;
        self.conn.execute_batch("VACUUM")
    }

    /// The files with a check, by path, each with the size and time of its current one: of several
    /// kinds, the one made last, and with none current, the last attempt.
    pub fn checked_files(&self) -> rusqlite::Result<Vec<(Known, Timestamp)>> {
        checked_files(&self.conn)
    }

    /// Take in what `from` records and this does not. A file's records go to the file here that
    /// they were made of, looked for among the MKV files under `folders` and those recorded
    /// ([`Store::places`]); with none, `missing` says what becomes of them. All in one transaction,
    /// and none of it when `from` has a row this subcheck cannot read.
    pub fn import(
        &mut self,
        from: &Store,
        folders: &[PathBuf],
        missing: Missing,
    ) -> anyhow::Result<Imported> {
        // Before the write lock is taken, which a scan may be waiting for.
        validate(&from.conn)?;
        let mut done = Imported::default();
        let places = self.places(from, folders, missing, &mut done)?;
        let tx = self.write()?;
        let scans = import_scans(&tx, &from.conn, &places)?;
        import_checks(&tx, &from.conn, &places, &scans, &mut done)?;
        tx.commit()?;
        let files: HashSet<&str> = places
            .values()
            .filter(|p| p.checked)
            .map(|p| p.to.as_str())
            .collect();
        done.files = files.len();
        Ok(done)
    }

    /// [`Store::import`] of the database at `file`, which is only read: a copy of it is what is
    /// brought up to this subcheck's schema and taken in.
    #[cfg(not(target_family = "wasm"))]
    pub fn import_file(&mut self, file: &Path, folders: &[PathBuf]) -> anyhow::Result<Imported> {
        let copying = || -> anyhow::Result<(tempfile::TempDir, Store)> {
            let dir = tempfile::tempdir()?;
            let copy = dir.path().join("import.db");
            // Absolute, so that no name is one SQLite has a meaning of its own for.
            let file = super::absolute(file)?;
            let given = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            refuse_foreign(&given)?;
            given.execute("VACUUM INTO ?1", [copy.to_string_lossy()])?;
            let store = Store::open_at(&copy)?;
            Ok((dir, store))
        };
        let (_dir, from) = copying().with_context(|| format!("reading {}", file.display()))?;
        self.import(&from, folders, Missing::LeaveOut)
            .with_context(|| format!("importing {}", file.display()))
    }

    /// Where the records of each file `from` names go: to the file here they were made of. A path
    /// alone does not say which that is, as another release can have taken the name. What does is a
    /// check both databases have, or the file's name and the size its records give it. In order:
    ///
    /// 1. a file on disk whose records here share a check with it, and which is still the file one
    ///    side's records say;
    /// 2. a file on disk of its name and size;
    /// 3. a file on disk whose records share a check, changed since;
    /// 4. a path recorded here with no file now, by either sign.
    ///
    /// Of several at one step, the one whose path is most like its own.
    fn places(
        &self,
        from: &Store,
        folders: &[PathBuf],
        missing: Missing,
        done: &mut Imported,
    ) -> anyhow::Result<HashMap<String, Place>> {
        let mut named = from
            .conn
            .prepare("SELECT path FROM checks UNION SELECT path FROM scan_files ORDER BY 1")?;
        let named = named
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let (found, warnings) = scan::mkv_files(folders)?;
        done.warnings = warnings;
        let recorded: HashMap<String, (u64, Timestamp)> = self
            .checked_files()?
            .into_iter()
            .map(|(f, mtime)| (f.path, (f.size, mtime)))
            .collect();
        // A record names its file by its path as text, so one whose path is not valid UTF-8 can
        // have none, as for a scan.
        let paths: HashSet<&str> = found
            .iter()
            .filter_map(|p| p.to_str())
            .chain(recorded.keys().map(String::as_str))
            .chain(named.iter().map(String::as_str))
            .collect();
        let mut here: HashMap<&str, Vec<Candidate>> = HashMap::new();
        for path in paths {
            let on_disk = disk::is_file(Path::new(path));
            let stamp = scan::file_stamp(Path::new(path)).ok().filter(|_| on_disk);
            let of = recorded.get(path).copied();
            if stamp.is_some() || of.is_some() {
                here.entry(name_of(path)).or_default().push(Candidate {
                    path,
                    stamp,
                    recorded: of,
                });
            }
        }
        let ours = check_marks(&self.conn)?;
        let mut paths_with: HashMap<&CheckMark, Vec<&str>> = HashMap::new();
        for (path, marks) in &ours {
            for mark in marks {
                paths_with.entry(mark).or_default().push(path);
            }
        }
        let theirs = check_marks(&from.conn)?;
        let sizes: HashMap<String, u64> = from
            .checked_files()?
            .into_iter()
            .map(|(f, _)| (f.path, f.size))
            .collect();

        let mut places = HashMap::new();
        for path in &named {
            let alike = here.get(name_of(path)).map_or(&[][..], Vec::as_slice);
            let at_its_path = alike.iter().find(|c| c.path == path);
            let on_disk = alike.iter().any(|c| c.stamp.is_some());
            let size = sizes.get(path).copied();
            let to = if let Some(size) = size {
                let shares: HashSet<&str> = theirs
                    .get(path)
                    .into_iter()
                    .flatten()
                    .filter_map(|mark| paths_with.get(mark))
                    .flatten()
                    .copied()
                    .collect();
                match file_of(path, size, alike, &shares) {
                    Ok(Some(c)) => Ok(c.path),
                    Ok(None) if missing == Missing::Keep && at_its_path.is_none() => {
                        Ok(path.as_str())
                    }
                    Ok(None) if missing == Missing::Keep || on_disk => Err(LeftOut::Another),
                    Ok(None) => Err(LeftOut::NotHere),
                    Err(several) => Err(several),
                }
            } else if at_its_path.is_some() || missing == Missing::Keep {
                Ok(path.as_str())
            } else {
                // A file a scan named and has no check of: there is nothing to leave out.
                continue;
            };
            match to {
                Ok(to) => {
                    if to != path {
                        done.moved.push((path.clone(), to.to_string()));
                    }
                    let stamp = alike.iter().find(|c| c.path == to).and_then(|c| c.stamp);
                    let place = Place {
                        to: to.to_string(),
                        stamp,
                        checked: size.is_some(),
                    };
                    places.insert(path.clone(), place);
                }
                Err(why) => done.left_out.push((path.clone(), why)),
            }
        }
        Ok(places)
    }
}

/// A file here, or a path recorded with none, that may be one another database names.
struct Candidate<'a> {
    path: &'a str,
    /// Its size and time, when it is on disk.
    stamp: Option<(u64, Timestamp)>,
    /// Those its records here give it.
    recorded: Option<(u64, Timestamp)>,
}

/// Which of `alike`, which have its name, is the file at `path` in the other database, of `size`
/// bytes there; `shares` are the paths here with a check that is one of its. See
/// [`Store::places`].
fn file_of<'a, 'b>(
    path: &str,
    size: u64,
    alike: &'a [Candidate<'b>],
    shares: &HashSet<&str>,
) -> Result<Option<&'a Candidate<'b>>, LeftOut> {
    let has_one = |c: &Candidate| shares.contains(c.path);
    let of_size = |c: &Candidate| c.stamp.is_some_and(|(now, _)| now == size);
    let unchanged = |c: &Candidate| c.stamp.is_some() && c.stamp == c.recorded;
    let steps: [&dyn Fn(&Candidate) -> bool; 4] = [
        &|c| has_one(c) && (of_size(c) || unchanged(c)),
        &of_size,
        &|c| has_one(c) && c.stamp.is_some(),
        &|c| c.stamp.is_none() && (has_one(c) || c.recorded.is_some_and(|(was, _)| was == size)),
    ];
    for step in steps {
        if let Some(c) = closest(path, alike.iter().filter(|c| step(c)), |c| c.path)? {
            return Ok(Some(c));
        }
    }
    Ok(None)
}

/// What a check is known by in any database that has it: its kind, time and backend.
type CheckMark = (String, String, String, String);

/// The marks of the checks of each path, each with the file's name: one scan can check two files
/// in one moment.
fn check_marks(conn: &Connection) -> rusqlite::Result<HashMap<String, HashSet<CheckMark>>> {
    let mut marks: HashMap<String, HashSet<CheckMark>> = HashMap::new();
    let mut stmt = conn.prepare("SELECT path, kind, at, backend FROM checks")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let path: String = r.get(0)?;
        let mark = (name_of(&path).to_string(), r.get(1)?, r.get(2)?, r.get(3)?);
        marks.entry(path).or_default().insert(mark);
    }
    Ok(marks)
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// An error for a database that is not one subcheck made, before a row of it is read. An empty file
/// is one, which opening it would make subcheck's.
///
/// One with a view, a virtual table, a generated column or an index of its own can answer otherwise
/// each time it is asked, past [`validate`], or never come to an end. So can one whose pages
/// lead back to each other, so each page is counted too: with plain tables of sound pages, no
/// query here has more to read than the file holds.
fn refuse_foreign(conn: &Connection) -> anyhow::Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    anyhow::ensure!(version != 0, "not a subcheck database");
    anyhow::ensure!(version <= SCHEMA_VERSION, LATER);
    let foreign = |name: &str| anyhow::anyhow!("{name:?} is no part of a subcheck database");
    let (tables, indexes) = own_schema()?;
    // By the SQL, which is what SQLite goes by, and not the type listed beside it. An index with
    // none is one SQLite makes for a table.
    let mut schema = conn.prepare("SELECT name, sql FROM sqlite_schema WHERE sql IS NOT NULL")?;
    let mut schema = schema.query([])?;
    while let Some(r) = schema.next()? {
        let (name, sql): (String, String) = (r.get(0)?, r.get(1)?);
        if !sql.starts_with("CREATE TABLE ") && !indexes.contains(&one_spaced(&sql)) {
            return Err(foreign(&name));
        }
    }
    let mut listed = conn.prepare(
        "SELECT name, type = 'table' AND NOT EXISTS (
                    SELECT 1 FROM pragma_table_xinfo(t.name) WHERE hidden != 0)
         FROM pragma_table_list t WHERE schema = 'main'",
    )?;
    let mut listed = listed.query([])?;
    while let Some(r) = listed.next()? {
        let (name, plain): (String, bool) = (r.get(0)?, r.get(1)?);
        // Some are SQLite's own, such as what ANALYZE leaves.
        if !plain || !(tables.contains(&name) || name.starts_with("sqlite_")) {
            return Err(foreign(&name));
        }
    }
    // The file's own constraints are left out: they are expressions too.
    conn.pragma_update(None, "ignore_check_constraints", true)?;
    let sound: String = conn.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
    conn.pragma_update(None, "ignore_check_constraints", false)?;
    anyhow::ensure!(sound == "ok", "it is damaged: {sound}");
    Ok(())
}

/// Reads every row of `from` as the rest of subcheck will, since one it cannot read stops `list`,
/// `review` and `scan` of the file from then on, and holds the file to what subcheck itself
/// writes: a run's name goes into the commands it prints for the person to paste, and a finding's
/// fix is unwrapped by its source.
fn validate(from: &Connection) -> anyhow::Result<()> {
    fn every(
        from: &Connection,
        what: &str,
        sql: &str,
        read: impl Fn(&Row) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let mut stmt = from.prepare(sql)?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            read(r).with_context(|| format!("{what} in it cannot be used"))?;
        }
        Ok(())
    }
    every(
        from,
        "a run",
        &format!("SELECT {SCAN_COLUMNS} FROM scans"),
        |r| {
            let scan = scan_row(r)?;
            own_time(r, 2)?;
            let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
            anyhow::ensure!(
                scan.name.starts_with(|c: char| c.is_ascii_alphanumeric())
                    && scan.name.chars().all(plain),
                "no run is named {:?}",
                scan.name
            );
            Ok(())
        },
    )?;
    every(from, "a run's file", "SELECT path FROM scan_files", |r| {
        own_path(&r.get::<_, String>(0)?)
    })?;
    every(
        from,
        "a check",
        "SELECT path, kind, size, mtime, lines, tracks, truncated, error, at, langs, version, backend
         FROM checks",
        |r| {
            own_path(&file_record(r)?.path)?;
            own_time(r, 3)?;
            own_time(r, 8)?;
            from_json::<Vec<String>>(r, 9)?;
            r.get::<_, u32>(10)?;
            r.get::<_, String>(11)?;
            Ok(())
        },
    )?;
    every(
        from,
        "a finding",
        &format!(
            r#"SELECT {FINDING_COLUMNS}, c.kind FROM findings f JOIN checks c ON c.id = f."check""#
        ),
        |r| {
            let f = finding(r)?;
            let kind: String = r.get(12)?;
            anyhow::ensure!(
                f.source == kind
                    && f.timing.is_some() == (kind == "timing")
                    && f.retime.is_some() == (kind == "asr"),
                "a {kind} check has a finding of {:?} without its fix",
                f.source
            );
            Ok(())
        },
    )?;
    every(
        from,
        "a decision",
        &format!("SELECT {DECISION_COLUMNS} FROM decisions"),
        |r| {
            decision_row(r, 0)?;
            own_time(r, 3)
        },
    )?;
    every(from, "an applied fix", "SELECT at FROM applied", |r| {
        own_time(r, 0)
    })?;
    every(
        from,
        "an LLM call",
        &format!("SELECT {CALL_COLUMNS} FROM usage"),
        |r| Ok(call(r).map(|_| ())?),
    )
}

/// An error unless column `i` is a time as subcheck writes one: equal times are compared as text.
fn own_time(r: &Row, i: usize) -> anyhow::Result<()> {
    let text: String = r.get(i)?;
    anyhow::ensure!(time(r, i)?.to_string() == text, "{text:?} is no time");
    Ok(())
}

/// An error unless `path` is one [`super::absolute`] makes.
fn own_path(path: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        path.starts_with('/') && !path.split('/').any(|part| part == "." || part == ".."),
        "{path:?} is no absolute path"
    );
    Ok(())
}

/// Where a file's records go.
struct Place {
    to: String,
    /// The file's size and time, when it can be read here.
    stamp: Option<(u64, Timestamp)>,
    checked: bool,
}

impl Place {
    /// Whether the file here is the one of `size` changed at `mtime`; `None` when it cannot be read.
    fn is(&self, size: u64, mtime: Timestamp) -> Option<bool> {
        self.stamp
            .map(|(now, at)| now == size && same_time(at, mtime))
    }

    /// The time to record for a check made of a file of `size` changed at `mtime`: the file's own,
    /// when it is that file, so that a check a browser made reads as fresh.
    fn time(&self, size: u64, mtime: Timestamp) -> Timestamp {
        match self.stamp {
            Some((_, at)) if self.is(size, mtime) == Some(true) => at,
            _ => mtime,
        }
    }
}

fn checked_files(conn: &Connection) -> rusqlite::Result<Vec<(Known, Timestamp)>> {
    // SQLite takes the bare columns from the row that has the MAX. A time's text sorts as the time
    // does once it has no Z, which would sort after a fraction.
    let mut stmt = conn.prepare(
        "SELECT path, size, mtime,
                MAX((replaced_by IS NULL AND error IS NULL) || rtrim(at, 'Z'))
         FROM checks WHERE size > 0 GROUP BY path ORDER BY path",
    )?;
    stmt.query_map([], |r| {
        let known = Known {
            path: r.get(0)?,
            size: r.get(1)?,
        };
        Ok((known, time(r, 2)?))
    })?
    .collect()
}

/// Every column of each row `sql` gives.
fn rows(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Vec<Value>>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let columns = stmt.column_count();
    stmt.query_map(params, |r| (0..columns).map(|i| r.get(i)).collect())?
        .collect()
}

/// Insert a row of `values` into `table`'s `columns`.
fn insert(tx: &Transaction, table: &str, columns: &str, values: &[Value]) -> rusqlite::Result<i64> {
    let marks = vec!["?"; values.len()].join(", ");
    tx.prepare_cached(&format!("INSERT INTO {table}({columns}) VALUES ({marks})"))?
        .execute(params_from_iter(values))?;
    Ok(tx.last_insert_rowid())
}

/// Each scan of `from` that names a file placed here, with the files it names and the calls it
/// made: the scan it is here, a new one or the one that came or went before. Returns each one's ID
/// here by its ID there.
fn import_scans(
    tx: &Transaction,
    from: &Connection,
    places: &HashMap<String, Place>,
) -> anyhow::Result<HashMap<i64, i64>> {
    const COLUMNS: &str =
        "name, started, backend, langs, prompt_version, version, command, asr_backend";
    let mut scans = HashMap::new();
    let mut ids = from.prepare("SELECT id, name, started FROM scans ORDER BY id")?;
    let ids = ids
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (there, name, started) in ids {
        let mut named =
            from.prepare_cached("SELECT path FROM scan_files WHERE scan = ?1 ORDER BY rowid")?;
        let files: Vec<&str> = named
            .query_map([there], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .iter()
            .filter_map(|path| places.get(path).map(|p| p.to.as_str()))
            .collect();
        if files.is_empty() {
            continue;
        }
        let known: Option<i64> = tx
            .query_row(
                "SELECT id FROM scans WHERE started = ?1
                   AND (name = ?2 OR name GLOB ?2 || '-*' OR ?2 GLOB name || '-*')",
                params![started, name],
                |r| r.get(0),
            )
            .optional()?;
        let mut row = rows(
            from,
            &format!("SELECT {COLUMNS} FROM scans WHERE id = ?1"),
            [there],
        )?
        .remove(0);
        // Shown, and never run: see `llm::imported`.
        for i in [2, 5, 7] {
            if let Value::Text(label) = &mut row[i] {
                *label = llm::imported(label);
            }
        }
        let here = if let Some(id) = known {
            // ASR can have been added to the run since it came in.
            tx.prepare_cached(
                "UPDATE scans SET asr_backend = ?1 WHERE id = ?2 AND asr_backend IS NULL",
            )?
            .execute(params![row[7], id])?;
            id
        } else {
            // Two computers can start a scan in the same second.
            let mut n = 1;
            let mut free = name.clone();
            while tx
                .prepare_cached("SELECT 1 FROM scans WHERE name = ?1")?
                .exists([&free])?
            {
                n += 1;
                free = format!("{name}-{n}");
            }
            row[0] = Value::Text(free);
            insert(tx, "scans", COLUMNS, &row)?
        };
        for file in files {
            tx.prepare_cached(
                "INSERT INTO scan_files(scan, path) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            )?
            .execute(params![here, file])?;
        }
        import_usage(tx, from, places, there, here)?;
        scans.insert(there, here);
    }
    Ok(scans)
}

/// The calls scan `there` made that scan `here` does not have. A call has nothing to tell it by but
/// what it says, so of calls alike, as many are added as there are more of there.
fn import_usage(
    tx: &Transaction,
    from: &Connection,
    places: &HashMap<String, Place>,
    there: i64,
    here: i64,
) -> rusqlite::Result<()> {
    let sql = format!("SELECT path, {USAGE_VALUES} FROM usage WHERE scan = ?1 ORDER BY id");
    let mut had = rows(tx, &sql, [here])?;
    for mut call in rows(from, &sql, [there])? {
        let Value::Text(path) = &call[0] else {
            continue;
        };
        let Some(place) = places.get(path) else {
            continue;
        };
        call[0] = Value::Text(place.to.clone());
        if let Some(i) = had.iter().position(|c| *c == call) {
            had.swap_remove(i);
            continue;
        }
        call.insert(0, Value::Integer(here));
        insert(tx, "usage", &format!("scan, path, {USAGE_VALUES}"), &call)?;
    }
    Ok(())
}

/// A check of `from`'s, as far as the import goes by it.
struct Incoming {
    id: i64,
    scan: i64,
    path: String,
    kind: String,
    size: u64,
    mtime: Timestamp,
    backend: String,
    failed: bool,
    at: String,
    replaced_by: Option<i64>,
}

/// One file's checks of one kind, as they were here and as they came in.
struct Came {
    /// The check that was current here, and what was decided on it before what came in.
    was: Option<i64>,
    ours: Acts,
    /// The checks current there, each by its ID here and its ID there.
    current: Vec<(i64, i64)>,
    /// Whether there is a check or a decision that was not here.
    new: bool,
}

impl Came {
    /// Nothing yet of `path`'s checks of `kind`.
    fn before(tx: &Transaction, path: &str, kind: &str) -> rusqlite::Result<Came> {
        let was: Option<i64> = tx
            .prepare_cached(
                "SELECT id FROM checks
                 WHERE path = ?1 AND kind = ?2 AND replaced_by IS NULL AND error IS NULL",
            )?
            .query_row([path, kind], |r| r.get(0))
            .optional()?;
        let ours = was.map(|id| acts_on(tx, id, path)).transpose()?;
        Ok(Came {
            was,
            ours: ours.unwrap_or_default(),
            current: Vec::new(),
            new: false,
        })
    }
}

fn import_checks(
    tx: &Transaction,
    from: &Connection,
    places: &HashMap<String, Place>,
    scans: &HashMap<i64, i64>,
    done: &mut Imported,
) -> anyhow::Result<()> {
    let mut checks = from.prepare(
        "SELECT id, scan, path, kind, size, mtime, backend, error IS NOT NULL, at, replaced_by
         FROM checks ORDER BY id",
    )?;
    let checks = checks
        .query_map([], |r| {
            Ok(Incoming {
                id: r.get(0)?,
                scan: r.get(1)?,
                path: r.get(2)?,
                kind: r.get(3)?,
                size: r.get(4)?,
                mtime: time(r, 5)?,
                backend: r.get(6)?,
                failed: r.get(7)?,
                at: r.get(8)?,
                replaced_by: r.get(9)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut came: BTreeMap<(&str, &str), Came> = BTreeMap::new();
    // Each check's ID here by its ID there, and those that are new here.
    let mut ids: HashMap<i64, i64> = HashMap::new();
    let mut added: Vec<&Incoming> = Vec::new();
    let mut decided: HashSet<i64> = HashSet::new();
    let mut failed = Vec::new();
    for c in &checks {
        let (Some(place), Some(&scan)) = (places.get(&c.path), scans.get(&c.scan)) else {
            continue;
        };
        let known: Option<Same> = tx
            .prepare_cached(
                "SELECT id, size, mtime FROM checks
                 WHERE path = ?1 AND kind = ?2 AND at = ?3 AND backend = ?4
                   AND (error IS NOT NULL) = ?5",
            )?
            .query_row(params![place.to, c.kind, c.at, c.backend, c.failed], |r| {
                Ok(Same {
                    id: r.get(0)?,
                    size: r.get(1)?,
                    mtime: r.get(2)?,
                })
            })
            .optional()?;
        if c.failed {
            if known.is_none() {
                failed.push((c, place, scan));
            }
            continue;
        }
        let entry = match came.entry((&place.to, &c.kind)) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(Came::before(tx, &place.to, &c.kind)?),
        };
        let here = if let Some(here) = known {
            let many = decided.len();
            merge_check(tx, from, c, place, &here, &mut decided)?;
            entry.new |= decided.len() > many;
            here.id
        } else {
            entry.new = true;
            let here = insert_new(tx, from, c, place, scan)?;
            done.findings += copy_findings(tx, from, c, here, place)?;
            added.push(c);
            here
        };
        ids.insert(c.id, here);
        if c.replaced_by.is_none() {
            entry.current.push((here, c.id));
        }
    }
    // What replaced each there replaced it here: a line whose layout was approved is known by the
    // check that came right after ([`layout_replacements`](super::view::layout_replacements)).
    for c in added {
        if let Some(next) = c.replaced_by.and_then(|next| ids.get(&next)) {
            tx.prepare_cached("UPDATE checks SET replaced_by = ?1 WHERE id = ?2")?
                .execute(params![next, ids[&c.id]])?;
        }
    }
    for ((path, kind), came) in came {
        settle(tx, from, path, kind, came, &mut decided)?;
    }
    // Once it is known which check of the file each came beside.
    for (c, place, scan) in failed {
        if counts_against_ours(tx, c, place)? {
            insert_new(tx, from, c, place, scan)?;
        }
    }
    let mut is_current = tx.prepare(
        r#"SELECT EXISTS (SELECT 1 FROM findings f JOIN checks c ON c.id = f."check"
                          WHERE f.id = ?1 AND c.replaced_by IS NULL)"#,
    )?;
    for finding in decided {
        done.decided += usize::from(is_current.query_row([finding], |r| r.get::<_, bool>(0))?);
    }
    Ok(())
}

/// How near the file here is to one of `size` changed at `mtime`: 2 for that very file, 1 for one
/// of its size, as a copy that did not keep the time is, 0 for another or none.
fn nearness(stamp: Option<(u64, Timestamp)>, size: u64, mtime: Timestamp) -> u8 {
    match stamp {
        Some((now, at)) if now == size => 1 + u8::from(same_time(at, mtime)),
        _ => 0,
    }
}

/// Whether failed attempt `c` is news of the file here: made since every check of its kind, and of
/// a file no further from the one here than the current check's. One made of a copy that changed
/// elsewhere would have a good check of this file made again.
fn counts_against_ours(tx: &Transaction, c: &Incoming, place: &Place) -> anyhow::Result<bool> {
    let newest: bool = tx
        .prepare_cached(
            "SELECT NOT EXISTS (SELECT 1 FROM checks WHERE path = ?1 AND kind = ?2
                                AND rtrim(at, 'Z') >= rtrim(?3, 'Z'))",
        )?
        .query_row(params![place.to, c.kind, c.at], |r| r.get(0))?;
    let current: Option<(u64, Timestamp)> = tx
        .prepare_cached(
            "SELECT size, mtime FROM checks
             WHERE path = ?1 AND kind = ?2 AND replaced_by IS NULL AND error IS NULL",
        )?
        .query_row(params![place.to, c.kind], |r| Ok((r.get(0)?, time(r, 1)?)))
        .optional()?;
    let near = |(size, mtime)| nearness(place.stamp, size, mtime);
    Ok(newest && current.is_none_or(|current| near((c.size, c.mtime)) >= near(current)))
}

/// Check `c` as a row of its own under `scan`, and its ID. One that did not fail is marked as
/// replaced, by itself, until [`settle`] says which of its kind is current: the index lets only one
/// be.
fn insert_new(
    tx: &Transaction,
    from: &Connection,
    c: &Incoming,
    place: &Place,
    scan: i64,
) -> anyhow::Result<i64> {
    let mut row = rows(
        from,
        &format!("SELECT {CHECK_COLUMNS} FROM checks WHERE id = ?1"),
        [c.id],
    )?
    .remove(0);
    row[1] = Value::Text(place.time(c.size, c.mtime).to_string());
    let id: i64 = tx.query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM checks", [], |r| {
        r.get(0)
    })?;
    let mut values = vec![
        Value::Integer(id),
        Value::Integer(scan),
        Value::Text(place.to.clone()),
        Value::Text(c.kind.clone()),
        if c.failed {
            Value::Null
        } else {
            Value::Integer(id)
        },
    ];
    values.extend(row);
    insert(
        tx,
        "checks",
        &format!("id, scan, path, kind, replaced_by, {CHECK_COLUMNS}"),
        &values,
    )?;
    Ok(id)
}

/// The findings of check `c`, with every decision they have, and their applied marks where the
/// file here has the fixes ([`Place::is`]), under check `here`. How many.
fn copy_findings(
    tx: &Transaction,
    from: &Connection,
    c: &Incoming,
    here: i64,
    place: &Place,
) -> rusqlite::Result<usize> {
    let findings = rows(
        from,
        &format!(r#"SELECT id, {FINDING_VALUES} FROM findings WHERE "check" = ?1 ORDER BY id"#),
        [c.id],
    )?;
    let many = findings.len();
    for mut row in findings {
        let old = row.remove(0);
        row.splice(0..0, [Value::Integer(here), Value::Text(place.to.clone())]);
        let new = insert(
            tx,
            "findings",
            &format!(r#""check", path, {FINDING_VALUES}"#),
            &row,
        )?;
        for mut decision in decisions_of(from, &old)? {
            decision[0] = Value::Integer(new);
            insert(tx, "decisions", DECISION_COLUMNS, &decision)?;
        }
        if place.is(c.size, c.mtime) != Some(false) {
            copy_applied(tx, from, &old, new)?;
        }
    }
    Ok(many)
}

const DECISION_COLUMNS: &str = "finding, state, edited, at, ass_layout, retime_skipped";

fn decisions_of(conn: &Connection, finding: &Value) -> rusqlite::Result<Vec<Vec<Value>>> {
    rows(
        conn,
        &format!("SELECT {DECISION_COLUMNS} FROM decisions WHERE finding = ?1 ORDER BY id"),
        [finding],
    )
}

/// The latest decision on `finding`, as one on finding `on`.
fn last_decision(
    conn: &Connection,
    finding: &Value,
    on: i64,
) -> rusqlite::Result<Option<Decision>> {
    let last = conn
        .prepare_cached(&format!(
            "SELECT {DECISION_COLUMNS} FROM decisions WHERE finding = ?1 ORDER BY id DESC LIMIT 1"
        ))?
        .query_row([finding], |r| decision_row(r, 0))
        .optional()?;
    Ok(last.map(|d| Decision {
        finding: on.cast_unsigned(),
        ..d
    }))
}

fn is_applied(conn: &Connection, finding: i64) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT 1 FROM applied WHERE finding = ?1")?
        .exists([finding])
}

/// The applied marks of finding `old` that finding `new` does not have. Whether there were any.
fn copy_applied(
    tx: &Transaction,
    from: &Connection,
    old: &Value,
    new: i64,
) -> rusqlite::Result<bool> {
    let mut any = false;
    for mark in rows(from, "SELECT at FROM applied WHERE finding = ?1", [old])? {
        any |= tx
            .prepare_cached(
                "INSERT INTO applied(finding, at) SELECT ?1, ?2
                 WHERE NOT EXISTS (SELECT 1 FROM applied WHERE finding = ?1 AND at = ?2)",
            )?
            .execute(params![new, mark[0]])?
            > 0;
    }
    Ok(any)
}

/// Of two acts on one finding, the one that counts: the later, taking a decision back being an act
/// too. Of two made at one time, which nothing puts in order, the one that approves less; and two
/// that both accept, but not the same thing, approve neither.
fn counting(a: &Decision, b: &Decision) -> Decision {
    let approves = |d: &Decision| match d.state {
        State::Pending => 0,
        State::Rejected => 1,
        State::Accepted => 2,
    };
    let less = approves(a).cmp(&approves(b));
    match a.at.cmp(&b.at).then(less.reverse()) {
        std::cmp::Ordering::Greater => a.clone(),
        std::cmp::Ordering::Less => b.clone(),
        std::cmp::Ordering::Equal => {
            let same = Decision {
                finding: a.finding,
                ..b.clone()
            } == *a;
            if same || a.state != State::Accepted {
                a.clone()
            } else {
                undecided(a.finding, a.at)
            }
        }
    }
}

/// `d` with the cues `skipped`, where that is settled.
fn skipping(d: Decision, skipped: Option<&Vec<usize>>) -> Decision {
    match skipped {
        Some(cues) => Decision {
            retime_skipped: cues.clone(),
            ..d
        },
        None => d,
    }
}

/// Finding `finding` taken back to undecided at `at`.
fn undecided(finding: u64, at: Timestamp) -> Decision {
    Decision {
        finding,
        state: State::Pending,
        edited: None,
        layout: None,
        retime_skipped: Vec::new(),
        at,
    }
}

/// Whether `d` says anything a new check's finding could take, as `write::carry` has it.
fn says_something(d: &Decision) -> bool {
    d.state != State::Pending || !d.retime_skipped.is_empty()
}

/// A check that is here already.
struct Same {
    id: i64,
    size: u64,
    mtime: String,
}

/// Check `c`, which is check `here`: its findings are the same ones, in the same order, and take the
/// decision made there where that is the one that counts. Each finding that took one goes in
/// `decided`.
///
/// Which cues an applied retime skipped says what is in the file, so both sides' decisions take
/// those of the side that applied it: here, or else there.
fn merge_check(
    tx: &Transaction,
    from: &Connection,
    c: &Incoming,
    place: &Place,
    here: &Same,
    decided: &mut HashSet<i64>,
) -> anyhow::Result<()> {
    let findings =
        format!(r#"SELECT id, {FINDING_VALUES} FROM findings WHERE "check" = ?1 ORDER BY id"#);
    let (theirs, ours) = (
        rows(from, &findings, [c.id])?,
        rows(tx, &findings, [here.id])?,
    );
    // A decision is on what a finding says: a check that says something else is not this one,
    // whatever its time.
    if theirs.len() != ours.len() || theirs.iter().zip(&ours).any(|(a, b)| a[1..] != b[1..]) {
        return Ok(());
    }
    let is_theirs = place.is(c.size, c.mtime);
    let mut applied = false;
    for (old, new) in theirs.iter().zip(&ours) {
        let (old, Value::Integer(new)) = (&old[0], &new[0]) else {
            continue;
        };
        let had = is_applied(tx, *new)?;
        let has = is_theirs != Some(false) && copy_applied(tx, from, old, *new)?;
        applied |= has;
        let Some(theirs) = last_decision(from, old, *new)? else {
            continue;
        };
        let ours = last_decision(tx, &Value::Integer(*new), *new)?;
        let skipped = if had {
            Some(
                ours.as_ref()
                    .map_or_else(Vec::new, |d| d.retime_skipped.clone()),
            )
        } else {
            has.then(|| theirs.retime_skipped.clone())
        };
        let theirs = skipping(theirs, skipped.as_ref());
        let counts = match ours.clone() {
            Some(ours) => counting(&skipping(ours, skipped.as_ref()), &theirs),
            None => theirs,
        };
        let counts = skipping(counts, skipped.as_ref());
        if ours.as_ref() == Some(&counts) {
            continue;
        }
        insert_decision(tx, &counts)?;
        decided.insert(*new);
    }
    // Apply moves a check to the file it swapped in. One applied there is of that file, unless the
    // file here says otherwise, or an apply here has swapped it since it was looked at.
    let mtime = place.time(c.size, c.mtime).to_string();
    if is_theirs.unwrap_or(applied)
        && (here.size, &here.mtime) != (c.size, &mtime)
        && scan::file_stamp(Path::new(&place.to)).ok() == place.stamp
    {
        tx.execute(
            "UPDATE checks SET size = ?1, mtime = ?2 WHERE id = ?3",
            params![c.size, mtime, here.id],
        )?;
    }
    Ok(())
}

/// Says which of `path`'s checks of `kind` is current, now that `came` has: the one that was here or
/// one that was there, whichever is nearer to the file here ([`nearness`]), and of two as near, the
/// later. With no file to read, the one that was here says what it is: the file may be on a drive
/// that is away. The others are replaced by it. Its findings then take what was decided on the same
/// finding elsewhere ([`settle_decisions`]).
fn settle(
    tx: &Transaction,
    from: &Connection,
    path: &str,
    kind: &str,
    came: Came,
    decided: &mut HashSet<i64>,
) -> anyhow::Result<()> {
    let was = came.was;
    if !came.new && came.current.iter().all(|(id, _)| Some(*id) == was) {
        return Ok(());
    }
    let mut sides: Vec<i64> = came.current.iter().map(|(id, _)| *id).chain(was).collect();
    if sides.is_empty() {
        // No subcheck leaves a file's checks without a current one.
        sides = tx
            .prepare("SELECT id FROM checks WHERE path = ?1 AND kind = ?2 AND error IS NULL")?
            .query_map([path, kind], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
    }
    // Read again under the lock: an apply that swapped the file since it was first read has moved the
    // check here to the new one, which would look like a check of another.
    let mut stamp = scan::file_stamp(Path::new(path)).ok();
    if stamp.is_none() {
        stamp = tx
            .prepare_cached("SELECT size, mtime FROM checks WHERE id = ?1")?
            .query_row([was], |r| Ok((r.get(0)?, time(r, 1)?)))
            .optional()?;
    }
    let mut best: Option<(u8, Timestamp, i64)> = None;
    for id in sides {
        let this = tx
            .prepare_cached("SELECT size, mtime, at FROM checks WHERE id = ?1")?
            .query_row([id], |r| {
                let near = nearness(stamp, r.get(0)?, time(r, 1)?);
                Ok((near, time(r, 2)?, id))
            })?;
        best = best.max(Some(this));
    }
    let Some((_, _, current)) = best else {
        return Ok(());
    };
    // The one that was current first: the index lets only one be at a time. One from there that
    // was replaced here keeps what replaced it, and one with nothing to say of that has itself.
    let mut replace = tx.prepare_cached(
        "UPDATE checks SET replaced_by = ?1
         WHERE id != ?1 AND (id = ?2 OR (path = ?3 AND kind = ?4 AND replaced_by = id))",
    )?;
    replace.execute(params![current, was, path, kind])?;
    tx.prepare_cached("UPDATE checks SET replaced_by = NULL WHERE id = ?1")?
        .execute([current])?;
    // Each side's from its own records: on a check it had since replaced, what it had decided no
    // longer stood, and the findings here now have the other side's decisions too.
    let mut stand: Vec<(i64, Acts)> = was.map(|id| (id, came.ours)).into_iter().collect();
    for (here, there) in came.current {
        stand.push((here, acts_on(from, there, path)?));
    }
    stand.retain(|(id, _)| *id != current);
    settle_decisions(tx, path, kind, current, &stand, decided)?;
    Ok(())
}

/// What was decided on one check's findings: by the finding it is, and for a line whose layout was
/// approved, by the line, since that approval goes to no other check.
#[derive(Default)]
struct Acts {
    plain: HashMap<CarryKey, Decision>,
    layouts: HashMap<(String, String), Timestamp>,
}

impl Acts {
    fn add(&mut self, f: Finding, d: Decision) {
        if d.layout.is_some() && d.state != State::Pending {
            let since = self.layouts.entry((f.style, f.original)).or_insert(d.at);
            *since = d.at.max(*since);
            return;
        }
        // Of two findings alike in one check, a decision beats none, as a scan has it.
        self.plain
            .entry(f.carry_key())
            .and_modify(|had| {
                *had = match (says_something(had), says_something(&d)) {
                    (true, false) => had.clone(),
                    (false, true) => d.clone(),
                    _ => counting(had, &d),
                }
            })
            .or_insert(d);
    }
}

/// What `conn` has decided on the findings of its check `check`, those of `path` here.
fn acts_on(conn: &Connection, check: i64, path: &str) -> rusqlite::Result<Acts> {
    let mut stmt = conn.prepare_cached(&format!(
        r#"SELECT {FINDING_COLUMNS}, d.finding, d.state, d.edited, d.at, d.ass_layout,
                  d.retime_skipped
           FROM findings f
           JOIN decisions d ON d.id = (SELECT MAX(id) FROM decisions WHERE finding = f.id)
           WHERE f."check" = ?1 ORDER BY f.id"#
    ))?;
    let mut acts = Acts::default();
    let mut rows = stmt.query([check])?;
    while let Some(r) = rows.next()? {
        let f = Finding {
            file: path.to_string(),
            ..finding(r)?
        };
        acts.add(f, decision_row(r, 12)?);
    }
    Ok(acts)
}

/// The findings of `path`'s check `current` take the decision that counts of those on the same
/// finding: its own, and those that `stand`, which are what each side had decided on the check it
/// had as current, by that check's ID here. A decision in an older check, that a side no longer had,
/// brings nothing back; but one made since that does not accept, or a layout approved since, takes
/// an acceptance away. An applied fix keeps its skipped cues, as in [`merge_check`]. What else
/// carries is as `write::carry` has it.
fn settle_decisions(
    tx: &Transaction,
    path: &str,
    kind: &str,
    current: i64,
    stand: &[(i64, Acts)],
    decided: &mut HashSet<i64>,
) -> anyhow::Result<()> {
    let mut stmt = tx.prepare_cached(&format!(
        r#"SELECT {FINDING_COLUMNS}, c.id, d.finding, d.state, d.edited, d.at, d.ass_layout,
                  d.retime_skipped, EXISTS (SELECT 1 FROM applied WHERE finding = f.id)
           FROM checks c JOIN findings f ON f."check" = c.id
           LEFT JOIN decisions d ON d.id = (SELECT MAX(id) FROM decisions WHERE finding = f.id)
           WHERE c.path = ?1 AND c.kind = ?2 AND c.error IS NULL
             AND (c.id = ?3 OR d.id IS NOT NULL)
           ORDER BY f.id"#
    ))?;
    let mut findings = Vec::new();
    let mut others: BTreeMap<i64, Acts> = BTreeMap::new();
    let mut rows = stmt.query(params![path, kind, current])?;
    while let Some(r) = rows.next()? {
        let f = finding(r)?;
        let check: i64 = r.get(12)?;
        let last = match r.get::<_, Option<i64>>(13)? {
            Some(_) => Some(decision_row(r, 13)?),
            None => None,
        };
        if check == current {
            findings.push((f, last, r.get::<_, bool>(19)?));
        } else if let Some(d) = last {
            others.entry(check).or_default().add(f, d);
        }
    }
    for (f, own, applied) in findings {
        let key = f.carry_key();
        let line = (f.style, f.original);
        let skipped = applied.then(|| {
            own.as_ref()
                .map_or_else(Vec::new, |d| d.retime_skipped.clone())
        });
        let on_it = |acts: &Acts| {
            let d = acts.plain.get(&key)?.clone();
            let d = Decision { finding: f.id, ..d };
            Some(skipping(d, skipped.as_ref()))
        };
        let mut stands = own.clone();
        for (check, acts) in stand {
            // A finding beside an approved layout of its line does not carry, whichever came last.
            let beside = |acts: &Acts| acts.layouts.contains_key(&line);
            if !beside(acts) && !others.get(check).is_some_and(beside) {
                stands = later(stands, on_it(acts).as_ref());
            }
        }
        let Some(stands) = stands else { continue };
        let mut against: Option<Decision> = None;
        for acts in others.values() {
            let plain = on_it(acts).filter(|d| d.state != State::Accepted);
            against = later(against, plain.as_ref());
            let layout = acts.layouts.get(&line).map(|at| undecided(f.id, *at));
            against = later(against, layout.as_ref());
        }
        let counts = against.map_or_else(|| stands.clone(), |d| counting(&stands, &d));
        let counts = skipping(counts, skipped.as_ref());
        if own.as_ref() == Some(&counts) || (own.is_none() && !says_something(&counts)) {
            continue;
        }
        insert_decision(tx, &counts)?;
        decided.insert(f.id.cast_signed());
    }
    Ok(())
}

/// The act that counts of `a` and `b`, where there are any.
fn later(a: Option<Decision>, b: Option<&Decision>) -> Option<Decision> {
    match (a, b) {
        (Some(a), Some(b)) => Some(counting(&a, b)),
        (a, b) => a.or_else(|| b.cloned()),
    }
}

#[cfg(test)]
mod tests {
    mod orders;

    use super::super::write::tests::{attempt, decision, header, store, track, typo};
    use super::super::{Applied, CheckedWith, State};
    use super::*;
    use crate::store::{Attempt, Made};

    const A: &str = "/videos/Show/E01.mkv";
    const FIRST: &str = "2026-10-17T10:00:00Z";
    const LATER: &str = "2026-10-18T10:00:00Z";

    fn when(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    /// A run of `path` that finds `Teh cat` and `a dgo`, and the findings' IDs.
    fn scanned(store: &mut Store, path: &str, started: &str) -> Vec<u64> {
        let scan = store
            .begin_scan(&header(started), &[PathBuf::from(path)])
            .unwrap();
        let tracks = [track("[eng]")];
        let made = Made {
            with: CheckedWith::new("claude", &["eng".to_string()], 1),
            lines: 2,
            findings: vec![
                typo(path, "Teh cat", "The cat"),
                typo(path, "a dgo", "a dog"),
            ],
        };
        let saved = store
            .save(&attempt(scan.id, path, &tracks, started), vec![made])
            .unwrap();
        saved.findings.iter().map(|f| f.id).collect()
    }

    fn decide(store: &mut Store, finding: u64, state: State, at: &str) {
        let decision = Decision {
            at: when(at),
            ..decision(finding, state, None)
        };
        store.decide(&[decision]).unwrap();
    }

    /// Each current finding of `path`: what it reads, and its decision.
    fn states(store: &Store, path: &str) -> Vec<(String, Option<String>)> {
        let mut stmt = store
            .conn
            .prepare(
                r#"SELECT f.original, (SELECT state FROM decisions WHERE finding = f.id
                                       ORDER BY id DESC LIMIT 1)
                   FROM checks c JOIN findings f ON f."check" = c.id
                   WHERE c.path = ?1 AND c.replaced_by IS NULL AND c.error IS NULL
                   ORDER BY f.id"#,
            )
            .unwrap();
        stmt.query_map([path], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn rows_of(store: &Store) -> Vec<i64> {
        [
            "scans",
            "scan_files",
            "checks",
            "findings",
            "decisions",
            "applied",
            "usage",
        ]
        .iter()
        .map(|t| {
            store
                .conn
                .query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
                .unwrap()
        })
        .collect()
    }

    fn keep(into: &mut Store, from: &Store) -> Imported {
        into.import(from, &[], Missing::Keep).unwrap()
    }

    #[test]
    fn an_import_brings_a_run_with_its_decisions_and_the_same_one_again_changes_nothing() {
        let ((_a, mut from), (_b, mut into)) = (store(), store());
        let ids = scanned(&mut from, A, FIRST);
        decide(&mut from, ids[0], State::Accepted, LATER);
        from.mark_applied(
            &[Applied {
                finding: ids[0],
                at: when(LATER),
            }],
            None,
        )
        .unwrap();
        let took = keep(&mut into, &from);
        assert_eq!((took.files, took.findings, took.decided), (1, 2, 0));
        let want = vec![
            ("Teh cat".to_string(), Some("accepted".into())),
            ("a dgo".to_string(), None),
        ];
        assert_eq!(states(&into, A), want);
        let once = rows_of(&into);
        assert_eq!(once, rows_of(&from));

        let again = keep(&mut into, &from);
        assert_eq!((again.findings, again.decided), (0, 0));
        assert_eq!(rows_of(&into), once);
        // And back to where it came from.
        keep(&mut from, &into);
        assert_eq!(rows_of(&from), once);
    }

    #[test]
    fn of_two_decisions_on_a_finding_the_later_counts_whichever_side_made_it() {
        let ((_a, mut one), (_b, mut other)) = (store(), store());
        let ids = scanned(&mut one, A, FIRST);
        keep(&mut other, &one);
        let theirs: Vec<u64> = scanned_ids(&other);
        decide(&mut one, ids[0], State::Rejected, "2026-10-18T10:00:00Z");
        decide(&mut one, ids[1], State::Accepted, "2026-10-18T12:00:00Z");
        decide(
            &mut other,
            theirs[0],
            State::Accepted,
            "2026-10-18T11:00:00Z",
        );
        decide(
            &mut other,
            theirs[1],
            State::Rejected,
            "2026-10-18T11:00:00Z",
        );

        let took = keep(&mut one, &other);
        assert_eq!(took.decided, 1);
        keep(&mut other, &one);
        for store in [&one, &other] {
            let got = states(store, A);
            assert_eq!(got[0].1, Some("accepted".into()));
            assert_eq!(got[1].1, Some("accepted".into()));
        }
    }

    fn scanned_ids(store: &Store) -> Vec<u64> {
        let mut stmt = store
            .conn
            .prepare("SELECT id FROM findings ORDER BY id")
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn a_later_check_is_current_and_takes_the_decisions_made_on_the_other_sides() {
        let ((_a, mut old), (_b, mut new)) = (store(), store());
        let ids = scanned(&mut old, A, FIRST);
        decide(&mut old, ids[0], State::Accepted, FIRST);
        scanned(&mut new, A, LATER);

        // The older check comes in behind the newer one, and its decision goes on to that.
        let took = keep(&mut new, &old);
        assert_eq!((took.findings, took.decided), (2, 1));
        assert_eq!(states(&new, A)[0].1, Some("accepted".into()));
        // The newer one comes in over the older.
        keep(&mut old, &new);
        assert_eq!(states(&old, A), states(&new, A));
        let current: i64 = old
            .conn
            .query_row(
                "SELECT COUNT(*) FROM checks WHERE replaced_by IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(current, 1);
        assert!(
            old.conn
                .prepare("PRAGMA foreign_key_check")
                .unwrap()
                .query([])
                .unwrap()
                .next()
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_decision_on_a_check_replaced_here_goes_on_to_the_one_that_took_its_place() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        scanned(&mut here, A, FIRST);
        keep(&mut there, &here);
        let theirs = scanned_ids(&there);
        decide(
            &mut there,
            theirs[1],
            State::Rejected,
            "2026-10-17T12:00:00Z",
        );
        scanned(&mut here, A, LATER);
        assert_eq!(keep(&mut here, &there).decided, 1);
        assert_eq!(states(&here, A)[1].1, Some("rejected".into()));
    }

    #[test]
    fn a_files_records_go_to_the_path_it_has_here_and_read_as_fresh() {
        let ((_a, mut from), (dir, mut into)) = (store(), store());
        let file = dir.path().join("Show/E01.mkv");
        std::fs::create_dir(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "0123456789").unwrap();
        let real = when("2026-10-17T10:00:00.000400Z");
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(
                std::time::UNIX_EPOCH + real.duration_since(Timestamp::UNIX_EPOCH).unsigned_abs(),
            )
            .unwrap();
        // As a browser names a file: under the folder that was opened.
        scanned(&mut from, "/Show/E01.mkv", FIRST);
        scanned(&mut from, "/Show/E02.mkv", LATER);
        let took = into
            .import(&from, &[dir.path().to_path_buf()], Missing::LeaveOut)
            .unwrap();
        let here = file.to_string_lossy().into_owned();
        assert_eq!(took.moved, [("/Show/E01.mkv".to_string(), here.clone())]);
        assert_eq!(
            took.left_out,
            [("/Show/E02.mkv".to_string(), LeftOut::NotHere)]
        );
        assert_eq!(took.files, 1);
        assert_eq!(states(&into, &here).len(), 2);
        let with = CheckedWith::new("claude", &["eng".to_string()], 1);
        assert!(into.is_fresh(&here, 10, real, &with).unwrap());
        // The one scan that named no file here is left out with it.
        assert_eq!(into.scans_newest_first().unwrap().len(), 1);
    }

    #[test]
    fn a_cleared_database_has_nothing_and_takes_an_import() {
        let (_a, mut store) = store();
        let ids = scanned(&mut store, A, FIRST);
        scanned(&mut store, A, LATER);
        decide(&mut store, ids[0], State::Accepted, LATER);
        let copy = Store::from_bytes(store.to_bytes().unwrap()).unwrap();
        store.clear().unwrap();
        assert_eq!(rows_of(&store), [0; 7]);
        keep(&mut store, &copy);
        assert_eq!(rows_of(&store), rows_of(&copy));
    }

    #[test]
    fn a_database_goes_over_as_bytes_even_a_live_one() {
        let ((dir, mut from), (_b, mut into)) = (store(), store());
        scanned(&mut from, A, FIRST);
        let copy = Store::from_bytes(from.to_bytes().unwrap()).unwrap();
        assert_eq!(rows_of(&copy), rows_of(&from));
        // The live file, which is in WAL mode, once it has all its pages.
        from.conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        let live = std::fs::read(dir.path().join("subcheck.db")).unwrap();
        assert_eq!(live[18], 2);
        assert_eq!(
            keep(&mut into, &Store::from_bytes(live).unwrap()).findings,
            2
        );

        assert!(Store::from_bytes(b"no database".to_vec()).is_err());
        let mut other = Connection::open_in_memory().unwrap();
        other.execute_batch("CREATE TABLE t(x)").unwrap();
        let other = other.serialize("main").unwrap().to_vec();
        let error = Store::from_bytes(other).err().unwrap().to_string();
        assert_eq!(error, "not a subcheck database");
    }

    #[test]
    fn a_failed_attempt_still_counts_against_an_older_check_an_import_brings() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        let with = CheckedWith::new("claude", &["eng".to_string()], 1);
        let fresh = |store: &Store| {
            let a = attempt(0, A, &[], FIRST);
            store.is_fresh(A, a.size, a.mtime, &with).unwrap()
        };
        scanned(&mut there, A, FIRST);
        assert!(fresh(&there));
        let scan = here
            .begin_scan(&header(LATER), &[PathBuf::from(A)])
            .unwrap();
        here.fail(
            &attempt(scan.id, A, &[], LATER),
            &[(with.clone(), 2)],
            "HTTP 400",
        )
        .unwrap();
        // The check comes in with a higher ID than the failure it was made before.
        keep(&mut here, &there);
        assert!(!fresh(&here));
        // And the failure goes back over the check with its own.
        keep(&mut there, &here);
        assert!(!fresh(&there));
        let once = rows_of(&here);
        keep(&mut here, &there);
        assert_eq!(rows_of(&here), once);
    }

    #[test]
    fn a_database_from_before_the_indexes_or_from_a_later_subcheck_is_taken_or_refused() {
        let (_a, mut from) = store();
        scanned(&mut from, A, FIRST);
        let indexes = |store: &Store| -> i64 {
            let count = "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index'";
            store.conn.query_row(count, [], |r| r.get(0)).unwrap()
        };
        let all = indexes(&from);
        from.conn.execute_batch("DROP INDEX checks_scan").unwrap();
        let taken = Store::from_bytes(from.to_bytes().unwrap()).unwrap();
        assert_eq!(indexes(&taken), all);

        from.conn.pragma_update(None, "user_version", 99).unwrap();
        let later = from.to_bytes().unwrap();
        let error = Store::from_bytes(later).err().unwrap().to_string();
        assert_eq!(error, "subcheck.db was made by a later subcheck");
    }

    #[test]
    fn the_same_file_is_the_one_of_its_size_that_shares_the_most_of_its_path() {
        let known = |path: &str, size| Known {
            path: path.into(),
            size,
        };
        let file = known("/Show/S01/E01.mkv", 5);
        let here = [
            known("/a/Other/S01/E01.mkv", 5),
            known("/a/Show/S01/E01.mkv", 5),
            known("/b/Show/S01/E01.mkv", 6),
        ];
        assert_eq!(same_file(&file, &here), Some(&here[1]));
        assert_eq!(same_file(&file, &here[..0]), None);
        assert_eq!(same_file(&known("/Show/S01/E02.mkv", 5), &here), None);
        let two = [
            known("/a/Show/S01/E01.mkv", 5),
            known("/b/Show/S01/E01.mkv", 5),
        ];
        assert_eq!(same_file(&file, &two), None);
    }

    #[test]
    fn an_export_is_a_database_an_import_reads_and_other_files_are_refused() {
        let ((dir, mut from), (_b, mut into)) = (store(), store());
        scanned(&mut from, A, FIRST);
        scanned(&mut into, A, LATER);
        let out = dir.path().join("out.db");
        from.export(&out).unwrap();
        assert!(from.export(&out).is_err(), "it was written over");
        let before = std::fs::read(&out).unwrap();
        assert_eq!(into.import_file(&out, &[]).unwrap().findings, 2);
        assert_eq!(std::fs::read(&out).unwrap(), before);

        for (name, bytes) in [("empty.db", ""), ("text.db", "no database at all")] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let error = format!("{:#}", into.import_file(&path, &[]).unwrap_err());
            assert!(
                error.starts_with(&format!("reading {}", path.display())),
                "{error}"
            );
        }
        assert!(into.import_file(&dir.path().join("none.db"), &[]).is_err());
        assert!(!dir.path().join("none.db").exists());
    }

    /// A check of the file at `path`, of its `size` and changed at `mtime`, that finds `found`, and
    /// the findings' IDs.
    fn checked(
        store: &mut Store,
        path: &str,
        (size, mtime): (u64, &str),
        at: &str,
        found: &[(&str, &str)],
    ) -> Vec<u64> {
        let scan = store
            .begin_scan(&header(at), &[PathBuf::from(path)])
            .unwrap();
        let tracks = [track("[eng]")];
        let made = Made {
            with: CheckedWith::new("claude", &["eng".to_string()], 1),
            lines: found.len(),
            findings: found.iter().map(|(o, s)| typo(path, o, s)).collect(),
        };
        let a = Attempt {
            size,
            mtime: when(mtime),
            ..attempt(scan.id, path, &tracks, at)
        };
        let saved = store.save(&a, vec![made]).unwrap();
        saved.findings.iter().map(|f| f.id).collect()
    }

    const CAT: &[(&str, &str)] = &[("Teh cat", "The cat")];
    const OLD: &str = "2026-10-01T10:00:00Z";
    const D16: &str = "2026-10-16T10:00:00Z";
    const D17: &str = "2026-10-17T10:00:00Z";
    const D18: &str = "2026-10-18T10:00:00Z";
    const D19: &str = "2026-10-19T10:00:00Z";
    const D20: &str = "2026-10-20T10:00:00Z";

    /// A file of `size` bytes changed at `mtime`, in a folder made for it, and its path.
    fn put(path: &Path, size: usize, mtime: &str) -> String {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![b'x'; size]).unwrap();
        let since = when(mtime).duration_since(Timestamp::UNIX_EPOCH);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + since.unsigned_abs())
            .unwrap();
        path.to_str().unwrap().to_string()
    }

    fn take(into: &mut Store, from: &Store, folders: &[&Path]) -> Imported {
        let folders: Vec<PathBuf> = folders.iter().map(|f| f.to_path_buf()).collect();
        into.import(from, &folders, Missing::LeaveOut).unwrap()
    }

    fn left(took: &Imported) -> Vec<&str> {
        took.left_out.iter().map(|(p, _)| p.as_str()).collect()
    }

    fn state(store: &Store, path: &str) -> Option<String> {
        let all = states(store, path);
        assert_eq!(all.len(), 1, "{all:?}");
        all[0].1.clone()
    }

    fn fresh(store: &Store, path: &str, size: u64, mtime: &str) -> bool {
        let with = CheckedWith::new("claude", &["eng".to_string()], 1);
        store.is_fresh(path, size, when(mtime), &with).unwrap()
    }

    fn mark(store: &mut Store, finding: u64, at: &str, swapped: Option<(&str, u64, u64, &str)>) {
        let swapped = swapped.map(|(path, from, to, mtime)| super::super::Swapped {
            path: path.into(),
            from: (from, when(OLD)),
            to: (to, when(mtime)),
        });
        let applied = Applied {
            finding,
            at: when(at),
        };
        store.mark_applied(&[applied], swapped.as_ref()).unwrap();
    }

    fn shown_applied(store: &Store, path: &str) -> usize {
        store.file_view(path).unwrap().applied.len()
    }

    #[test]
    fn a_decision_cleared_here_is_not_brought_back_by_an_older_check() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        let ids = checked(&mut here, A, (10, OLD), D17, CAT);
        decide(&mut here, ids[0], State::Accepted, D17);
        let ids = checked(&mut here, A, (10, OLD), D18, CAT);
        decide(&mut here, ids[0], State::Pending, D19);
        checked(&mut here, A, (10, OLD), D20, CAT);
        assert_eq!(state(&here, A), None);
        checked(&mut there, A, (10, OLD), D16, CAT);
        assert_eq!(keep(&mut here, &there).decided, 0);
        assert_eq!(state(&here, A), None);
    }

    #[test]
    fn a_clear_made_on_a_check_replaced_here_reaches_the_one_that_took_its_place() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        let ids = checked(&mut here, A, (10, OLD), D17, CAT);
        decide(&mut here, ids[0], State::Accepted, D17);
        keep(&mut there, &here);
        let theirs = scanned_ids(&there);
        decide(&mut there, theirs[0], State::Pending, D18);
        checked(&mut here, A, (10, OLD), D19, CAT);
        assert_eq!(state(&here, A), Some("accepted".into()));

        assert_eq!(keep(&mut here, &there).decided, 1);
        assert_eq!(state(&here, A), Some("pending".into()));
        keep(&mut there, &here);
        assert_eq!(state(&there, A), Some("pending".into()));
    }

    /// Approves `finding` with an ASS layout.
    fn approve_layout(store: &mut Store, finding: u64, at: &str) {
        let layout = super::super::AssLayout {
            source_rows: vec![],
            result_rows: vec![],
            events: vec![],
        };
        let d = Decision {
            at: when(at),
            layout: Some(layout),
            ..decision(finding, State::Accepted, None)
        };
        store.decide_layout(&[(d, None)]).unwrap();
    }

    #[test]
    fn a_line_with_an_approved_layout_still_needs_its_fresh_review_after_an_import() {
        // Accepted plainly, then with a layout for another wording, then checked again.
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        let ids = checked(&mut here, A, (10, OLD), D16, CAT);
        decide(&mut here, ids[0], State::Accepted, D16);
        let ids = checked(&mut here, A, (10, OLD), D18, &[("Teh cat", "The Cat")]);
        approve_layout(&mut here, ids[0], D18);
        checked(&mut here, A, (10, OLD), D20, CAT);
        assert_eq!(state(&here, A), None);
        checked(&mut there, A, (10, OLD), D19, CAT);
        keep(&mut here, &there);
        assert_eq!(state(&here, A), None);
        let (_, replaced) = here.rechecked_file(A).unwrap();
        assert_eq!(replaced.len(), 1, "review no longer knows it");
    }

    #[test]
    fn a_layout_approved_since_withdraws_an_older_plain_decision_on_its_line() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        let ids = checked(&mut here, A, (10, OLD), D17, CAT);
        approve_layout(&mut here, ids[0], D19);
        let ids = checked(&mut there, A, (10, OLD), D18, CAT);
        decide(&mut there, ids[0], State::Accepted, D18);
        keep(&mut here, &there);
        assert_eq!(state(&here, A), Some("pending".into()));
    }

    #[test]
    fn records_of_another_file_at_the_same_path_are_left_out() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        let path = put(&dir.path().join("Show/E01.mkv"), 10, OLD);
        let ids = checked(&mut here, &path, (10, OLD), D17, CAT);
        decide(&mut here, ids[0], State::Accepted, D17);
        checked(&mut there, &path, (12, OLD), D19, &[("a dgo", "a dog")]);

        let took = take(&mut here, &there, &[]);
        assert_eq!((left(&took), took.files), (vec![path.as_str()], 0));
        assert_eq!(
            states(&here, &path),
            [("Teh cat".into(), Some("accepted".into()))]
        );
        assert!(fresh(&here, &path, 10, OLD));

        // The file they are of is in a folder given.
        let other = put(&dir.path().join("more/Show/E01.mkv"), 12, OLD);
        let took = take(&mut here, &there, &[&dir.path().join("more")]);
        assert_eq!(took.moved, [(path.clone(), other.clone())]);
        assert_eq!(states(&here, &other).len(), 1);
        assert_eq!(
            states(&here, &path),
            [("Teh cat".into(), Some("accepted".into()))]
        );
    }

    #[test]
    fn the_check_made_of_the_file_here_stays_current_over_a_later_one_of_a_changed_copy() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        let path = put(&dir.path().join("Show/E01.mkv"), 10, OLD);
        checked(&mut here, &path, (10, OLD), D17, CAT);
        // The other computer, whose copy is at the same path, applies a fix and scans again.
        keep(&mut there, &here);
        let theirs = scanned_ids(&there);
        decide(&mut there, theirs[0], State::Accepted, D18);
        mark(&mut there, theirs[0], D18, Some((&path, 10, 12, D18)));
        checked(&mut there, &path, (12, D18), D19, &[("a dgo", "a dog")]);

        take(&mut here, &there, &[]);
        assert!(fresh(&here, &path, 10, OLD));
        // The decision came, and not the mark: nothing was applied to the file here.
        assert_eq!(
            states(&here, &path),
            [("Teh cat".into(), Some("accepted".into()))]
        );
        assert_eq!(shown_applied(&here, &path), 0);

        // The fixed file, brought here after all, is what the other's check is of.
        put(Path::new(&path), 12, D18);
        take(&mut here, &there, &[]);
        assert!(fresh(&here, &path, 12, D18));
        assert_eq!(states(&here, &path), [("a dgo".into(), None)]);
    }

    #[test]
    fn an_applied_mark_comes_only_with_the_file_it_was_applied_to() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        let path = put(&dir.path().join("Show/E01.mkv"), 10, OLD);
        checked(&mut here, &path, (10, OLD), D17, CAT);
        keep(&mut there, &here);
        let theirs = scanned_ids(&there);
        decide(&mut there, theirs[0], State::Accepted, D18);
        mark(&mut there, theirs[0], D18, Some((&path, 10, 12, D18)));

        take(&mut here, &there, &[]);
        assert_eq!(state(&here, &path), Some("accepted".into()));
        assert_eq!(shown_applied(&here, &path), 0);
        assert!(fresh(&here, &path, 10, OLD));

        // On a share both use, the file is the fixed one: its check goes on being of it.
        put(Path::new(&path), 12, D18);
        take(&mut here, &there, &[]);
        assert_eq!(shown_applied(&here, &path), 1);
        assert!(fresh(&here, &path, 12, D18));
    }

    #[test]
    fn records_go_on_crossing_between_two_paths_once_fixes_are_applied() {
        let ((_a, mut a), (dir_b, mut b)) = (store(), store());
        let at_a = "/a/Show/E01.mkv";
        let at_b = put(&dir_b.path().join("Show/E01.mkv"), 10, OLD);
        let found = &[("Teh cat", "The cat"), ("a dgo", "a dog")];
        let ids = checked(&mut a, at_a, (10, OLD), D17, found);
        decide(&mut a, ids[0], State::Accepted, D17);
        take(&mut b, &a, &[dir_b.path()]);
        let theirs = scanned_ids(&b);
        put(Path::new(&at_b), 12, D18);
        mark(&mut b, theirs[0], D18, Some((&at_b, 10, 12, D18)));
        decide(&mut a, ids[1], State::Accepted, D19);

        let took = take(&mut b, &a, &[dir_b.path()]);
        assert_eq!((left(&took).len(), took.decided), (0, 1));
        assert_eq!(states(&b, &at_b)[1].1, Some("accepted".into()));
        assert!(fresh(&b, &at_b, 12, D18));
    }

    #[test]
    fn a_file_the_export_has_under_two_paths_takes_the_records_of_both() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        let path = put(&dir.path().join("Show/E01.mkv"), 10, OLD);
        checked(&mut there, "/a/Show/E01.mkv", (10, OLD), D17, CAT);
        let ids = checked(&mut there, "/b/Show/E01.mkv", (10, OLD), D18, CAT);
        decide(&mut there, ids[0], State::Accepted, D19);
        let took = take(&mut here, &there, &[dir.path()]);
        assert_eq!((left(&took).len(), took.files), (0, 1));
        assert_eq!(state(&here, &path), Some("accepted".into()));
    }

    #[test]
    fn two_files_of_one_name_and_different_sizes_do_not_share_a_path() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        let path = put(&dir.path().join("Show/E01.mkv"), 10, OLD);
        checked(&mut there, "/a/Show/E01.mkv", (10, OLD), D17, CAT);
        checked(
            &mut there,
            "/b/Show/E01.mkv",
            (11, OLD),
            D18,
            &[("a dgo", "a dog")],
        );
        let took = take(&mut here, &there, &[dir.path()]);
        assert_eq!(left(&took), ["/b/Show/E01.mkv"]);
        assert_eq!(states(&here, &path), [("Teh cat".into(), None)]);
    }

    #[test]
    fn a_file_on_disk_is_taken_before_a_path_recorded_with_no_file() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        // The library was a/ here, and is b/ now.
        let gone = dir.path().join("a/Show/E01.mkv");
        checked(&mut here, gone.to_str().unwrap(), (10, OLD), D17, CAT);
        let now = put(&dir.path().join("b/Show/E01.mkv"), 10, OLD);
        checked(&mut there, "/m/Show/E01.mkv", (10, OLD), D18, CAT);
        let took = take(&mut here, &there, &[&dir.path().join("b")]);
        assert_eq!(took.moved, [("/m/Show/E01.mkv".to_string(), now)]);
    }

    #[test]
    fn a_file_that_could_be_either_of_two_here_is_left_out() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        put(&dir.path().join("a/Show/E01.mkv"), 10, OLD);
        put(&dir.path().join("b/Show/E01.mkv"), 10, OLD);
        checked(&mut there, "/m/Show/E01.mkv", (10, OLD), D18, CAT);
        let took = take(&mut here, &there, &[dir.path()]);
        assert_eq!(left(&took), ["/m/Show/E01.mkv"]);
    }

    #[test]
    fn a_files_size_is_that_of_its_current_check() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        checked(&mut here, A, (13, OLD), D18, CAT);
        checked(&mut there, A, (13, OLD), D18, CAT);
        checked(&mut there, "/x.mkv", (10, OLD), D17, CAT);
        there
            .conn
            .execute_batch(&format!(
                "UPDATE checks SET path = '{A}', replaced_by = 1 WHERE id = 2"
            ))
            .unwrap();
        // An older check that came in after it has the higher ID.
        let known = there.checked_files().unwrap();
        assert_eq!((known.len(), known[0].0.size), (1, 13));
    }

    #[test]
    fn the_later_of_two_older_decisions_is_the_one_that_carries() {
        for (first, second, want) in [
            (State::Accepted, State::Rejected, "rejected"),
            (State::Rejected, State::Accepted, "accepted"),
        ] {
            let ((_a, mut here), (_b, mut there)) = (store(), store());
            let ids = checked(&mut here, A, (10, OLD), D16, CAT);
            decide(&mut here, ids[0], first, D18);
            let ids = checked(&mut there, A, (10, OLD), D17, CAT);
            decide(&mut there, ids[0], second, D19);
            let mut third = store();
            checked(&mut third.1, A, (10, OLD), D20, CAT);
            keep(&mut there, &here);
            keep(&mut third.1, &there);
            assert_eq!(state(&third.1, A), Some(want.into()));
        }
    }

    #[test]
    fn an_older_decision_does_not_take_the_place_of_a_later_one() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        let ids = checked(&mut here, A, (10, OLD), D20, CAT);
        decide(&mut here, ids[0], State::Rejected, D20);
        let ids = checked(&mut there, A, (10, OLD), D17, CAT);
        decide(&mut there, ids[0], State::Accepted, D18);
        assert_eq!(keep(&mut here, &there).decided, 0);
        assert_eq!(state(&here, A), Some("rejected".into()));
    }

    #[test]
    fn of_two_decisions_made_at_one_time_the_one_that_approves_less_counts() {
        for (ours, theirs, want) in [
            (State::Accepted, State::Rejected, "rejected"),
            (State::Rejected, State::Accepted, "rejected"),
            (State::Accepted, State::Pending, "pending"),
        ] {
            let ((_a, mut here), (_b, mut there)) = (store(), store());
            let ids = checked(&mut here, A, (10, OLD), D17, CAT);
            keep(&mut there, &here);
            let other = scanned_ids(&there);
            decide(&mut here, ids[0], ours, D18);
            decide(&mut there, other[0], theirs, D18);
            keep(&mut here, &there);
            keep(&mut there, &here);
            assert_eq!(state(&here, A), Some(want.into()));
            assert_eq!(state(&there, A), Some(want.into()));
        }
    }

    #[test]
    fn decisions_do_not_go_on_to_a_check_that_only_looks_the_same() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        checked(&mut here, A, (10, OLD), D17, CAT);
        let ids = checked(&mut there, A, (10, OLD), D17, &[("a dgo", "a dog")]);
        decide(&mut there, ids[0], State::Accepted, D18);
        assert_eq!(keep(&mut here, &there).decided, 0);
        assert_eq!(state(&here, A), None);
    }

    #[test]
    fn a_decision_an_older_check_had_and_neither_side_still_has_brings_nothing_back() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        let ids = checked(&mut here, A, (10, OLD), D16, CAT);
        decide(&mut here, ids[0], State::Accepted, D16);
        checked(&mut here, A, (10, OLD), D17, &[]);
        checked(&mut here, A, (10, OLD), D19, CAT);
        assert_eq!(state(&here, A), None);
        checked(&mut there, A, (10, OLD), D18, CAT);
        assert_eq!(keep(&mut here, &there).decided, 0);
        assert_eq!(state(&here, A), None);
    }

    #[test]
    fn a_later_rejection_in_a_replaced_check_takes_an_acceptance_away() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        let ids = checked(&mut here, A, (10, OLD), D16, CAT);
        decide(&mut here, ids[0], State::Rejected, D18);
        checked(&mut here, A, (10, OLD), D19, &[]);
        let ids = checked(&mut there, A, (10, OLD), D20, CAT);
        decide(&mut there, ids[0], State::Accepted, D17);
        assert_eq!(keep(&mut here, &there).decided, 1);
        assert_eq!(state(&here, A), Some("rejected".into()));
    }

    #[test]
    fn a_scan_after_an_import_carries_the_later_decision() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        let twice = &[("Teh cat", "The cat"), ("Teh cat", "The cat")];
        let ids = checked(&mut here, A, (10, OLD), D17, twice);
        keep(&mut there, &here);
        decide(&mut here, ids[0], State::Accepted, D19);
        let theirs = scanned_ids(&there);
        decide(&mut there, theirs[1], State::Rejected, D18);
        keep(&mut here, &there);
        checked(&mut here, A, (10, OLD), D20, twice);
        let got = states(&here, A);
        assert_eq!(
            (got[0].1.clone(), got[1].1.clone()),
            (Some("accepted".into()), Some("accepted".into()))
        );
    }

    #[test]
    fn a_file_shows_the_failure_that_is_its_latest_attempt_whatever_came_in_since() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        let error = |store: &Store| store.file_view(A).unwrap().files[0].error.clone();
        let fail = |store: &mut Store, at: &str| {
            let scan = store.begin_scan(&header(at), &[PathBuf::from(A)]).unwrap();
            let with = CheckedWith::new("claude", &["eng".to_string()], 1);
            let a = Attempt {
                size: 10,
                mtime: when(OLD),
                ..attempt(scan.id, A, &[], at)
            };
            store.fail(&a, &[(with, 1)], "HTTP 400").unwrap();
        };
        // The LLM failed, and a timing check made since went through.
        fail(&mut here, D18);
        let scan = here.begin_scan(&header(D19), &[PathBuf::from(A)]).unwrap();
        let timing = Made {
            with: CheckedWith::timing(&["eng".to_string()], 1),
            lines: 0,
            findings: vec![],
        };
        let tracks = [track("[eng]")];
        let a = Attempt {
            size: 10,
            mtime: when(OLD),
            ..attempt(scan.id, A, &tracks, D19)
        };
        here.save(&a, vec![timing]).unwrap();
        assert_eq!(error(&here), None);
        checked(&mut there, A, (10, OLD), D17, CAT);
        keep(&mut here, &there);
        assert_eq!(error(&here), None);
        assert!(!fresh(&here, A, 10, OLD));

        // And the other way: the failure is the latest, and stays shown.
        fail(&mut here, D20);
        checked(&mut there, A, (10, OLD), D18, CAT);
        keep(&mut here, &there);
        assert_eq!(error(&here), Some("HTTP 400".into()));
    }

    #[test]
    fn a_decision_beside_an_approved_layout_of_its_line_does_not_carry() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        let two = &[("Teh cat", "The Cat"), ("Teh cat", "The cat")];
        let ids = checked(&mut here, A, (10, OLD), D16, two);
        approve_layout(&mut here, ids[0], D17);
        decide(&mut here, ids[1], State::Accepted, D18);
        checked(&mut there, A, (10, OLD), D19, CAT);
        // As a scan here would leave it.
        keep(&mut here, &there);
        assert_eq!(state(&here, A), None);
    }

    #[test]
    fn what_replaced_each_check_there_is_what_replaced_it_here() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        let ids = checked(&mut there, A, (10, OLD), D16, CAT);
        approve_layout(&mut there, ids[0], D16);
        // Reviewed afresh, so the check after that needs no more of it.
        let ids = checked(&mut there, A, (10, OLD), D17, CAT);
        decide(&mut there, ids[0], State::Accepted, D17);
        checked(&mut there, A, (10, OLD), D18, CAT);
        keep(&mut here, &there);
        for store in [&here, &there] {
            assert_eq!(state(store, A), Some("accepted".into()));
            let (_, replaced) = store.rechecked_file(A).unwrap();
            assert_eq!(replaced.len(), 0);
        }
    }

    #[test]
    fn a_copy_that_may_not_have_the_fixes_is_not_marked_as_having_them() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        // Of the size the fixed file has, which one not fixed can have too.
        let path = put(&dir.path().join("Show/E01.mkv"), 12, D19);
        let ids = checked(&mut there, "/a/Show/E01.mkv", (10, OLD), D17, CAT);
        decide(&mut there, ids[0], State::Accepted, D18);
        let swapped = ("/a/Show/E01.mkv", 10, 12, D18);
        mark(&mut there, ids[0], D18, Some(swapped));
        take(&mut here, &there, &[dir.path()]);
        assert_eq!(state(&here, &path), Some("accepted".into()));
        assert_eq!(shown_applied(&here, &path), 0);
    }

    #[test]
    fn a_file_whose_records_share_a_check_is_known_by_that() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        let path = put(&dir.path().join("x/Show/E01.mkv"), 10, OLD);
        let a = "/a/y/Show/E01.mkv";
        let ids = checked(&mut there, a, (10, OLD), D17, CAT);
        take(&mut here, &there, &[dir.path()]);
        // Fixed there; and here another file has the size that gave it, and more of its path.
        mark(&mut there, ids[0], D18, Some((a, 10, 12, D18)));
        put(&dir.path().join("y/Show/E01.mkv"), 12, OLD);
        let moved = [(a.to_string(), path.clone())];
        assert_eq!(take(&mut here, &there, &[dir.path()]).moved, moved);

        // Changed here too, by neither's records, it is still the one while no other is.
        std::fs::remove_file(dir.path().join("y/Show/E01.mkv")).unwrap();
        put(Path::new(&path), 15, D19);
        assert_eq!(take(&mut here, &there, &[dir.path()]).moved, moved);
        // And with no file, as on a share that is not mounted.
        std::fs::remove_file(&path).unwrap();
        assert_eq!(take(&mut here, &there, &[]).moved, moved);
    }

    #[test]
    fn records_of_another_size_do_not_go_to_a_path_recorded_with_no_file() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        checked(&mut here, A, (10, OLD), D17, CAT);
        checked(&mut there, A, (12, OLD), D18, CAT);
        let took = take(&mut here, &there, &[]);
        assert_eq!(took.left_out, [(A.to_string(), LeftOut::NotHere)]);
    }

    #[test]
    fn a_failure_on_a_changed_copy_leaves_the_check_of_the_file_here_fresh() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        let path = put(&dir.path().join("Show/E01.mkv"), 10, OLD);
        checked(&mut here, &path, (10, OLD), D17, CAT);
        keep(&mut there, &here);
        let scan = there
            .begin_scan(&header(D19), &[PathBuf::from(&path)])
            .unwrap();
        let with = CheckedWith::new("claude", &["eng".to_string()], 1);
        let a = Attempt {
            size: 12,
            mtime: when(D18),
            ..attempt(scan.id, &path, &[], D19)
        };
        there.fail(&a, &[(with, 1)], "HTTP 400").unwrap();
        take(&mut here, &there, &[]);
        assert!(fresh(&here, &path, 10, OLD));
    }

    #[test]
    fn a_run_that_came_by_import_supplies_no_command_and_one_made_here_keeps_its_own() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        let made_with = |label: &str| crate::store::RunHeader {
            backend: label.into(),
            ..header(D17)
        };
        let label = |store: &Store| store.newest_scan().unwrap().unwrap().header.backend;
        for (theirs, want) in [
            ("cmd:my-llm\u{1b}[2J --x", "imported cmd:my-llm [2J --x"),
            ("claude", "claude"),
            ("srv@model", "srv@model"),
        ] {
            here.clear().unwrap();
            there.clear().unwrap();
            there.begin_scan(&made_with(theirs), &[A.into()]).unwrap();
            keep(&mut here, &there);
            assert_eq!(label(&here), want);
            // And back to where it was made, which knows it for its own.
            keep(&mut there, &here);
            assert_eq!(label(&there), theirs);
        }
    }

    #[test]
    fn a_runs_calls_are_counted_once_however_often_it_comes_in() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        checked(&mut there, A, (10, OLD), D17, CAT);
        let run = there.newest_scan().unwrap().unwrap();
        let call = super::super::LlmCall {
            file: A.into(),
            lines: 1,
            usage: Some(crate::llm::Usage {
                input_tokens: 5,
                output_tokens: 7,
                cache_read_tokens: None,
                cache_write_tokens: None,
                cost_usd: Some(0.5),
            }),
        };
        // Two calls alike are two calls.
        there
            .add_usage(run.id, &[call.clone(), call.clone()])
            .unwrap();
        for _ in 0..2 {
            keep(&mut here, &there);
            let run = here.newest_scan().unwrap().unwrap();
            assert_eq!(here.usage(run.id).unwrap(), [call.clone(), call.clone()]);
        }
    }

    #[test]
    fn a_run_that_did_asr_since_it_came_in_is_known_to_have() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        checked(&mut there, A, (10, OLD), D17, CAT);
        keep(&mut here, &there);
        let run = there.newest_scan().unwrap().unwrap();
        there.set_asr_backend(run.id, "whisper:tiny").unwrap();
        keep(&mut here, &there);
        let run = here.newest_scan().unwrap().unwrap();
        assert_eq!(run.header.asr_backend.as_deref(), Some("whisper:tiny"));
    }

    #[test]
    fn a_database_with_a_row_subcheck_cannot_read_is_refused_whole() {
        for spoil in [
            "UPDATE scans SET command = 'x'",
            "UPDATE scans SET langs = '{}'",
            "UPDATE scans SET started = 'today'",
            "UPDATE scans SET name = 'r; touch /tmp/x'",
            "UPDATE checks SET tracks = 'x'",
            "UPDATE checks SET langs = 'x'",
            "UPDATE checks SET truncated = 'x'",
            "UPDATE checks SET version = 'x'",
            "UPDATE checks SET size = -1",
            "UPDATE checks SET mtime = 'x'",
            "UPDATE checks SET at = '2026-10-17 10:00:00Z'",
            "UPDATE checks SET path = 'Show/E01.mkv'",
            "UPDATE checks SET path = '/a/../Show/E01.mkv'",
            "UPDATE checks SET backend = x'00'",
            "UPDATE scan_files SET path = 'E01.mkv'",
            "UPDATE findings SET occurrences = 'x'",
            r#"UPDATE findings SET "before" = 'x'"#,
            "UPDATE findings SET timing = 'x'",
            "UPDATE findings SET source = 'timing'",
            "UPDATE findings SET source = 'asr'",
            "UPDATE decisions SET at = 'x'",
            "UPDATE decisions SET ass_layout = 'x'",
            "UPDATE decisions SET retime_skipped = 'x'",
            "UPDATE applied SET at = 'x'",
            "UPDATE usage SET lines = 'x'",
        ] {
            let ((_a, mut here), (_b, mut there)) = (store(), store());
            let ids = checked(&mut there, A, (10, OLD), D17, CAT);
            decide(&mut there, ids[0], State::Accepted, D18);
            mark(&mut there, ids[0], D18, None);
            let run = there.newest_scan().unwrap().unwrap();
            let call = super::super::LlmCall {
                file: A.into(),
                lines: 1,
                usage: None,
            };
            there.add_usage(run.id, &[call]).unwrap();
            there.conn.execute_batch(spoil).unwrap();
            let took = here.import(&there, &[], Missing::Keep);
            assert!(took.is_err(), "{spoil}");
            assert_eq!(rows_of(&here), [0; 7], "{spoil}");
        }
    }

    #[test]
    fn a_database_of_more_than_four_mebibytes_goes_over_as_bytes() {
        let (_a, mut from) = store();
        checked(&mut from, A, (10, OLD), D17, CAT);
        from.conn
            .execute("UPDATE findings SET reason = ?1", ["x".repeat(5 << 20)])
            .unwrap();
        let bytes = from.to_bytes().unwrap();
        assert!(bytes.len() > 5 << 20);
        assert_eq!(rows_of(&Store::from_bytes(bytes).unwrap()), rows_of(&from));
    }

    /// A failed attempt at `at` on the file at `path`, of its `size` and changed at `mtime`.
    fn failed(store: &mut Store, path: &str, (size, mtime): (u64, &str), at: &str) {
        let scan = store
            .begin_scan(&header(at), &[PathBuf::from(path)])
            .unwrap();
        let with = CheckedWith::new("claude", &["eng".to_string()], 1);
        let a = Attempt {
            size,
            mtime: when(mtime),
            ..attempt(scan.id, path, &[], at)
        };
        store.fail(&a, &[(with, 1)], "HTTP 400").unwrap();
    }

    #[test]
    fn a_check_made_after_an_import_is_later_than_a_failure_from_a_clock_ahead() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        failed(&mut there, A, (10, OLD), D20);
        keep(&mut here, &there);
        checked(&mut here, A, (10, OLD), D18, CAT);
        assert!(fresh(&here, A, 10, OLD));
    }

    #[test]
    fn checks_made_on_two_sides_after_a_failure_from_a_clock_ahead_are_two() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        failed(&mut there, A, (10, OLD), D20);
        keep(&mut here, &there);
        let (first, second) = ("2026-10-17T10:00:00.123456789Z", "2026-10-18T10:00:00.987Z");
        checked(&mut here, A, (10, OLD), first, &[("a dgo", "a dog")]);
        let ids = checked(&mut there, A, (10, OLD), second, CAT);
        decide(&mut there, ids[0], State::Accepted, D18);
        assert_eq!(keep(&mut here, &there).findings, 1);
        let theirs = ("Teh cat".to_string(), Some("accepted".to_string()));
        assert_eq!(states(&here, A), [theirs]);
    }

    #[test]
    fn a_fix_neither_side_has_accepted_is_not_accepted() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        let ids = checked(&mut here, A, (10, OLD), D16, CAT);
        keep(&mut there, &here);
        decide(&mut here, ids[0], State::Accepted, D17);
        // A scan that missed the finding, and one that found it again.
        checked(&mut here, A, (10, OLD), D18, &[("a dgo", "a dog")]);
        checked(&mut here, A, (10, OLD), D19, CAT);
        assert_eq!((state(&here, A), state(&there, A)), (None, None));
        assert_eq!(keep(&mut here, &there).decided, 0);
        assert_eq!(state(&here, A), None);
        // Accepted there, it is.
        let theirs = scanned_ids(&there);
        decide(&mut there, theirs[0], State::Accepted, D18);
        assert_eq!(keep(&mut here, &there).decided, 1);
        assert_eq!(state(&here, A), Some("accepted".into()));
    }

    #[test]
    fn a_fix_accepted_there_and_not_since_it_was_found_again_is_not_accepted() {
        let ((_a, mut here), (_b, mut there)) = (store(), store());
        checked(&mut here, A, (10, OLD), D16, CAT);
        keep(&mut there, &here);
        let theirs = scanned_ids(&there);
        decide(&mut there, theirs[0], State::Accepted, D17);
        checked(&mut there, A, (10, OLD), D18, &[("a dgo", "a dog")]);
        checked(&mut there, A, (10, OLD), D19, CAT);
        assert_eq!((state(&here, A), state(&there, A)), (None, None));
        // The check they share is the current one here.
        keep(&mut here, &there);
        assert_eq!(state(&here, A), None);
    }

    #[test]
    fn an_apply_during_an_import_keeps_its_check() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        let path = put(&dir.path().join("Show/E01.mkv"), 10, OLD);
        let ids = checked(&mut here, &path, (10, OLD), D17, CAT);
        decide(&mut here, ids[0], State::Accepted, D17);
        take(&mut there, &here, &[]);
        let mut done = Imported::default();
        let places = here
            .places(&there, &[], Missing::LeaveOut, &mut done)
            .unwrap();
        // The import is at another file still.
        put(Path::new(&path), 12, D18);
        mark(&mut here, ids[0], D18, Some((&path, 10, 12, D18)));
        assert!(fresh(&here, &path, 12, D18));
        let tx = here.write().unwrap();
        let scans = import_scans(&tx, &there.conn, &places).unwrap();
        import_checks(&tx, &there.conn, &places, &scans, &mut done).unwrap();
        tx.commit().unwrap();
        assert!(fresh(&here, &path, 12, D18));
    }

    #[test]
    fn a_failure_on_a_changed_copy_leaves_the_check_that_came_with_it_fresh() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        let path = put(&dir.path().join("Show/E01.mkv"), 10, OLD);
        checked(&mut there, &path, (10, OLD), D17, CAT);
        failed(&mut there, &path, (12, D18), D19);
        take(&mut here, &there, &[]);
        assert!(fresh(&here, &path, 10, OLD));
        // One on the file as it is here does count.
        failed(&mut there, &path, (10, OLD), D20);
        take(&mut here, &there, &[]);
        assert!(!fresh(&here, &path, 10, OLD));
    }

    #[test]
    fn an_import_with_the_drive_away_keeps_the_check_of_the_fixed_file() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        let path = put(&dir.path().join("Show/E01.mkv"), 10, OLD);
        let ids = checked(&mut here, &path, (10, OLD), D16, CAT);
        decide(&mut here, ids[0], State::Accepted, D16);
        take(&mut there, &here, &[]);
        put(Path::new(&path), 12, D17);
        mark(&mut here, ids[0], D17, Some((&path, 10, 12, D17)));
        checked(&mut there, &path, (10, OLD), D18, CAT);
        std::fs::remove_file(&path).unwrap();
        take(&mut here, &there, &[]);
        put(Path::new(&path), 12, D17);
        assert!(fresh(&here, &path, 12, D17));
        assert_eq!(shown_applied(&here, &path), 1);
    }

    /// The cues that the decision on `path`'s one finding skips.
    fn skipped(store: &Store, path: &str) -> Vec<usize> {
        let view = store.file_view(path).unwrap();
        assert_eq!(view.findings.len(), 1);
        view.decisions[&view.findings[0].id].retime_skipped.clone()
    }

    fn accept_skipping(store: &mut Store, finding: u64, cues: &[usize], at: &str) {
        let d = Decision {
            at: when(at),
            retime_skipped: cues.to_vec(),
            ..decision(finding, State::Accepted, None)
        };
        store.decide(&[d]).unwrap();
    }

    #[test]
    fn an_applied_retime_keeps_the_skipped_cues_it_was_applied_with() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        let path = put(&dir.path().join("Show/E01.mkv"), 10, OLD);
        let ids = checked(&mut here, &path, (10, OLD), D16, CAT);
        take(&mut there, &here, &[]);
        accept_skipping(&mut here, ids[0], &[1], D16);
        put(Path::new(&path), 12, D17);
        mark(&mut here, ids[0], D17, Some((&path, 10, 12, D17)));
        let theirs = scanned_ids(&there);
        accept_skipping(&mut there, theirs[0], &[3], D18);

        // Applied here, though skipped otherwise there since.
        take(&mut here, &there, &[]);
        assert_eq!(skipped(&here, &path), [1]);
        assert_eq!(take(&mut here, &there, &[]).decided, 0);
        assert_eq!(skipped(&here, &path), [1]);
        // And the mark goes there with its cues, though those there were chosen later.
        take(&mut there, &here, &[]);
        assert_eq!(shown_applied(&there, &path), 1);
        assert_eq!(skipped(&there, &path), [1]);
        assert_eq!(take(&mut there, &here, &[]).decided, 0);

        // Nor does a decision that comes from another check of the fixed file change them.
        let (_c, mut third) = store();
        let ids = checked(&mut third, &path, (12, D17), "2026-10-15T10:00:00Z", CAT);
        accept_skipping(&mut third, ids[0], &[4], D20);
        assert_eq!(take(&mut here, &third, &[]).left_out, []);
        assert_eq!(shown_applied(&here, &path), 1);
        assert_eq!(skipped(&here, &path), [1]);
    }

    /// An export of a database with a decision and an applied fix, changed by `sql`.
    fn altered(dir: &Path, sql: &str) -> PathBuf {
        let (_a, mut from) = store();
        let ids = checked(&mut from, A, (10, OLD), D18, CAT);
        decide(&mut from, ids[0], State::Accepted, D18);
        mark(&mut from, ids[0], D18, None);
        let out = dir.join("altered.db");
        let _ = std::fs::remove_file(&out);
        from.export(&out).unwrap();
        let c = Connection::open(&out).unwrap();
        c.execute_batch("PRAGMA foreign_keys = OFF; PRAGMA legacy_alter_table = ON;")
            .unwrap();
        c.execute_batch(sql).unwrap();
        out
    }

    #[test]
    fn a_database_that_is_more_than_plain_tables_is_refused_before_a_row_is_read() {
        let dir = tempfile::tempdir().unwrap();
        for sql in [
            // Another answer each time it is asked.
            "ALTER TABLE scan_files RENAME TO f;
             CREATE VIEW scan_files AS SELECT scan, path || random() AS path FROM f;",
            // No end of rows.
            "ALTER TABLE applied RENAME TO a;
             CREATE VIEW applied AS WITH RECURSIVE n(finding, at) AS (
                 SELECT 1, '2026-10-18T10:00:00Z' UNION ALL SELECT finding + 1, at FROM n)
             SELECT * FROM n;",
            "CREATE TRIGGER t AFTER INSERT ON checks BEGIN DELETE FROM scans; END;",
            "DROP TABLE applied;
             CREATE TABLE applied(finding INTEGER, at TEXT AS (hex(zeroblob(finding))));",
            "CREATE INDEX slow ON checks(hex(zeroblob(size)));",
            "DROP INDEX checks_path; CREATE INDEX checks_path ON checks(hex(path));",
            "CREATE TABLE other(x);",
        ] {
            let file = altered(dir.path(), sql);
            let (_h, mut here) = store();
            let error = format!("{:#}", here.import_file(&file, &[]).unwrap_err());
            assert!(
                error.contains("is no part of a subcheck database"),
                "{sql}: {error}"
            );
            assert!(
                Store::from_bytes(std::fs::read(&file).unwrap()).is_err(),
                "{sql}"
            );
        }
        // What SQLite adds of its own is no reason.
        let file = altered(dir.path(), "ANALYZE;");
        let (_h, mut here) = store();
        here.import_file(&file, &[]).unwrap();
    }

    #[test]
    fn a_database_whose_pages_lead_to_one_another_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = altered(
            dir.path(),
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000)
             INSERT INTO applied SELECT 1, '2026-10-18T10:00:00Z' FROM n;",
        );
        let (_h, mut here) = store();
        here.import_file(&file, &[]).unwrap();
        let c = Connection::open(&file).unwrap();
        let root = "SELECT rootpage FROM sqlite_schema WHERE name = 'applied'";
        let root: usize = c.query_row(root, [], |r| r.get(0)).unwrap();
        let size: usize = c.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap();
        drop(c);
        // The table's top page is an interior one, whose last child is made its first one too: a
        // tree of such pages has rows without end in a small file.
        let mut bytes = std::fs::read(&file).unwrap();
        let page = (root - 1) * size;
        assert_eq!(bytes[page], 5);
        let cell = page + usize::from(u16::from_be_bytes([bytes[page + 12], bytes[page + 13]]));
        bytes.copy_within(cell..cell + 4, page + 8);
        std::fs::write(&file, &bytes).unwrap();
        let error = format!("{:#}", here.import_file(&file, &[]).unwrap_err());
        assert!(error.contains("it is damaged"), "{error}");
        assert!(Store::from_bytes(bytes).is_err());
    }

    #[test]
    fn a_file_here_with_the_name_and_another_size_is_said_to_be_so_wherever_it_is() {
        let ((dir, mut here), (_b, mut there)) = (store(), store());
        checked(&mut there, A, (10, OLD), D17, CAT);
        let took = take(&mut here, &there, &[dir.path()]);
        assert_eq!(took.left_out, [(A.to_string(), LeftOut::NotHere)]);
        put(&dir.path().join("Show/E01.mkv"), 12, OLD);
        let took = take(&mut here, &there, &[dir.path()]);
        assert_eq!(took.left_out, [(A.to_string(), LeftOut::Another)]);
        // For a browser, the path it has is its place.
        let took = here
            .import(&there, &[dir.path().to_path_buf()], Missing::Keep)
            .unwrap();
        assert_eq!((took.left_out.len(), took.files), (0, 1));
    }
}
