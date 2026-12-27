//! What review, list and apply show: a run, or the files under some paths, put together from each
//! file's current checks as the in-memory [`Run`] review's screen works on.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::bail;
use jiff::Timestamp;
use rusqlite::types::Type;
use rusqlite::{Params, Row, Transaction, params};
use serde::de::DeserializeOwned;

use super::write::{CALL_COLUMNS, call, from_json, state_of, time};
use super::{Check, Decision, FileRecord, Finding, Run, ScanRow, Store};
use crate::disk;
use crate::list::shell_quote;

/// What `review`, `list` and `apply` are given: `[run | paths…]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selector {
    /// The run that started last.
    Newest,
    /// No argument: the folders that hold the files the run that started last named.
    NewestFolders,
    /// A run, by name.
    Run(String),
    /// Files and directories, absolute: every file with a check that is one, or under one.
    Paths(Vec<PathBuf>),
}

impl Selector {
    /// `[run | paths…]`: nothing is the newest run's folders; an argument with a path separator in
    /// it, or that exists on disk, is a path, and anything else a run name, which goes alone.
    pub fn parse(args: &[String]) -> anyhow::Result<Selector> {
        // A path need not be on disk now: the files recorded under a share that is not mounted,
        // or a folder since deleted, are still there to show. A run's name has no separator in
        // it, so one decides, without asking a dead share, which may never answer.
        let is_path =
            |a: &str| a.chars().any(std::path::is_separator) || disk::is_there(Path::new(a));
        match args {
            [] => Ok(Selector::NewestFolders),
            [one] if !is_path(one) => Ok(Selector::Run(one.clone())),
            many => {
                let mut paths = Vec::new();
                for a in many {
                    if !is_path(a) {
                        bail!("{a}: no such file or directory (a run name goes alone)");
                    }
                    paths.push(super::absolute(Path::new(a))?);
                }
                Ok(Selector::Paths(paths))
            }
        }
    }
}

impl Store {
    /// The view `s` selects. A run that is not there is `no run named R`; paths with nothing
    /// recorded under any of them, or one of them with nothing and not on disk, `nothing recorded
    /// under P`.
    pub fn view(&self, s: &Selector) -> anyhow::Result<Run> {
        match s {
            Selector::Newest => match self.newest_scan()? {
                Some(scan) => Ok(self.run_view(&scan)?),
                None => bail!("no runs yet"),
            },
            Selector::NewestFolders => match self.newest_scan()? {
                Some(scan) => self.folders_view(&scan),
                None => bail!("no runs yet"),
            },
            Selector::Run(name) => match self.scan_named(name)? {
                Some(scan) => Ok(self.run_view(&scan)?),
                None => bail!("no run named {name}"),
            },
            Selector::Paths(paths) => self.paths_view(paths),
        }
    }

    /// A run's view: each file it named, in the order it named them, as it is now: its current
    /// checks and their findings, each finding's current decision and applied mark, and its latest
    /// attempt when that failed. Two runs that share a file show it the same. Its cost is the
    /// run's own LLM calls.
    pub fn run_view(&self, scan: &ScanRow) -> rusqlite::Result<Run> {
        let tx = self.conn.unchecked_transaction()?;
        start_showing(&tx)?;
        tx.execute(
            "INSERT INTO temp.shown(path, pos) SELECT path, rowid FROM scan_files WHERE scan = ?1",
            [scan.id],
        )?;
        let mut run = shown(&tx)?;
        run.name.clone_from(&scan.name);
        run.header = Some(scan.header.clone());
        add_calls(
            &tx,
            &mut run,
            &format!("SELECT {CALL_COLUMNS} FROM usage WHERE scan = ?1 ORDER BY id"),
            params![scan.id],
        )?;
        tx.commit()?;
        Ok(run)
    }

    /// One file as a view shows it (see [`Store::run_view`]), with no name, header or cost: what
    /// review's screen reads back when a scan saves the file, or a decision finds one of its
    /// findings replaced. A file with nothing recorded has no record and no findings.
    pub fn file_view(&self, path: &str) -> rusqlite::Result<Run> {
        self.read_file(path, shown)
    }

    /// The current file and the findings that replaced a line with an explicit layout approval,
    /// from the same snapshot.
    pub(crate) fn rechecked_file(&self, path: &str) -> rusqlite::Result<(Run, HashSet<u64>)> {
        self.read_file(path, |tx| Ok((shown(tx)?, layout_replacements(tx, path)?)))
    }

    /// Every decided finding of the files' current checks, and of the older ones those whose fix is
    /// in the file: a later check finds such a line no more, but what was decided on it is done.
    pub fn decided_findings(&self) -> rusqlite::Result<Vec<DecidedFinding>> {
        let mut stmt = self.conn.prepare(&format!(
            r#"SELECT {FINDING_COLUMNS}, d.finding, d.state, d.edited, d.at, d.ass_layout,
                      d.retime_skipped, c.size, c.replaced_by IS NULL AND c.error IS NULL AS current,
                      (SELECT at FROM applied WHERE finding = f.id
                       ORDER BY rtrim(at, 'Z') DESC LIMIT 1) AS applied
               FROM findings f JOIN checks c ON c.id = f."check"
               JOIN decisions d ON d.id = (SELECT MAX(id) FROM decisions WHERE finding = f.id)
               WHERE current OR applied IS NOT NULL
               ORDER BY f.id"#
        ))?;
        stmt.query_map([], |r| {
            let applied: Option<String> = r.get(20)?;
            Ok(DecidedFinding {
                finding: finding(r)?,
                decision: decision(r, 12)?,
                size: r.get(18)?,
                current: r.get(19)?,
                applied: applied.map(|_| time(r, 20)).transpose()?,
            })
        })?
        .collect()
    }

    fn read_file<T>(
        &self,
        path: &str,
        read: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T> {
        let tx = self.conn.unchecked_transaction()?;
        start_showing(&tx)?;
        tx.execute("INSERT INTO temp.shown(path, pos) VALUES (?1, 0)", [path])?;
        let view = read(&tx)?;
        tx.commit()?;
        Ok(view)
    }

    /// The view of `paths`: as a run's, of every file with a check that is one of `paths`, or
    /// under one, by path. Which of the two a path is comes from what is recorded, not from the
    /// disk: a folder that is not there now still names its files. Its cost is those files' LLM
    /// calls in the scans that made their current LLM checks. Named by the paths, quoted, as
    /// `subcheck` takes them back.
    pub fn paths_view(&self, paths: &[PathBuf]) -> anyhow::Result<Run> {
        let shown: Vec<(PathBuf, bool)> = paths.iter().map(|p| (p.clone(), false)).collect();
        self.shown_paths(&shown)
    }

    /// The folders that hold the files `scan` named, as a paths view: every file recorded under
    /// them, whichever runs checked them. They are folders whether or not they are on disk now.
    pub fn folders_view(&self, scan: &ScanRow) -> anyhow::Result<Run> {
        let files = self.scan_files(scan.id)?;
        let shown: Vec<(PathBuf, bool)> = folders(&files).into_iter().map(|f| (f, true)).collect();
        self.shown_paths(&shown)
    }

    /// Folder view for an opening scan: includes existing checks under `scan`'s folders plus
    /// `scan_files` paths before any new checks are saved, returning an empty `Run` instead of
    /// failing when nothing is recorded yet.
    pub fn opening_folders_view(&self, scan: &ScanRow) -> anyhow::Result<Run> {
        let files = self.scan_files(scan.id)?;
        let folders = folders(&files);
        let tx = self.conn.unchecked_transaction()?;
        start_showing(&tx)?;
        for folder in &folders {
            insert_under_checks(&tx, folder)?;
        }
        tx.execute(
            "INSERT OR IGNORE INTO temp.shown(path, pos)
             SELECT path, rowid FROM scan_files WHERE scan = ?1",
            [scan.id],
        )?;
        let mut run = shown(&tx)?;
        run.name = shell_quoted_paths(&folders);
        run.of_paths = true;
        run.paths = folders;
        add_paths_calls(&tx, &mut run)?;
        tx.commit()?;
        Ok(run)
    }

    fn scan_files(&self, scan_id: i64) -> rusqlite::Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT path FROM scan_files WHERE scan = ?1 ORDER BY rowid")?;
        stmt.query_map([scan_id], |r| r.get::<_, String>(0))?
            .collect()
    }

    /// Every file recorded under `folder`, as a paths view, whether or not it is on disk now: one
    /// of [`Store::show_folders`], by its path.
    pub fn folder_view(&self, folder: &Path) -> anyhow::Result<Run> {
        self.shown_paths(&[(folder.to_path_buf(), true)])
    }

    /// The show folders, for a UI to open one of: the folders that hold the files every run named,
    /// each run's as [`Store::folders_view`] takes them, and across runs as within one, a folder
    /// inside another of them left out, as that one covers it. Newest first, by the newest run
    /// that named a file under each; each with how many of the findings recorded under it are
    /// pending, as its view counts them.
    pub fn show_folders(&self) -> rusqlite::Result<Vec<ShowFolder>> {
        let mut named = self
            .conn
            .prepare("SELECT path FROM scan_files WHERE scan = ?1 ORDER BY rowid")?;
        let mut files = Vec::new();
        for scan in self.scans_newest_first()? {
            for path in named.query_map([scan.id], |r| r.get::<_, String>(0))? {
                files.push(path?);
            }
        }
        // A folder goes where the first file under it is: a newer run may name only a file in a
        // folder inside it.
        let mut shown: Vec<(usize, PathBuf)> = folders(&files)
            .into_iter()
            .map(|f| (files.iter().position(|p| Path::new(p).starts_with(&f)), f))
            .map(|(first, f)| (first.unwrap_or(usize::MAX), f))
            .collect();
        shown.sort();
        let mut pending = self.conn.prepare(
            "SELECT COUNT(*) FROM checks c JOIN findings f ON f.\"check\" = c.id
             WHERE c.replaced_by IS NULL AND c.error IS NULL AND c.path >= ?1 AND c.path < ?2
                 AND COALESCE((SELECT d.state FROM decisions d WHERE d.finding = f.id
                               ORDER BY d.id DESC LIMIT 1), 'pending') = 'pending'",
        )?;
        shown
            .into_iter()
            .map(|(_, path)| {
                let (from, to) = under(&path);
                let n: i64 = pending.query_row(params![from, to], |r| r.get(0))?;
                Ok(ShowFolder {
                    path,
                    to_review: usize::try_from(n).unwrap_or(0),
                })
            })
            .collect()
    }

    /// The paths view of `paths`, each with whether it is known to be a folder (every file
    /// recorded under it) or may be either (the file recorded at it, and every file under it:
    /// only one of the two finds anything, unless a folder has taken a recorded file's place).
    fn shown_paths(&self, paths: &[(PathBuf, bool)]) -> anyhow::Result<Run> {
        let tx = self.conn.unchecked_transaction()?;
        start_showing(&tx)?;
        let mut missing = Vec::new();
        for (p, folder) in paths {
            insert_under_checks(&tx, p)?;
            if !*folder {
                let text = p.to_string_lossy();
                tx.execute(
                    "INSERT OR IGNORE INTO temp.shown(path, pos)
                     SELECT DISTINCT path, 0 FROM checks WHERE path = ?1",
                    [&text],
                )?;
                // Asked of the table, not of the inserts, which add nothing for a path that an
                // earlier one covers.
                let (from, to) = under(p);
                let recorded: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM temp.shown
                                    WHERE path = ?1 OR (path >= ?2 AND path < ?3))",
                    params![text, from, to],
                    |r| r.get(0),
                )?;
                if !recorded && !disk::is_there(p) {
                    missing.push(p.clone());
                }
            }
        }
        let path_list: Vec<PathBuf> = paths.iter().map(|(p, _)| p.clone()).collect();
        let named = shell_quoted_paths(&path_list);
        let any: i64 = tx.query_row("SELECT COUNT(*) FROM temp.shown", [], |r| r.get(0))?;
        if any == 0 {
            bail!("nothing recorded under {named}");
        }
        // Most likely mistyped: shown without it, the view would pass for all that was asked for,
        // and `apply` would leave its files out in silence.
        if !missing.is_empty() {
            bail!("nothing recorded under {}", shell_quoted_paths(&missing));
        }
        let mut run = shown(&tx)?;
        run.name = named;
        run.of_paths = true;
        run.paths = path_list;
        add_paths_calls(&tx, &mut run)?;
        tx.commit()?;
        Ok(run)
    }
}

fn insert_under_checks(tx: &Transaction, dir: &Path) -> rusqlite::Result<()> {
    let (from, to) = under(dir);
    tx.execute(
        "INSERT OR IGNORE INTO temp.shown(path, pos)
         SELECT DISTINCT path, 0 FROM checks WHERE path >= ?1 AND path < ?2",
        params![from, to],
    )?;
    Ok(())
}

fn shell_quoted_paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| shell_quote(&p.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn add_paths_calls(tx: &Transaction, run: &mut Run) -> rusqlite::Result<()> {
    add_calls(
        tx,
        run,
        &format!(
            "SELECT {CALL_COLUMNS} FROM usage WHERE id IN (
                 SELECT u.id FROM temp.shown s
                 JOIN checks c ON c.path = s.path AND c.kind = 'llm'
                     AND c.replaced_by IS NULL AND c.error IS NULL
                 JOIN usage u ON u.scan = c.scan AND u.path = c.path)
             ORDER BY id"
        ),
        params![],
    )
}

/// A layout belongs to the old finding, but even a changed suggestion for the same styled line
/// needs fresh review. Use the exact predecessor check and its latest decisions.
pub(super) fn layout_replacements(
    tx: &Transaction<'_>,
    path: &str,
) -> rusqlite::Result<HashSet<u64>> {
    tx.prepare_cached(
        r#"SELECT n.id FROM checks old
           JOIN checks current ON current.id = old.replaced_by
           JOIN findings f ON f."check" = old.id
           JOIN decisions d ON d.id = (SELECT MAX(id) FROM decisions WHERE finding = f.id)
           JOIN findings n ON n."check" = current.id
                           AND n.style = f.style AND n.original = f.original
           WHERE old.path = ?1 AND current.replaced_by IS NULL
             AND d.ass_layout IS NOT NULL AND d.state != 'pending'"#,
    )?
    .query_map([path], |r| r.get(0))?
    .collect()
}

/// A finding with the latest decision on it ([`Store::decided_findings`]).
#[derive(Debug, Clone, PartialEq)]
pub struct DecidedFinding {
    pub finding: Finding,
    /// Pending, when a decision was taken back.
    pub decision: Decision,
    /// The size of the file its check was made of, which another kind of check can have found
    /// changed since.
    pub size: u64,
    /// Its check is current, so that a view shows it.
    pub current: bool,
    /// When its fix was put in the file last, or found there.
    pub applied: Option<Timestamp>,
}

/// A show folder ([`Store::show_folders`]): its path, and how many of the findings recorded under
/// it are pending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShowFolder {
    pub path: PathBuf,
    pub to_review: usize,
}

/// The paths under folder `dir`, as the range of text they sort in: every path that starts
/// `dir/`, from `dir/` up to `dir0`, `0` being the character after `/`. (`LIKE` would take a `_`
/// in the path for any character.)
fn under(dir: &Path) -> (String, String) {
    let text = dir.to_string_lossy();
    let dir = text.trim_end_matches('/');
    (format!("{dir}/"), format!("{dir}0"))
}

/// The folders that hold `files`, in the order of the files, each once; a folder inside another of
/// them is left out, as that one covers it.
fn folders(files: &[String]) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = Vec::new();
    for f in files {
        if let Some(dir) = Path::new(f).parent()
            && !all.iter().any(|d| d == dir)
        {
            all.push(dir.to_path_buf());
        }
    }
    all.iter()
        .filter(|d| !all.iter().any(|o| o != *d && d.starts_with(o)))
        .cloned()
        .collect()
}

/// An empty `temp.shown`: the paths a view shows, with the order to show them in.
fn start_showing(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS shown(path TEXT PRIMARY KEY, pos INTEGER NOT NULL);
         DELETE FROM temp.shown;",
    )
}

/// A finding's columns, of `findings f`, in the order [`finding`] reads them.
pub(super) const FINDING_COLUMNS: &str = "f.id, f.path, f.style, f.original, f.suggestion, \
     f.reason, f.source, f.occurrences, f.\"before\", f.\"after\", f.timing, f.retime";

/// The files in `temp.shown` as a view shows them, in its order (see [`Store::run_view`]): no
/// name, header or cost yet.
fn shown(tx: &Transaction) -> rusqlite::Result<Run> {
    let mut run = Run::default();
    let mut at: HashMap<String, usize> = HashMap::new();
    // Each file's current checks, oldest first, then its latest attempt if that failed, merged as
    // review's model takes a scan's records. By their times, not their IDs, which an import gives
    // as the checks come in; without its Z, which sorts after a fraction, a time's text sorts as
    // the time does.
    let mut files = tx.prepare(
        "SELECT c.path, c.kind, c.size, c.mtime, c.lines, c.tracks, c.truncated, c.error
         FROM temp.shown s JOIN checks c ON c.path = s.path
         WHERE (c.replaced_by IS NULL AND c.error IS NULL)
             OR (c.error IS NOT NULL
                 AND NOT EXISTS (SELECT 1 FROM checks n WHERE n.path = c.path
                                 AND (rtrim(n.at, 'Z'), n.id) > (rtrim(c.at, 'Z'), c.id)))
         ORDER BY s.pos, s.path, c.error IS NOT NULL, rtrim(c.at, 'Z'), c.id",
    )?;
    for f in files.query_map([], file_record)? {
        let f = f?;
        if let Some(&i) = at.get(&f.path) {
            run.files[i].merge(f);
        } else {
            at.insert(f.path.clone(), run.files.len());
            run.files.push(f);
        }
    }
    let current = "FROM temp.shown s
         JOIN checks c ON c.path = s.path AND c.replaced_by IS NULL AND c.error IS NULL
         JOIN findings f ON f.\"check\" = c.id";
    let mut findings = tx.prepare(&format!(
        "SELECT {FINDING_COLUMNS} {current} ORDER BY s.pos, s.path, f.id"
    ))?;
    for f in findings.query_map([], finding)? {
        run.findings.push(f?);
    }
    let mut decisions = tx.prepare(&format!(
        "SELECT d.finding, d.state, d.edited, d.at, d.ass_layout, d.retime_skipped {current}
         JOIN decisions d ON d.finding = f.id ORDER BY d.id"
    ))?;
    for d in decisions.query_map([], |r| decision(r, 0))? {
        let d = d?;
        run.decisions.insert(d.finding, d);
    }
    let mut applied = tx.prepare(&format!(
        "SELECT a.finding {current} JOIN applied a ON a.finding = f.id"
    ))?;
    for a in applied.query_map([], |r| r.get(0))? {
        run.applied.insert(a?);
    }
    Ok(run)
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct LayoutRecord<T> {
    pub version: u32,
    #[serde(flatten)]
    pub layout: T,
}

pub(super) const LAYOUT_VERSION: u32 = 1;

/// A decision's columns starting at `i`: finding, state, edited, at, ass_layout, retime_skipped.
pub(super) fn decision(r: &Row, i: usize) -> rusqlite::Result<Decision> {
    let layout = nullable_json::<LayoutRecord<super::AssLayout>>(r, i + 4)?;
    if let Some(record) = &layout
        && record.version != LAYOUT_VERSION
    {
        return Err(rusqlite::Error::FromSqlConversionFailure(
            i + 4,
            Type::Text,
            format!("unsupported ASS layout version {}", record.version).into(),
        ));
    }
    let retime_skipped = nullable_json::<Vec<usize>>(r, i + 5)?.unwrap_or_default();
    Ok(Decision {
        finding: r.get(i)?,
        state: state_of(r, i + 1)?,
        edited: r.get(i + 2)?,
        at: time(r, i + 3)?,
        layout: layout.map(|record| record.layout),
        retime_skipped,
    })
}

/// Add the cost of the LLM calls `sql` selects, by [`CALL_COLUMNS`].
fn add_calls(tx: &Transaction, run: &mut Run, sql: &str, p: impl Params) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare(sql)?;
    for c in stmt.query_map(p, call)? {
        run.spent.add(c?.usage.as_ref());
    }
    Ok(())
}

/// A `checks` row as a file record of that one check: of no check when it is a failed attempt.
pub(super) fn file_record(r: &Row) -> rusqlite::Result<FileRecord> {
    let error: Option<String> = r.get(7)?;
    let checks = if error.is_some() {
        Vec::new()
    } else {
        vec![check_of(r, 1)?]
    };
    Ok(FileRecord {
        path: r.get(0)?,
        size: r.get(2)?,
        mtime: time(r, 3)?,
        error,
        tracks: from_json(r, 5)?,
        lines: r.get(4)?,
        truncated: nullable_json(r, 6)?,
        checks,
    })
}

pub(super) fn finding(r: &Row) -> rusqlite::Result<Finding> {
    Ok(Finding {
        id: r.get(0)?,
        file: r.get(1)?,
        style: r.get(2)?,
        original: r.get(3)?,
        suggestion: r.get(4)?,
        reason: r.get(5)?,
        source: r.get(6)?,
        occurrences: from_json(r, 7)?,
        before: from_json(r, 8)?,
        after: from_json(r, 9)?,
        timing: nullable_json(r, 10)?,
        retime: nullable_json(r, 11)?.map(Box::new),
    })
}

/// Column `i` of `r`, a nested value that may be null.
fn nullable_json<T: DeserializeOwned>(r: &Row, i: usize) -> rusqlite::Result<Option<T>> {
    match r.get::<_, Option<String>>(i)? {
        Some(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| rusqlite::Error::FromSqlConversionFailure(i, Type::Text, Box::new(e))),
        None => Ok(None),
    }
}

fn check_of(r: &Row, i: usize) -> rusqlite::Result<Check> {
    let text: String = r.get(i)?;
    match text.as_str() {
        "llm" => Ok(Check::Llm),
        "timing" => Ok(Check::Timing),
        "asr" => Ok(Check::Asr),
        other => Err(rusqlite::Error::FromSqlConversionFailure(
            i,
            Type::Text,
            format!("no check is called {other}").into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Usage;
    use crate::store::write::tests::{at, attempt, decision, header, llm, store, track, typo};
    use crate::store::{Applied, CheckedWith, LlmCall, Made, State};

    /// Save an LLM check of `path` by `scan` with a finding per (original, suggestion).
    fn checked(store: &mut Store, scan: &ScanRow, path: &str, typos: &[(&str, &str)]) -> Vec<u64> {
        let tracks = [track("cues")];
        let findings = typos.iter().map(|(o, s)| typo(path, o, s)).collect();
        let saved = store
            .save(
                &attempt(scan.id, path, &tracks, "2026-10-17T10:01:00Z"),
                vec![Made {
                    with: llm(),
                    lines: 4,
                    findings,
                }],
            )
            .unwrap();
        saved.findings.iter().map(|f| f.id).collect()
    }

    fn call(path: &str, cost: f64) -> LlmCall {
        LlmCall {
            file: path.into(),
            lines: 4,
            usage: Some(Usage {
                input_tokens: 1000,
                output_tokens: 10,
                cost_usd: Some(cost),
                ..Usage::default()
            }),
        }
    }

    fn paths(run: &Run) -> Vec<&str> {
        run.files.iter().map(|f| f.path.as_str()).collect()
    }

    fn found(run: &Run) -> Vec<(u64, &str)> {
        run.findings
            .iter()
            .map(|f| (f.id, f.original.as_str()))
            .collect()
    }

    #[test]
    fn a_runs_view_shows_every_file_it_named_as_it_is_now() {
        let (_dir, mut store) = store();
        let (a, b, c) = ("/m/E01.mkv", "/m/E02.mkv", "/m/E03.mkv");
        let first = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[a.into(), b.into()])
            .unwrap();
        checked(&mut store, &first, a, &[("befor", "before")]);
        checked(&mut store, &first, b, &[("trough", "through")]);
        // The second scan names A, unchanged and skipped, and checks C.
        let second = store
            .begin_scan(&header("2026-10-17T11:00:00Z"), &[c.into(), a.into()])
            .unwrap();
        checked(&mut store, &second, c, &[("teh", "the")]);
        let view = store.run_view(&second).unwrap();
        assert_eq!(view.name, second.name);
        assert_eq!(view.header.as_ref(), Some(&second.header));
        assert_eq!(paths(&view), [c, a]);
        assert_eq!(found(&view), [(3, "teh"), (1, "befor")]);
        // A checked again by the second scan: both runs show its new findings, and a decision on
        // them, alike.
        let again = checked(
            &mut store,
            &second,
            a,
            &[("befor", "before"), ("Ihave", "I have")],
        );
        store
            .decide(&[decision(again[1], State::Rejected, None)])
            .unwrap();
        let (one, two) = (
            store.run_view(&first).unwrap(),
            store.run_view(&second).unwrap(),
        );
        assert_eq!(found(&one), [(4, "befor"), (5, "Ihave"), (2, "trough")]);
        assert_eq!(found(&two), [(3, "teh"), (4, "befor"), (5, "Ihave")]);
        assert_eq!(one.state_of(5), State::Rejected);
        assert_eq!(two.state_of(5), State::Rejected);
        assert_eq!(one.files[0], two.files[1]);
    }

    #[test]
    fn a_paths_view_has_a_named_file_or_every_file_under_a_named_directory() {
        let dir = tempfile::tempdir().unwrap();
        let show = dir.path().join("Show");
        let near = dir.path().join("Show_2");
        std::fs::create_dir_all(show.join("Specials")).unwrap();
        std::fs::create_dir_all(&near).unwrap();
        let under = |d: &Path, name: &str| d.join(name).to_string_lossy().into_owned();
        let (e01, sp, e02) = (
            under(&show, "E01.mkv"),
            under(&show, "Specials/SP1.mkv"),
            under(&near, "E02.mkv"),
        );
        let (_db, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[])
            .unwrap();
        for p in [&e02, &sp, &e01] {
            checked(&mut store, &scan, p, &[("befor", "before")]);
        }
        let view = store.paths_view(std::slice::from_ref(&show)).unwrap();
        // By path; a directory of a name that starts the same is no part of it.
        assert_eq!(paths(&view), [e01.as_str(), sp.as_str()]);
        assert_eq!(view.header, None);
        assert_eq!(view.name, shell_quote(&show.to_string_lossy()));
        assert_eq!(view.called(), view.name);
        assert_eq!(view.paths, std::slice::from_ref(&show));
        assert_eq!(view.shown_name(), "Show");
        assert_eq!(
            store.run_view(&scan).unwrap().called(),
            format!("run {}", scan.name)
        );
        let file = store.paths_view(&[PathBuf::from(&e02)]).unwrap();
        assert_eq!(paths(&file), [e02.as_str()]);
        let both = store
            .paths_view(&[PathBuf::from(&e02), show.clone()])
            .unwrap();
        assert_eq!(both.files.len(), 3);
        let nothing = dir.path().join("Nothing");
        std::fs::create_dir(&nothing).unwrap();
        let e = store
            .paths_view(std::slice::from_ref(&nothing))
            .unwrap_err();
        assert_eq!(
            e.to_string(),
            format!(
                "nothing recorded under {}",
                shell_quote(&nothing.to_string_lossy())
            )
        );
    }

    #[test]
    fn a_directory_matches_only_the_paths_under_it() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        // Neighbours of `Show` in sort order: `!` and `-` sort below `/`, `0` and `_` above it,
        // and `%`, `_` and `[` are special in a `LIKE`.
        let names = ["Show", "Show!", "Show-S2", "Show%_[x]"];
        let mut recorded = Vec::new();
        for n in names {
            std::fs::create_dir_all(base.join(n)).unwrap();
            recorded.push(base.join(n).join("E01.mkv").to_string_lossy().into_owned());
        }
        let (_db, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[])
            .unwrap();
        for p in &recorded {
            checked(&mut store, &scan, p, &[("befor", "before")]);
        }
        for (n, file) in names.iter().zip(&recorded) {
            let view = store.paths_view(&[base.join(n)]).unwrap();
            assert_eq!(paths(&view), [file.as_str()], "{n}");
        }
        // A trailing slash names the same directory.
        let slash = format!("{}/", base.join("Show").display());
        let view = store.paths_view(&[PathBuf::from(slash)]).unwrap();
        assert_eq!(paths(&view), [recorded[0].as_str()]);
    }

    #[test]
    fn a_path_with_dot_or_dotdot_names_the_same_files() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        std::fs::create_dir_all(base.join("x")).unwrap();
        std::fs::create_dir_all(base.join("Show")).unwrap();
        std::fs::write(base.join("Show/E01.mkv"), "").unwrap();
        let e01 = base.join("Show/E01.mkv").to_string_lossy().into_owned();
        let (_db, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[])
            .unwrap();
        checked(&mut store, &scan, &e01, &[("befor", "before")]);
        for odd in ["x/../Show", "Show/.", "x/../Show/E01.mkv"] {
            let arg = base.join(odd).to_string_lossy().into_owned();
            let Selector::Paths(parsed) = Selector::parse(&[arg]).unwrap() else {
                panic!("{odd} is no path");
            };
            let view = store.paths_view(&parsed).unwrap();
            assert_eq!(paths(&view), [e01.as_str()], "{odd}");
        }
    }

    #[test]
    fn a_failed_attempt_followed_by_a_successful_check_shows_the_check() {
        let (_dir, mut store) = store();
        let a = "/m/E01.mkv";
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[a.into()])
            .unwrap();
        let tracks = [track("cues")];
        store
            .fail(
                &attempt(scan.id, a, &tracks, "2026-10-17T10:30:00Z"),
                &[(llm(), 4)],
                "LLM: boom",
            )
            .unwrap();
        // A later attempt made only the timing check, and it succeeded.
        let ok = store
            .save(
                &attempt(scan.id, a, &tracks, "2026-10-17T11:00:00Z"),
                vec![Made {
                    with: CheckedWith::timing(&["eng".into()], 1),
                    lines: 4,
                    findings: vec![typo(a, "teh", "the")],
                }],
            )
            .unwrap();
        for view in [
            store.run_view(&scan).unwrap(),
            store.paths_view(&[PathBuf::from(a)]).unwrap(),
        ] {
            assert_eq!(view.files.len(), 1);
            assert_eq!(view.files[0].error, None);
            assert_eq!(view.files[0].checks, [Check::Timing]);
            assert_eq!(found(&view), [(ok.findings[0].id, "teh")]);
        }
    }

    #[test]
    fn the_latest_decision_wins_and_an_undo_is_a_row_of_its_own() {
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &["/m/E01.mkv".into()])
            .unwrap();
        checked(&mut store, &scan, "/m/E01.mkv", &[("befor", "before")]);
        store
            .decide(&[decision(1, State::Accepted, Some("before!"))])
            .unwrap();
        store.decide(&[decision(1, State::Rejected, None)]).unwrap();
        let view = store.run_view(&scan).unwrap();
        assert_eq!(view.state_of(1), State::Rejected);
        // An undo back to pending.
        store.decide(&[decision(1, State::Pending, None)]).unwrap();
        let view = store.run_view(&scan).unwrap();
        assert_eq!(view.state_of(1), State::Pending);
        assert_eq!(view.decisions[&1], decision(1, State::Pending, None));
    }

    #[test]
    fn applied_marks_show_and_each_view_costs_its_own_calls() {
        let (_dir, mut store) = store();
        let (a, b) = ("/m/E01.mkv", "/m/E02.mkv");
        let first = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[a.into(), b.into()])
            .unwrap();
        checked(&mut store, &first, a, &[("befor", "before")]);
        checked(&mut store, &first, b, &[("trough", "through")]);
        store
            .add_usage(first.id, &[call(a, 1.0), call(b, 2.0)])
            .unwrap();
        store
            .mark_applied(
                &[Applied {
                    finding: 2,
                    at: at("2026-10-17T12:00:00Z"),
                }],
                None,
            )
            .unwrap();
        let view = store.run_view(&first).unwrap();
        assert_eq!(view.applied, [2].into());
        assert_eq!((view.spent.calls, view.spent.cost_usd), (2, 3.0));
        // A checked again by a second scan, with a call of its own.
        let second = store
            .begin_scan(&header("2026-10-17T11:00:00Z"), &[a.into()])
            .unwrap();
        checked(&mut store, &second, a, &[("befor", "before")]);
        store.add_usage(second.id, &[call(a, 4.0)]).unwrap();
        let view = store.run_view(&first).unwrap();
        assert_eq!((view.spent.calls, view.spent.cost_usd), (2, 3.0));
        // The paths view of both files: A's calls from the scan that made its current check,
        // and B's.
        let both = store
            .paths_view(&[PathBuf::from(a), PathBuf::from(b)])
            .unwrap();
        assert_eq!((both.spent.calls, both.spent.cost_usd), (2, 6.0));
        assert_eq!(both.applied, [2].into());
    }

    #[test]
    fn a_file_whose_latest_attempt_failed_shows_failed_over_its_findings() {
        let (_dir, mut store) = store();
        let (a, b) = ("/m/E01.mkv", "/m/E02.mkv");
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[a.into(), b.into()])
            .unwrap();
        let tracks = [track("cues")];
        checked(&mut store, &scan, a, &[("befor", "before")]);
        store
            .fail(
                &attempt(scan.id, a, &tracks, "2026-10-17T11:00:00Z"),
                &[(llm(), 4)],
                "LLM: boom",
            )
            .unwrap();
        store
            .fail(
                &attempt(scan.id, b, &[], "2026-10-17T11:00:00Z"),
                &[(llm(), 0)],
                "cannot read",
            )
            .unwrap();
        let view = store.run_view(&scan).unwrap();
        let shown: Vec<(&str, Option<&str>, &[Check])> = view
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.error.as_deref(), f.checks.as_slice()))
            .collect();
        assert_eq!(
            shown,
            [
                (a, Some("LLM: boom"), [Check::Llm].as_slice()),
                (b, Some("cannot read"), [].as_slice()),
            ]
        );
        assert_eq!(found(&view), [(1, "befor")]);
        assert_eq!(view.files[0].tracks, tracks);
        // Checked again, it is no longer failed.
        let again = Made {
            with: llm(),
            lines: 4,
            findings: vec![typo(a, "befor", "before")],
        };
        store
            .save(
                &attempt(scan.id, a, &tracks, "2026-10-17T12:00:00Z"),
                vec![again],
            )
            .unwrap();
        let view = store.run_view(&scan).unwrap();
        assert_eq!(view.files[0].error, None);
        let timing = CheckedWith::timing(&["eng".into()], 1);
        assert!(
            !store
                .is_fresh(b, 10, at("2026-10-17T10:00:00Z"), &timing)
                .unwrap()
        );
    }

    #[test]
    fn the_newest_runs_folders_are_every_file_recorded_where_its_files_sit() {
        let (_db, mut store) = store();
        assert_eq!(
            store
                .view(&Selector::NewestFolders)
                .unwrap_err()
                .to_string(),
            "no runs yet"
        );
        let (e01, e02, sp, s2) = (
            "/m/S1/E01.mkv",
            "/m/S1/E02.mkv",
            "/m/S1/Specials/SP1.mkv",
            "/m/S2/E01.mkv",
        );
        let first = store
            .begin_scan(
                &header("2026-10-17T10:00:00Z"),
                &[e01.into(), e02.into(), sp.into(), s2.into()],
            )
            .unwrap();
        for p in [e01, e02, sp, s2] {
            checked(&mut store, &first, p, &[("befor", "before")]);
        }
        // The newest run names a file in S1's Specials and one in S1: S1 covers both. Its folders
        // are not on disk, and are folders all the same.
        let second = store
            .begin_scan(&header("2026-10-17T11:00:00Z"), &[sp.into(), e02.into()])
            .unwrap();
        checked(&mut store, &second, e02, &[("trough", "through")]);
        let view = store.view(&Selector::NewestFolders).unwrap();
        assert!(view.of_paths);
        assert_eq!(view.paths, [PathBuf::from("/m/S1")]);
        assert_eq!(view.name, "'/m/S1'");
        assert_eq!(view.shown_name(), "S1");
        // Every file recorded under S1, the first run's E01 too.
        assert_eq!(paths(&view), [e01, e02, sp]);
        // The newest run itself is still there.
        let newest = store.view(&Selector::Newest).unwrap();
        assert_eq!(paths(&newest), [sp, e02]);
        assert_eq!(newest.shown_name(), format!("run {}", second.name));
        // Two folders, in the order the run named their files.
        store
            .begin_scan(&header("2026-10-17T12:00:00Z"), &[s2.into(), e01.into()])
            .unwrap();
        let view = store.view(&Selector::NewestFolders).unwrap();
        assert_eq!(view.paths, [PathBuf::from("/m/S2"), PathBuf::from("/m/S1")]);
        assert_eq!(view.shown_name(), "S2 +1");
        assert_eq!(view.files.len(), 4);
    }

    /// Each show folder's path and count.
    fn shelf(store: &Store) -> Vec<(String, usize)> {
        store
            .show_folders()
            .unwrap()
            .into_iter()
            .map(|f| (f.path.to_string_lossy().into_owned(), f.to_review))
            .collect()
    }

    // One per show: a run's folders, and a folder inside another left out across runs too; a
    // folder whose name starts as another's is a show of its own. Newest first by the newest run
    // that named a file under it, which can name only a file in a folder inside it.
    #[test]
    fn the_show_folders_are_every_runs_folders_newest_first_with_what_is_pending() {
        let (_db, mut store) = store();
        assert_eq!(shelf(&store), []);
        let (e01, sp, near, s2) = (
            "/m/S1/E01.mkv",
            "/m/S1/Specials/SP1.mkv",
            "/m/S1 Season 2/E01.mkv",
            "/m/S2/E01.mkv",
        );
        let first = store
            .begin_scan(
                &header("2026-10-17T10:00:00Z"),
                &[e01.into(), sp.into(), s2.into()],
            )
            .unwrap();
        let ids = checked(
            &mut store,
            &first,
            e01,
            &[("befor", "before"), ("teh", "the")],
        );
        checked(&mut store, &first, sp, &[("trough", "through")]);
        checked(&mut store, &first, s2, &[("adn", "and")]);
        let second = store
            .begin_scan(&header("2026-10-17T11:00:00Z"), &[near.into()])
            .unwrap();
        checked(&mut store, &second, near, &[("wiht", "with")]);
        store
            .decide(&[decision(ids[0], State::Accepted, None)])
            .unwrap();
        assert_eq!(
            shelf(&store),
            [
                ("/m/S1 Season 2".into(), 1),
                ("/m/S1".into(), 2),
                ("/m/S2".into(), 1)
            ]
        );
        store
            .begin_scan(&header("2026-10-17T12:00:00Z"), &[sp.into()])
            .unwrap();
        assert_eq!(
            shelf(&store),
            [
                ("/m/S1".into(), 2),
                ("/m/S1 Season 2".into(), 1),
                ("/m/S2".into(), 1)
            ]
        );
        // Its view, not on disk: every file recorded under it, as the newest run's folders are.
        let view = store.folder_view(Path::new("/m/S1")).unwrap();
        assert_eq!(paths(&view), [e01, sp]);
        assert_eq!(view.shown_name(), "S1");
    }

    // A folder's count is what its view counts as pending: each finding's latest decision, the
    // findings of each file's current check alone, a file whose latest attempt failed still
    // counting its check's.
    #[test]
    fn a_show_folders_count_is_what_its_view_has_pending() {
        let (_db, mut store) = store();
        let (a, b, c) = ("/m/S1/E01.mkv", "/m/S1/E02.mkv", "/m/S1/E03.mkv");
        let scan = store
            .begin_scan(
                &header("2026-10-17T10:00:00Z"),
                &[a.into(), b.into(), c.into()],
            )
            .unwrap();
        let ids = checked(&mut store, &scan, a, &[("befor", "before"), ("teh", "the")]);
        checked(&mut store, &scan, b, &[("trough", "through")]);
        checked(
            &mut store,
            &scan,
            b,
            &[("trough", "through"), ("adn", "and")],
        );
        checked(&mut store, &scan, c, &[("wiht", "with")]);
        store
            .fail(
                &attempt(scan.id, c, &[track("cues")], "2026-10-17T11:00:00Z"),
                &[(llm(), 4)],
                "LLM: boom",
            )
            .unwrap();
        store
            .decide(&[decision(ids[0], State::Rejected, None)])
            .unwrap();
        store
            .decide(&[decision(ids[0], State::Pending, None)])
            .unwrap();
        store
            .decide(&[decision(ids[1], State::Accepted, None)])
            .unwrap();
        let view = store.folder_view(Path::new("/m/S1")).unwrap();
        let pending = view
            .findings
            .iter()
            .filter(|f| view.state_of(f.id) == State::Pending)
            .count();
        assert_eq!(pending, 4);
        assert_eq!(shelf(&store), [("/m/S1".into(), pending)]);
    }

    // As within one run: a run that names a file in the folder above the shows makes that folder
    // their one entry, as it covers them.
    #[test]
    fn a_file_in_the_folder_above_the_shows_makes_that_folder_their_one_entry() {
        let (_db, mut store) = store();
        store
            .begin_scan(
                &header("2026-10-17T10:00:00Z"),
                &["/m/S1/E01.mkv".into(), "/m/S2/E01.mkv".into()],
            )
            .unwrap();
        assert_eq!(shelf(&store), [("/m/S1".into(), 0), ("/m/S2".into(), 0)]);
        store
            .begin_scan(&header("2026-10-17T09:00:00Z"), &["/m/extra.mkv".into()])
            .unwrap();
        assert_eq!(shelf(&store), [("/m".into(), 0)]);
    }

    #[test]
    fn an_argument_on_disk_or_with_a_separator_is_a_path_and_anything_else_a_run_name() {
        let dir = tempfile::tempdir().unwrap();
        let show = dir.path().join("Show");
        std::fs::create_dir(&show).unwrap();
        let arg = |p: &Path| p.to_string_lossy().into_owned();
        assert_eq!(Selector::parse(&[]).unwrap(), Selector::NewestFolders);
        assert_eq!(
            Selector::parse(&["2026-10-17T14-03-22".into()]).unwrap(),
            Selector::Run("2026-10-17T14-03-22".into())
        );
        assert_eq!(
            Selector::parse(&[arg(&show)]).unwrap(),
            Selector::Paths(vec![show.clone()])
        );
        let e = Selector::parse(&[arg(&show), "2026-10-17T14-03-22".into()]).unwrap_err();
        assert_eq!(
            e.to_string(),
            "2026-10-17T14-03-22: no such file or directory (a run name goes alone)"
        );
        // Not on disk, as on a share that is not mounted: a path all the same, alone or beside
        // others, and made absolute when it is relative.
        let gone = dir.path().join("nas/Gone");
        assert!(!gone.exists());
        assert_eq!(
            Selector::parse(&[arg(&gone)]).unwrap(),
            Selector::Paths(vec![gone.clone()])
        );
        assert_eq!(
            Selector::parse(&[arg(&show), arg(&gone)]).unwrap(),
            Selector::Paths(vec![show.clone(), gone])
        );
        let relative = "no-such-folder/Show";
        assert_eq!(
            Selector::parse(&[relative.into()]).unwrap(),
            Selector::Paths(vec![super::super::absolute(Path::new(relative)).unwrap()])
        );
        let (_db, mut store) = store();
        assert_eq!(
            store.view(&Selector::Newest).unwrap_err().to_string(),
            "no runs yet"
        );
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[])
            .unwrap();
        assert_eq!(store.view(&Selector::Newest).unwrap().name, scan.name);
        assert_eq!(
            store.view(&Selector::Run(scan.name.clone())).unwrap().name,
            scan.name
        );
        assert_eq!(
            store
                .view(&Selector::Run("nope".into()))
                .unwrap_err()
                .to_string(),
            "no run named nope"
        );
    }

    #[test]
    fn a_path_not_on_disk_names_the_files_recorded_at_it_or_under_it() {
        // As a share that is not mounted leaves them: recorded, and not on disk.
        let dir = tempfile::tempdir().unwrap();
        let show = dir.path().join("nas/Show");
        let arg = |p: PathBuf| p.to_string_lossy().into_owned();
        let (e01, e02) = (arg(show.join("E01.mkv")), arg(show.join("E02.mkv")));
        let beside = arg(dir.path().join("nas/Show 2/E01.mkv"));
        let (_db, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[])
            .unwrap();
        for path in [&e01, &e02, &beside] {
            checked(&mut store, &scan, path, &[("befor", "before")]);
        }
        assert!(!show.exists());
        let view = |words: &[&String]| {
            let words: Vec<String> = words.iter().map(|w| (*w).clone()).collect();
            store.view(&Selector::parse(&words).unwrap())
        };
        // The folder is one by what is recorded under it, and a file is that file alone.
        let folder = arg(show.clone());
        assert_eq!(paths(&view(&[&folder]).unwrap()), [&e01, &e02]);
        assert_eq!(paths(&view(&[&e02]).unwrap()), [&e02]);
        assert_eq!(paths(&view(&[&e02, &beside]).unwrap()), [&beside, &e02]);
        // With nothing recorded there, that is what it says: it is no run's name.
        let other = arg(dir.path().join("nas/Other"));
        assert_eq!(
            view(&[&other]).unwrap_err().to_string(),
            format!("nothing recorded under '{other}'")
        );
    }

    #[test]
    fn a_path_not_on_disk_with_nothing_recorded_is_refused_beside_others() {
        let dir = tempfile::tempdir().unwrap();
        let show = dir.path().join("Show");
        let empty = dir.path().join("Empty");
        std::fs::create_dir(&empty).unwrap();
        let arg = |p: &Path| p.to_string_lossy().into_owned();
        let e01 = arg(&show.join("E01.mkv"));
        let (_db, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[])
            .unwrap();
        checked(&mut store, &scan, &e01, &[("befor", "before")]);
        let view = |words: &[&Path]| {
            let words: Vec<String> = words.iter().map(|p| arg(p)).collect();
            store.view(&Selector::parse(&words).unwrap())
        };
        // The one with nothing is named, not the one beside it.
        let typo = dir.path().join("Shwo");
        for words in [[&*show, &*typo], [&*typo, &*show]] {
            assert_eq!(
                view(&words).unwrap_err().to_string(),
                format!("nothing recorded under '{}'", typo.display())
            );
        }
        // A file its folder already covers is recorded, and a folder on disk may have nothing.
        assert_eq!(paths(&view(&[&show, Path::new(&e01)]).unwrap()), [&e01]);
        assert_eq!(paths(&view(&[&show, &empty]).unwrap()), [&e01]);
    }

    #[test]
    fn a_files_view_is_that_file_alone_as_it_is_now() {
        let (_dir, mut store) = store();
        let (a, b) = ("/m/E01.mkv", "/m/E02.mkv");
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[a.into(), b.into()])
            .unwrap();
        let ids = checked(&mut store, &scan, a, &[("teh", "the"), ("adn", "and")]);
        checked(&mut store, &scan, b, &[("wiht", "with")]);
        store
            .decide(&[decision(ids[0], State::Accepted, None)])
            .unwrap();
        store
            .mark_applied(
                &[Applied {
                    finding: ids[0],
                    at: at("2026-10-17T12:00:00Z"),
                }],
                None,
            )
            .unwrap();
        let view = store.file_view(a).unwrap();
        assert_eq!(paths(&view), [a]);
        assert_eq!(found(&view), [(ids[0], "teh"), (ids[1], "adn")]);
        assert_eq!(view.state_of(ids[0]), State::Accepted);
        assert_eq!(view.applied, [ids[0]].into());
        let nothing = store.file_view("/m/E03.mkv").unwrap();
        assert!(nothing.files.is_empty() && nothing.findings.is_empty());
    }

    #[test]
    fn decided_findings_are_the_current_ones_and_those_whose_fix_is_in_the_file() {
        let (_dir, mut store) = store();
        let a = "/m/E01.mkv";
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[a.into()])
            .unwrap();
        let typos = [("teh", "the"), ("adn", "and"), ("wiht", "with")];
        let old = checked(&mut store, &scan, a, &typos);
        let decisions = [
            decision(old[0], State::Accepted, Some("The")),
            decision(old[1], State::Accepted, None),
            decision(old[1], State::Pending, None),
        ];
        store.decide(&decisions).unwrap();
        for (finding, time) in [
            (old[0], "2026-10-17T12:00:00Z"),
            // Later, though as text it sorts first ('.' before 'Z').
            (old[0], "2026-10-17T12:00:00.5Z"),
            (old[2], "2026-10-17T12:00:00Z"),
        ] {
            let at = at(time);
            store
                .mark_applied(&[Applied { finding, at }], None)
                .unwrap();
        }
        let read = |store: &Store| -> Vec<(u64, State, bool, Option<Timestamp>)> {
            let all = store.decided_findings().unwrap();
            all.iter()
                .map(|d| (d.finding.id, d.decision.state, d.current, d.applied))
                .collect()
        };
        // The third has a fix in the file, which nobody decided on.
        let fixed = Some(at("2026-10-17T12:00:00.5Z"));
        assert_eq!(
            read(&store),
            [
                (old[0], State::Accepted, true, fixed),
                (old[1], State::Pending, true, None),
            ]
        );
        let first = &store.decided_findings().unwrap()[0];
        assert_eq!(first.decision.edited.as_deref(), Some("The"));
        assert_eq!(first.size, store.file_view(a).unwrap().files[0].size);

        // A later check finds neither again.
        let new = checked(&mut store, &scan, a, &[("trough", "through")]);
        store
            .decide(&[decision(new[0], State::Rejected, None)])
            .unwrap();
        assert_eq!(
            read(&store),
            [
                (old[0], State::Accepted, false, fixed),
                (new[0], State::Rejected, true, None),
            ]
        );
    }

    #[test]
    fn opening_folders_view_opens_brand_new_folder_and_merges_existing_checks() {
        let (_dir, mut store) = store();
        let show = PathBuf::from("/m/Show");
        let e01 = "/m/Show/E01.mkv";
        let e02 = "/m/Show/E02.mkv";

        let scan1 = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[e01.into()])
            .unwrap();
        let fresh = store.opening_folders_view(&scan1).unwrap();
        assert!(fresh.of_paths);
        assert_eq!(fresh.paths, vec![show.clone()]);
        assert_eq!(fresh.files, []);
        assert_eq!(fresh.findings, []);

        let ids = checked(&mut store, &scan1, e01, &[("befor", "before")]);
        let scan2 = store
            .begin_scan(&header("2026-10-17T11:00:00Z"), &[e02.into()])
            .unwrap();
        let merged = store.opening_folders_view(&scan2).unwrap();
        assert!(merged.of_paths);
        assert_eq!(merged.paths, vec![show]);
        assert_eq!(paths(&merged), [e01]);
        assert_eq!(found(&merged), [(ids[0], "befor")]);
    }
}
