//! What scan, review and apply write: each scan and the files it names, each file's checks with
//! their findings, the decisions on those, applied marks, and LLM calls.

use std::collections::HashMap;
use std::collections::hash_map::Entry as Slot;
use std::path::PathBuf;

use jiff::Timestamp;
use rusqlite::types::Type;
use rusqlite::{ErrorCode, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::view::{
    FINDING_COLUMNS, LAYOUT_VERSION, LayoutRecord, decision as decision_row, finding,
    layout_replacements,
};
use super::{
    Applied, CarryKey, Check, CheckedWith, Decision, Finding, LlmCall, RunHeader, State, Store,
    TrackRecord,
};
use crate::llm::Usage;
use crate::mkv::Truncated;

/// A scan's row: its ID, its name (`2026-10-17T14-03-22`), and what it was made with.
#[derive(Debug, Clone, PartialEq)]
pub struct ScanRow {
    pub id: i64,
    pub name: String,
    pub header: RunHeader,
}

impl Store {
    /// A new scan, named for the local time (`2026-10-17T14-03-22`, then `-2`, `-3`, ... for
    /// another started in the same second), with every file it names: skipped ones
    /// too, so its view covers them all. One transaction: no scan is left without its files.
    pub fn begin_scan(
        &mut self,
        header: &RunHeader,
        files: &[PathBuf],
    ) -> rusqlite::Result<ScanRow> {
        let tx = self.write()?;
        let base = jiff::ZonedDateTime::now()
            .strftime("%Y-%m-%dT%H-%M-%S")
            .to_string();
        let mut n = 1;
        let (id, name) = loop {
            let name = if n == 1 {
                base.clone()
            } else {
                format!("{base}-{n}")
            };
            if let Some(id) = insert_scan(&tx, &name, header)? {
                break (id, name);
            }
            n += 1;
        };
        add_files(&tx, id, files)?;
        tx.commit()?;
        Ok(ScanRow {
            id,
            name,
            header: header.clone(),
        })
    }

    /// Add files to scan `scan`'s (`scan --run`). One it names already keeps its place.
    pub fn add_files(&mut self, scan: i64, files: &[PathBuf]) -> rusqlite::Result<()> {
        let tx = self.write()?;
        add_files(&tx, scan, files)?;
        tx.commit()
    }

    /// Record `backend` on scan `scan` when its `asr_backend` is not yet set (`scan --run --asr`).
    pub fn set_asr_backend(&mut self, scan: i64, backend: &str) -> rusqlite::Result<()> {
        let tx = self.write()?;
        tx.execute(
            "UPDATE scans SET asr_backend = ?1 WHERE id = ?2 AND asr_backend IS NULL",
            params![backend, scan],
        )?;
        tx.commit()
    }

    /// Delete `scan_id` and its `scan_files` rows when it recorded neither checks nor LLM usage;
    /// returns `true` if a scan row was deleted.
    pub fn delete_empty_scan(&mut self, scan_id: i64) -> rusqlite::Result<bool> {
        let tx = self.write()?;
        let checks: i64 = tx.query_row(
            "SELECT COUNT(*) FROM checks WHERE scan = ?1",
            [scan_id],
            |r| r.get(0),
        )?;
        let usage: i64 = tx.query_row(
            "SELECT COUNT(*) FROM usage WHERE scan = ?1",
            [scan_id],
            |r| r.get(0),
        )?;
        if checks == 0 && usage == 0 {
            tx.execute("DELETE FROM scan_files WHERE scan = ?1", [scan_id])?;
            let deleted = tx.execute("DELETE FROM scans WHERE id = ?1", [scan_id])?;
            tx.commit()?;
            return Ok(deleted > 0);
        }
        Ok(false)
    }

    /// The scan named `name`.
    pub fn scan_named(&self, name: &str) -> rusqlite::Result<Option<ScanRow>> {
        self.conn
            .query_row(
                &format!("SELECT {SCAN_COLUMNS} FROM scans WHERE name = ?1"),
                [name],
                scan_row,
            )
            .optional()
    }

    /// The scan that started last (`Store::scans_newest_first`'s first).
    pub fn newest_scan(&self) -> rusqlite::Result<Option<ScanRow>> {
        Ok(self.scans_newest_first()?.into_iter().next())
    }

    /// Every scan, the one that started last first. Ordered by start as a time: as text it would
    /// not sort, a second's fraction having as many digits as it needs.
    pub(crate) fn scans_newest_first(&self) -> rusqlite::Result<Vec<ScanRow>> {
        let mut stmt = self
            .conn
            .prepare(&format!("SELECT {SCAN_COLUMNS} FROM scans"))?;
        let mut scans = stmt
            .query_map([], scan_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        scans.sort_by_key(|s| std::cmp::Reverse((s.header.started, s.id)));
        Ok(scans)
    }

    /// Whether `scan_id` has recorded at least one check row.
    pub(crate) fn scan_has_checks(&self, scan_id: i64) -> rusqlite::Result<bool> {
        self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM checks WHERE scan = ?1)",
            [scan_id],
            |r| r.get(0),
        )
    }

    /// Of the scans that named `path`, the one that started last: by its start as a time, then
    /// by its ID.
    pub fn newest_scan_naming(&self, path: &str) -> rusqlite::Result<Option<ScanRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SCAN_COLUMNS} FROM scans
             WHERE id IN (SELECT scan FROM scan_files WHERE path = ?1)"
        ))?;
        let scans = stmt
            .query_map([path], scan_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(scans.into_iter().max_by_key(|s| (s.header.started, s.id)))
    }

    /// A transaction that takes the write lock as it begins, waiting up to the busy timeout for
    /// another writer's to end. A deferred one would take it at its first write, and could not
    /// wait then if it had read first.
    pub(super) fn write(&mut self) -> rusqlite::Result<Transaction<'_>> {
        self.conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
    }
}

/// Insert scan `name`, and return its ID; `None` when there is a scan of that name already.
pub(super) fn insert_scan(
    tx: &Transaction,
    name: &str,
    header: &RunHeader,
) -> rusqlite::Result<Option<i64>> {
    let made = tx.execute(
        "INSERT INTO scans(name, started, backend, langs, prompt_version, version, command, asr_backend)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT(name) DO NOTHING",
        params![
            name,
            header.started.to_string(),
            header.backend,
            json(&header.langs)?,
            header.prompt_version,
            header.version,
            json(&header.command)?,
            header.asr_backend,
        ],
    )?;
    Ok((made == 1).then(|| tx.last_insert_rowid()))
}

/// Add `files` to scan `scan`'s, each once, in the order first named.
pub(super) fn add_files(tx: &Transaction, scan: i64, files: &[PathBuf]) -> rusqlite::Result<()> {
    let mut insert = tx.prepare_cached(
        "INSERT INTO scan_files(scan, path) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
    )?;
    for f in files {
        insert.execute(params![scan, f.to_string_lossy()])?;
    }
    Ok(())
}

pub(super) const SCAN_COLUMNS: &str =
    "id, name, started, backend, langs, prompt_version, version, command, asr_backend";

pub(super) fn scan_row(r: &Row) -> rusqlite::Result<ScanRow> {
    Ok(ScanRow {
        id: r.get(0)?,
        name: r.get(1)?,
        header: RunHeader {
            started: time(r, 2)?,
            backend: r.get(3)?,
            langs: from_json(r, 4)?,
            prompt_version: r.get(5)?,
            version: r.get(6)?,
            command: from_json(r, 7)?,
            asr_backend: r.get(8)?,
        },
    })
}

/// A nested value as its column holds it: JSON, by its serde type.
pub(super) fn json<T: Serialize + ?Sized>(value: &T) -> rusqlite::Result<String> {
    serde_json::to_string(value).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}

/// Column `i` of `r`, a nested value, read back by its serde type.
pub(super) fn from_json<T: DeserializeOwned>(r: &Row, i: usize) -> rusqlite::Result<T> {
    let text: String = r.get(i)?;
    serde_json::from_str(&text)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(i, Type::Text, Box::new(e)))
}

/// Column `i` of `r`, a time.
pub(super) fn time(r: &Row, i: usize) -> rusqlite::Result<Timestamp> {
    let text: String = r.get(i)?;
    text.parse().map_err(|e: jiff::Error| {
        rusqlite::Error::FromSqlConversionFailure(i, Type::Text, Box::new(e))
    })
}

/// What a scan read of one file: what each check it saves of it, or its failed attempt, says of the
/// file.
#[derive(Debug, Clone, Copy)]
pub struct Attempt<'a> {
    pub scan: i64,
    pub path: &'a str,
    pub size: u64,
    pub mtime: Timestamp,
    pub tracks: &'a [TrackRecord],
    pub truncated: Option<Truncated>,
    pub at: Timestamp,
}

/// One check made of a file: what it was made with, the distinct lines it read for the LLM, and
/// its findings, whose IDs [`Store::save`] gives.
#[derive(Debug, Clone, PartialEq)]
pub struct Made {
    pub with: CheckedWith,
    pub lines: usize,
    pub findings: Vec<Finding>,
}

/// What [`Store::save`] wrote: the findings with their IDs, and the decisions carried to them.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Saved {
    pub findings: Vec<Finding>,
    pub carried: Vec<Decision>,
}

/// A file apply swapped a remux in for: its size and mtime as apply read it, and after the swap.
/// The checks made of the file as it was are moved to the swapped file ([`Store::mark_applied`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Swapped {
    pub path: String,
    pub from: (u64, Timestamp),
    pub to: (u64, Timestamp),
}

/// What became of a decision [`Store::decide`] was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decided {
    /// Written on its finding, which is current.
    Written,
    /// Its finding's check was replaced since: written instead on these findings of the file's
    /// current check of that kind, of the same [`CarryKey`].
    Followed(Vec<u64>),
    /// Its finding's check was replaced, and the decision could not follow it: not written.
    Gone,
    /// A guarded write found a different current decision: nothing in the batch was written.
    Changed,
}

impl Store {
    /// Whether the file's current check of `with`'s kind was made of the file as it is (`size`,
    /// `mtime`) with the same backend, languages and version, so a scan skips it. A check of a file
    /// shorter than its Segment says, or of one with a track that could not be read, is never
    /// fresh: every scan says so, or tries the track again, until the copy is replaced. Nor is a
    /// check that a later failed attempt of the same kind followed: the file's views show it as
    /// failed, so the next scan makes the check again.
    pub fn is_fresh(
        &self,
        path: &str,
        size: u64,
        mtime: Timestamp,
        with: &CheckedWith,
    ) -> rusqlite::Result<bool> {
        let fresh = self
            .conn
            .query_row(
                "SELECT size, mtime, backend, langs, version, truncated, tracks FROM checks c
                 WHERE path = ?1 AND kind = ?2 AND replaced_by IS NULL AND error IS NULL
                   AND NOT EXISTS (SELECT 1 FROM checks f WHERE f.path = c.path
                                   AND f.kind = c.kind AND f.error IS NOT NULL
                                   AND (rtrim(f.at, 'Z'), f.id) > (rtrim(c.at, 'Z'), c.id))",
                params![path, check_text(with.check)],
                |r| {
                    let tracks: Vec<TrackRecord> = from_json(r, 6)?;
                    Ok(r.get::<_, u64>(0)? == size
                        && time(r, 1)? == mtime
                        && r.get::<_, String>(2)? == with.backend
                        && from_json::<Vec<String>>(r, 3)? == with.langs
                        && r.get::<_, u32>(4)? == with.prompt_version
                        && r.get::<_, Option<String>>(5)?.is_none()
                        && !tracks.iter().any(|t| t.read.starts_with("skipped: ")))
                },
            )
            .optional()?;
        Ok(fresh == Some(true))
    }

    /// Save the checks a scan made of one file, in one transaction: each replaces the file's
    /// current check of its kind, whatever made that, and the decisions on the replaced check's
    /// findings carry over to the new ones of the same [`CarryKey`] ([`carry`]). Returns the
    /// findings with their IDs, and the decisions carried.
    pub fn save(&mut self, a: &Attempt, made: Vec<Made>) -> rusqlite::Result<Saved> {
        self.save_beside(a, None, made)
    }

    /// Save the checks made of a file as [`Store::save`] does, and with them, in the one
    /// transaction, the failed attempt at a check that could not be made (what it was, the lines
    /// read for it, and why): saved apart, a busy database could take the checks alone, and leave
    /// an earlier check of the failed kind fresh, never to be made again. The failed attempt goes
    /// first, as a file's views show it failed when its latest attempt did.
    pub fn save_beside(
        &mut self,
        a: &Attempt,
        failed: Option<(&CheckedWith, usize, &str)>,
        made: Vec<Made>,
    ) -> rusqlite::Result<Saved> {
        let tx = self.write()?;
        let a = &after_the_last(&tx, a)?;
        if let Some((with, lines, error)) = failed {
            insert_check(&tx, a, with, lines, Some(error))?;
        }
        let mut saved = Saved::default();
        for m in made {
            let (id, old) = insert_check(&tx, a, &m.with, m.lines, None)?;
            for f in m.findings {
                let finding = insert_finding(&tx, id, &f)?;
                saved.findings.push(Finding { id: finding, ..f });
            }
            if let Some(old) = old {
                saved.carried.extend(carry(&tx, a.path, old, id)?);
            }
        }
        tx.commit()?;
        Ok(saved)
    }

    /// A failed attempt at the checks `tried`, each with the lines read for it: recorded, and
    /// replacing nothing, so the file's earlier findings stay current. A failed attempt is never a
    /// current check, but it makes the earlier current check of its kind stale ([`Store::is_fresh`]),
    /// so the next scan tries again; the other kinds' checks stay fresh.
    pub fn fail(
        &mut self,
        a: &Attempt,
        tried: &[(CheckedWith, usize)],
        error: &str,
    ) -> rusqlite::Result<()> {
        let tx = self.write()?;
        let a = &after_the_last(&tx, a)?;
        for (with, lines) in tried {
            insert_check(&tx, a, with, *lines, Some(error))?;
        }
        tx.commit()
    }

    /// Decisions made in review, in one transaction. Each is a row, the latest a finding's current
    /// one: an undo, or a `Clear`, is a row too. A decision on a finding whose check another scan
    /// has replaced since review read it follows the finding: it goes on the findings of the same
    /// [`CarryKey`] in the file's current check of that kind, however many checks came between,
    /// and on none when there are none. A layout approval cannot follow: its payloads belong to
    /// the reviewed finding. Returns what became of each, in order.
    pub fn decide(&mut self, decisions: &[Decision]) -> rusqlite::Result<Vec<Decided>> {
        self.write_decisions(decisions, false)
    }

    /// A row's inferred decision applies only to the still-current finding it was inferred for,
    /// and only if it has no decision. Uncontested siblings still inherit.
    pub(crate) fn inherit(&mut self, decisions: &[Decision]) -> rusqlite::Result<Vec<Decided>> {
        let tx = self.write()?;
        let outcomes = {
            let mut eligible = tx.prepare_cached(
                r#"SELECT EXISTS (SELECT 1 FROM decisions WHERE finding = f.id)
                   FROM findings f JOIN checks c ON c.id = f."check"
                   WHERE f.id = ?1 AND c.replaced_by IS NULL"#,
            )?;
            decisions
                .iter()
                .map(
                    |d| match eligible.query_row([d.finding], |r| r.get(0)).optional()? {
                        None => Ok(Decided::Gone),
                        Some(true) => Ok(Decided::Changed),
                        Some(false) => {
                            insert_decision(&tx, d)?;
                            Ok(Decided::Written)
                        }
                    },
                )
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        tx.commit()?;
        Ok(outcomes)
    }

    /// Undo a layout-free step. An approval another review saved takes precedence over this
    /// history, even where the step follows a replacement finding.
    pub(crate) fn undo_without_layout(
        &mut self,
        decisions: &[Decision],
    ) -> rusqlite::Result<Vec<Decided>> {
        self.write_decisions(decisions, true)
    }

    fn write_decisions(
        &mut self,
        decisions: &[Decision],
        protect_layout: bool,
    ) -> rusqlite::Result<Vec<Decided>> {
        let tx = self.write()?;
        let mut outcomes = Vec::new();
        for d in decisions {
            let outcome = match replaced(&tx, d.finding)? {
                None => Decided::Written,
                Some(_) if d.layout.is_some() => Decided::Gone,
                Some(f) => match current_of_key(&tx, &f)? {
                    ids if ids.is_empty() => Decided::Gone,
                    ids => Decided::Followed(ids),
                },
            };
            let targets = match &outcome {
                Decided::Written => std::slice::from_ref(&d.finding),
                Decided::Followed(ids) => ids,
                Decided::Gone | Decided::Changed => &[],
            };
            for &id in targets {
                if protect_layout && current_has_layout(&tx, id)? {
                    // Dropping the transaction also rolls back any earlier member of this Undo.
                    return Ok(vec![Decided::Changed; decisions.len()]);
                }
                if id == d.finding {
                    insert_decision(&tx, d)?;
                } else {
                    insert_decision(
                        &tx,
                        &Decision {
                            finding: id,
                            ..d.clone()
                        },
                    )?;
                }
            }
            outcomes.push(outcome);
        }
        tx.commit()?;
        Ok(outcomes)
    }

    /// Confirm a layout or undo a step involving one. Every finding must still be current and
    /// every decision must equal the one the reviewer saw, including a missing decision.
    pub fn decide_layout(
        &mut self,
        writes: &[(Decision, Option<Decision>)],
    ) -> rusqlite::Result<Decided> {
        let tx = self.write()?;
        {
            let mut current_finding = tx.prepare_cached(
                r#"SELECT EXISTS (SELECT 1 FROM findings f JOIN checks c ON c.id = f."check"
                                  WHERE f.id = ?1 AND c.replaced_by IS NULL)"#,
            )?;
            for (d, _) in writes {
                if !current_finding.query_row([d.finding], |r| r.get::<_, bool>(0))? {
                    return Ok(Decided::Gone);
                }
            }
            let mut latest = tx.prepare_cached(
                "SELECT finding, state, edited, at, ass_layout, retime_skipped FROM decisions
                 WHERE finding = ?1 ORDER BY id DESC LIMIT 1",
            )?;
            for (d, expected) in writes {
                let current = latest
                    .query_row([d.finding], |r| decision_row(r, 0))
                    .optional()?;
                if current.as_ref() != expected.as_ref() {
                    return Ok(Decided::Changed);
                }
            }
        }
        for (d, _) in writes {
            insert_decision(&tx, d)?;
        }
        tx.commit()?;
        Ok(Decided::Written)
    }

    /// Fixes apply made in their files, or found there; and for a file it swapped a remux in for
    /// (`swapped`), its current checks moved to the swapped file's size and mtime, where they were
    /// made of the file as apply read it. The file's only changes are then the fixes just marked,
    /// so the next scan leaves it alone instead of asking the LLM again. A check made of the file
    /// as it was before some other change stays, and the next scan makes it again. One
    /// transaction, so the marks and the move cannot disagree. Returns whether any check moved.
    pub fn mark_applied(
        &mut self,
        applied: &[Applied],
        swapped: Option<&Swapped>,
    ) -> rusqlite::Result<bool> {
        let tx = self.write()?;
        insert_applied(&tx, applied)?;
        let moved = match swapped {
            // The mtime is compared as text: only `insert_check` writes a check's mtime, with the
            // same `Timestamp` formatting, so equal times are equal text.
            Some(s) => tx.execute(
                "UPDATE checks SET size = ?1, mtime = ?2
                 WHERE path = ?3 AND size = ?4 AND mtime = ?5
                   AND replaced_by IS NULL AND error IS NULL",
                params![
                    s.to.0,
                    s.to.1.to_string(),
                    s.path,
                    s.from.0,
                    s.from.1.to_string()
                ],
            )?,
            None => 0,
        };
        tx.commit()?;
        Ok(moved > 0)
    }

    /// LLM calls scan `scan` started, as their answers come: retries and failed ones too.
    pub fn add_usage(&mut self, scan: i64, calls: &[LlmCall]) -> rusqlite::Result<()> {
        let tx = self.write()?;
        insert_calls(&tx, scan, calls)?;
        tx.commit()
    }

    /// Scan `scan`'s LLM calls, in the order they were recorded.
    pub fn usage(&self, scan: i64) -> rusqlite::Result<Vec<LlmCall>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CALL_COLUMNS} FROM usage WHERE scan = ?1 ORDER BY id"
        ))?;
        stmt.query_map([scan], call)?.collect()
    }
}

/// `a`, no earlier than the attempts recorded of its file: which one is the latest goes by their
/// times, and a clock can be set back, or that of the computer an import came from be ahead. Read
/// under the write lock, as another process may record one too.
fn after_the_last<'a>(tx: &Transaction, a: &Attempt<'a>) -> rusqlite::Result<Attempt<'a>> {
    let last: Option<String> = tx.query_row(
        "SELECT MAX(rtrim(at, 'Z')) || 'Z' FROM checks WHERE path = ?1",
        [a.path],
        |r| r.get(0),
    )?;
    let last: Option<Timestamp> = last.and_then(|at| at.parse().ok());
    let at = match last {
        // Later by a time of its own: an import knows a check by its time, and another database can
        // have the same last attempt. After the last time there is, the two are equal, and the IDs
        // say which is later.
        Some(last) if last >= a.at => {
            let own = 1 + i64::from(a.at.subsec_nanosecond().abs());
            last.checked_add(jiff::SignedDuration::from_nanos(own))
                .unwrap_or(Timestamp::MAX)
        }
        _ => a.at,
    };
    Ok(Attempt { at, ..*a })
}

/// Insert a check of the file `a` read, and return its ID and that of the current check it
/// replaced. A failed one (`error`) replaces nothing.
///
/// The partial unique index allows one current check of a kind per file at any moment, and SQLite
/// checks it at each statement, so the new row cannot go in while the old one is current. The old
/// one is pointed at the new one's ID first: one past the highest, which is the new one's, as the
/// transaction holds the write lock. The deferred foreign key lets it point there until the commit.
pub(super) fn insert_check(
    tx: &Transaction,
    a: &Attempt,
    with: &CheckedWith,
    lines: usize,
    error: Option<&str>,
) -> rusqlite::Result<(i64, Option<i64>)> {
    let id: i64 = tx.query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM checks", [], |r| {
        r.get(0)
    })?;
    let kind = check_text(with.check);
    let old = if error.is_none() {
        tx.query_row(
            "UPDATE checks SET replaced_by = ?1
             WHERE path = ?2 AND kind = ?3 AND replaced_by IS NULL AND error IS NULL
             RETURNING id",
            params![id, a.path, kind],
            |r| r.get(0),
        )
        .optional()?
    } else {
        None
    };
    tx.execute(
        "INSERT INTO checks(id, scan, path, kind, size, mtime, backend, langs, version, lines,
             tracks, truncated, error, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            id,
            a.scan,
            a.path,
            kind,
            a.size,
            a.mtime.to_string(),
            with.backend,
            json(&with.langs)?,
            with.prompt_version,
            lines,
            json(a.tracks)?,
            a.truncated.as_ref().map(json).transpose()?,
            error,
            a.at.to_string(),
        ],
    )?;
    Ok((id, old))
}

/// Insert finding `f` under check `check`, and return its ID: global, never used again.
pub(super) fn insert_finding(tx: &Transaction, check: i64, f: &Finding) -> rusqlite::Result<u64> {
    tx.prepare_cached(
        r#"INSERT INTO findings("check", path, style, original, suggestion, reason, source,
               occurrences, "before", "after", timing, retime)
           VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) RETURNING id"#,
    )?
    .query_row(
        params![
            check,
            f.file,
            f.style,
            f.original,
            f.suggestion,
            f.reason,
            f.source,
            json(&f.occurrences)?,
            json(&f.before)?,
            json(&f.after)?,
            f.timing.as_ref().map(json).transpose()?,
            f.retime.as_deref().map(json).transpose()?,
        ],
        |r| r.get(0),
    )
}

/// Carry decisions over from check `old` to check `new`, which replaced it: each finding of `new`
/// takes the current decision of `old`'s finding of the same [`CarryKey`], with its wording,
/// skipped cues and time. Never over a decision the finding has, or onto a replacement of an
/// approved layout. Of the ordinary decisions that match (non-pending, or pending with non-empty
/// `retime_skipped`), use the one decided last.
fn carry(tx: &Transaction, path: &str, old: i64, new: i64) -> rusqlite::Result<Vec<Decision>> {
    // `old`'s findings decided, each by its latest decision, and of one key the one decided last: by
    // its time, as an import numbers a decision when it comes in, and of one time by its number.
    let mut decided: HashMap<CarryKey, ((Timestamp, i64), Decision)> = HashMap::new();
    let mut stmt = tx.prepare_cached(&format!(
        r#"SELECT {FINDING_COLUMNS}, d.id, d.finding, d.state, d.edited, d.at, d.ass_layout,
                  d.retime_skipped
           FROM findings f
           JOIN decisions d ON d.id = (SELECT MAX(id) FROM decisions WHERE finding = f.id)
           WHERE f."check" = ?1
             AND (d.state != 'pending' OR d.retime_skipped IS NOT NULL)
             AND d.ass_layout IS NULL"#
    ))?;
    let rows = stmt.query_map([old], |r| {
        let decision = decision_row(r, 13)?;
        Ok((finding(r)?, r.get::<_, i64>(12)?, decision))
    })?;
    for row in rows {
        let (f, number, d) = row?;
        let made = (d.at, number);
        match decided.entry(f.carry_key()) {
            Slot::Occupied(mut slot) if slot.get().0 < made => {
                slot.insert((made, d));
            }
            Slot::Occupied(_) => {}
            Slot::Vacant(slot) => {
                slot.insert((made, d));
            }
        }
    }
    let mut stmt = tx.prepare_cached(&format!(
        r#"SELECT {FINDING_COLUMNS} FROM findings f
           WHERE f."check" = ?1 AND NOT EXISTS (SELECT 1 FROM decisions WHERE finding = f.id)
           ORDER BY f.id"#
    ))?;
    let undecided = stmt
        .query_map([new], finding)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let protected = layout_replacements(tx, path)?;
    let carried: Vec<Decision> = undecided
        .iter()
        .filter(|n| !protected.contains(&n.id))
        .filter_map(|n| {
            let (_, d) = decided.get(&n.carry_key())?;
            Some(Decision {
                finding: n.id,
                ..d.clone()
            })
        })
        .collect();
    for d in &carried {
        insert_decision(tx, d)?;
    }
    Ok(carried)
}

/// Finding `id`, when a later check has replaced its own; `None` when it is current, or not there
/// (which the insert then refuses).
fn replaced(tx: &Transaction, id: u64) -> rusqlite::Result<Option<Finding>> {
    tx.prepare_cached(&format!(
        r#"SELECT {FINDING_COLUMNS} FROM findings f JOIN checks c ON c.id = f."check"
           WHERE f.id = ?1 AND c.replaced_by IS NOT NULL"#
    ))?
    .query_row([id], finding)
    .optional()
}

/// The findings of `f`'s [`CarryKey`] in its file's current check of its kind.
fn current_of_key(tx: &Transaction, f: &Finding) -> rusqlite::Result<Vec<u64>> {
    let key = f.carry_key();
    let mut stmt = tx.prepare_cached(&format!(
        r#"SELECT {FINDING_COLUMNS} FROM checks c JOIN findings f ON f."check" = c.id
           WHERE c.path = ?1 AND c.kind = ?2 AND c.replaced_by IS NULL AND c.error IS NULL
           ORDER BY f.id"#
    ))?;
    let mut ids = Vec::new();
    for n in stmt.query_map(params![f.file, check_text(f.check())], finding)? {
        let n = n?;
        if n.carry_key() == key {
            ids.push(n.id);
        }
    }
    Ok(ids)
}

fn current_has_layout(tx: &Transaction, id: u64) -> rusqlite::Result<bool> {
    Ok(tx.prepare_cached(
        "SELECT ass_layout IS NOT NULL FROM decisions WHERE finding = ?1 ORDER BY id DESC LIMIT 1",
    )?
    .query_row([id], |row| row.get(0))
    .optional()?
    .unwrap_or(false))
}

pub(super) fn insert_decision(tx: &Transaction, d: &Decision) -> rusqlite::Result<()> {
    let layout = d
        .layout
        .as_ref()
        .map(|layout| {
            json(&LayoutRecord {
                version: LAYOUT_VERSION,
                layout,
            })
        })
        .transpose()?;
    let retime_skipped = if d.retime_skipped.is_empty() {
        None
    } else {
        let mut sorted = d.retime_skipped.clone();
        sorted.sort_unstable();
        sorted.dedup();
        Some(json(&sorted)?)
    };
    tx.prepare_cached(
        "INSERT INTO decisions(finding, state, edited, at, ass_layout, retime_skipped)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![
        d.finding,
        state_text(d.state),
        d.edited,
        d.at.to_string(),
        layout,
        retime_skipped,
    ])?;
    Ok(())
}

pub(super) fn insert_applied(tx: &Transaction, applied: &[Applied]) -> rusqlite::Result<()> {
    let mut insert = tx.prepare_cached("INSERT INTO applied(finding, at) VALUES (?1, ?2)")?;
    for a in applied {
        insert.execute(params![a.finding, a.at.to_string()])?;
    }
    Ok(())
}

/// Insert `calls` under scan `scan`: no numbers for a call that reported none.
pub(super) fn insert_calls(tx: &Transaction, scan: i64, calls: &[LlmCall]) -> rusqlite::Result<()> {
    let mut insert = tx.prepare_cached(
        "INSERT INTO usage(scan, path, lines, input_tokens, output_tokens, cache_read_tokens,
             cache_write_tokens, cost_usd)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for c in calls {
        let u = c.usage.as_ref();
        insert.execute(params![
            scan,
            c.file,
            c.lines,
            u.map(|u| u.input_tokens),
            u.map(|u| u.output_tokens),
            u.and_then(|u| u.cache_read_tokens),
            u.and_then(|u| u.cache_write_tokens),
            u.and_then(|u| u.cost_usd),
        ])?;
    }
    Ok(())
}

/// Whether a write failed for another writer holding the lock past the busy timeout.
pub fn is_busy(e: &rusqlite::Error) -> bool {
    e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
}

pub(super) const CALL_COLUMNS: &str = "path, lines, input_tokens, output_tokens, cache_read_tokens, \
                                       cache_write_tokens, cost_usd";

/// A `usage` row, read by [`CALL_COLUMNS`]: no numbers when the call reported none.
pub(super) fn call(r: &Row) -> rusqlite::Result<LlmCall> {
    let usage = match (r.get::<_, Option<u64>>(2)?, r.get::<_, Option<u64>>(3)?) {
        (Some(input_tokens), Some(output_tokens)) => Some(Usage {
            input_tokens,
            output_tokens,
            cache_read_tokens: r.get(4)?,
            cache_write_tokens: r.get(5)?,
            cost_usd: r.get(6)?,
        }),
        _ => None,
    };
    Ok(LlmCall {
        file: r.get(0)?,
        lines: r.get(1)?,
        usage,
    })
}

pub(super) fn check_text(c: Check) -> &'static str {
    match c {
        Check::Llm => "llm",
        Check::Timing => "timing",
        Check::Asr => "asr",
    }
}

fn state_text(s: State) -> &'static str {
    match s {
        State::Pending => "pending",
        State::Accepted => "accepted",
        State::Rejected => "rejected",
    }
}

pub(super) fn state_of(r: &Row, i: usize) -> rusqlite::Result<State> {
    let text: String = r.get(i)?;
    match text.as_str() {
        "pending" => Ok(State::Pending),
        "accepted" => Ok(State::Accepted),
        "rejected" => Ok(State::Rejected),
        other => Err(rusqlite::Error::FromSqlConversionFailure(
            i,
            Type::Text,
            format!("no decision is called {other}").into(),
        )),
    }
}

/// Its helpers make the views' test data too.
#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::store) fn header(started: &str) -> RunHeader {
        RunHeader {
            started: started.parse().unwrap(),
            backend: "claude".into(),
            command: vec!["claude".into(), "-p".into()],
            prompt_version: 1,
            version: "0.1.0".into(),
            langs: vec!["eng".into()],
            asr_backend: None,
        }
    }

    pub(in crate::store) fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        (dir, store)
    }

    fn files_of(store: &Store, scan: i64) -> Vec<String> {
        let mut stmt = store
            .conn
            .prepare("SELECT path FROM scan_files WHERE scan = ?1 ORDER BY rowid")
            .unwrap();
        stmt.query_map([scan], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn a_scan_is_named_for_its_start_and_keeps_the_files_it_names_in_order_once_each() {
        let (_dir, mut store) = store();
        let h = header("2026-10-17T10:00:00Z");
        let a = store
            .begin_scan(&h, &["/m/b.mkv".into(), "/m/a.mkv".into()])
            .unwrap();
        let b = store.begin_scan(&h, &[]).unwrap();
        // Started in the same second, the second gets a number; a second apart, its own name.
        assert_ne!(a.name, b.name);
        assert_eq!(a.name.len(), "2026-10-17T14-03-22".len());
        assert_eq!(store.scan_named(&a.name).unwrap(), Some(a.clone()));
        assert_eq!(store.scan_named("nope").unwrap(), None);
        store
            .add_files(a.id, &["/m/a.mkv".into(), "/m/c.mkv".into()])
            .unwrap();
        assert_eq!(files_of(&store, a.id), ["/m/b.mkv", "/m/a.mkv", "/m/c.mkv"]);
        assert_eq!(files_of(&store, b.id).len(), 0);
    }

    #[test]
    fn the_newest_scan_is_the_one_that_started_last() {
        let (_dir, mut store) = store();
        assert_eq!(store.newest_scan().unwrap(), None);
        // Half a second later, though as text it sorts first ('.' before 'Z').
        let later = store
            .begin_scan(&header("2026-10-17T10:00:00.5Z"), &[])
            .unwrap();
        store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[])
            .unwrap();
        assert_eq!(store.newest_scan().unwrap(), Some(later));
    }

    #[test]
    fn the_newest_scan_naming_a_file_is_the_last_started_of_those_that_named_it() {
        let (_dir, mut store) = store();
        let first = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        store
            .begin_scan(&header("2026-10-17T12:00:00Z"), &["/m/Show/E02.mkv".into()])
            .unwrap();
        assert_eq!(store.newest_scan_naming(A).unwrap(), Some(first));
        // A later scan that named it with `--run`'s add.
        let second = store
            .begin_scan(&header("2026-10-17T11:00:00Z"), &[])
            .unwrap();
        store.add_files(second.id, &[A.into()]).unwrap();
        assert_eq!(store.newest_scan_naming(A).unwrap(), Some(second));
        assert_eq!(store.newest_scan_naming("/m/Show/E09.mkv").unwrap(), None);
    }

    pub(in crate::store) fn llm() -> CheckedWith {
        CheckedWith::new("claude", &["eng".into()], 1)
    }

    pub(in crate::store) fn at(t: &str) -> Timestamp {
        t.parse().unwrap()
    }

    /// A typo finding in `path`, its ID for the store to give.
    pub(in crate::store) fn typo(path: &str, original: &str, suggestion: &str) -> Finding {
        Finding {
            id: 0,
            file: path.into(),
            style: "Dialogue".into(),
            original: original.into(),
            suggestion: suggestion.into(),
            reason: "typo".into(),
            source: "llm".into(),
            occurrences: vec![crate::text::Occurrence {
                track: 2,
                start_ms: 1000,
                end_ms: 2000,
            }],
            before: vec![],
            after: vec![],
            timing: None,
            retime: None,
        }
    }

    pub(in crate::store) fn track(read: &str) -> TrackRecord {
        TrackRecord {
            id: 2,
            name: Some("English".into()),
            language: "eng".into(),
            language_bcp47: None,
            sid: 1,
            default: true,
            read: read.into(),
        }
    }

    /// A check of `path` (size 10, mtime 10:00) by scan `scan`, as the scan read it at `when`.
    pub(in crate::store) fn attempt<'a>(
        scan: i64,
        path: &'a str,
        tracks: &'a [TrackRecord],
        when: &str,
    ) -> Attempt<'a> {
        Attempt {
            scan,
            path,
            size: 10,
            mtime: at("2026-10-17T10:00:00Z"),
            tracks,
            truncated: None,
            at: at(when),
        }
    }

    pub(in crate::store) fn decision(finding: u64, state: State, edited: Option<&str>) -> Decision {
        Decision {
            finding,
            state,
            edited: edited.map(Into::into),
            layout: None,
            at: at("2026-10-17T11:00:00Z"),
            retime_skipped: Vec::new(),
        }
    }

    /// Each check of `path`, of any kind, oldest first: (ID, replaced by, error).
    fn checks_of(store: &Store, path: &str) -> Vec<(i64, Option<i64>, Option<String>)> {
        let mut stmt = store
            .conn
            .prepare("SELECT id, replaced_by, error FROM checks WHERE path = ?1 ORDER BY id")
            .unwrap();
        stmt.query_map([path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    /// Finding `id`'s current decision: its latest row.
    fn current(store: &Store, id: u64) -> Option<(State, Option<String>)> {
        store
            .conn
            .query_row(
                "SELECT state, edited FROM decisions WHERE finding = ?1 ORDER BY id DESC LIMIT 1",
                [id],
                |r| Ok((state_of(r, 0)?, r.get(1)?)),
            )
            .optional()
            .unwrap()
    }

    const A: &str = "/m/Show/E01.mkv";

    fn save_layout_findings(store: &mut Store, originals: &[&str]) -> Saved {
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        store
            .save(
                &attempt(scan.id, A, &[], "2026-10-17T10:01:00Z"),
                vec![Made {
                    with: llm(),
                    lines: originals.len(),
                    findings: originals.iter().map(|o| typo(A, o, "Grapefruit")).collect(),
                }],
            )
            .unwrap()
    }

    #[test]
    fn ass_line_break_migrates_v1_on_concurrent_opens() {
        let (_dir, mut store) = store();
        let id = save_layout_findings(&mut store, &["Grape fruit water"]).findings[0].id;
        let old = decision(id, State::Accepted, Some("Grapefruit"));
        store.decide(std::slice::from_ref(&old)).unwrap();
        let path = store.path().to_path_buf();
        store
            .conn
            .execute_batch(
                "ALTER TABLE decisions DROP COLUMN ass_layout;
                 ALTER TABLE decisions DROP COLUMN retime_skipped;
                 ALTER TABLE findings DROP COLUMN retime;
                 ALTER TABLE scans DROP COLUMN asr_backend;",
            )
            .unwrap();
        store.conn.pragma_update(None, "user_version", 1).unwrap();
        drop(store);
        let ready = std::sync::Barrier::new(2);
        let (mut store, other) = std::thread::scope(|scope| {
            let open = || {
                ready.wait();
                Store::open_at(&path).unwrap()
            };
            let other = scope.spawn(open);
            (open(), other.join().unwrap())
        });
        assert_eq!(other.file_view(A).unwrap().decisions[&id], old);
        assert_eq!(store.file_view(A).unwrap().decisions[&id], old);
        let approval = layout_decision(id);
        assert_eq!(
            store
                .decide_layout(&[(approval.clone(), Some(old))])
                .unwrap(),
            Decided::Written
        );
        assert_eq!(
            store.reopen().unwrap().file_view(A).unwrap().decisions[&id],
            approval,
        );
    }

    #[test]
    fn ass_line_break_refuses_corrupt_approval() {
        let (_dir, mut store) = store();
        let id = save_layout_findings(&mut store, &["Grape fruit water"]).findings[0].id;
        store
            .decide(&[decision(id, State::Accepted, None)])
            .unwrap();
        for malformed in [
            "corrupt",
            "null",
            r#"{"version":2,"source_rows":[],"result_rows":[],"events":[]}"#,
        ] {
            store
                .conn
                .execute("UPDATE decisions SET ass_layout = ?1", [malformed])
                .unwrap();
            assert!(store.file_view(A).is_err(), "{malformed}");
        }
    }

    fn layout_decision(id: u64) -> Decision {
        use crate::store::{AssLayout, AssLayoutEvent};
        Decision {
            layout: Some(AssLayout {
                source_rows: vec!["Grape".into(), "fruit".into(), "water".into()],
                result_rows: vec!["Grape-".into(), "fruit".into()],
                events: vec![AssLayoutEvent {
                    occurrence: typo(A, "Grape fruit water", "Grapefruit").occurrences[0],
                    source: r"0,Dialogue,,0,0,0,,Grape\Nfruit\Nwater".into(),
                    result: r"0,Dialogue,,0,0,0,,Grape-\Nfruit".into(),
                }],
            }),
            ..decision(id, State::Accepted, Some("Grapefruit"))
        }
    }

    #[test]
    fn ass_line_break_never_carries_or_follows_approval() {
        let (_dir, mut store) = store();
        let original = "Grape fruit water";
        let first = save_layout_findings(&mut store, &[original, original]);
        let (older, latest) = (first.findings[0].id, first.findings[1].id);
        assert_eq!(first.findings[0].carry_key(), first.findings[1].carry_key());
        store
            .decide(&[decision(older, State::Accepted, Some("Older"))])
            .unwrap();
        let approval = layout_decision(latest);
        assert_eq!(
            store.decide_layout(&[(approval.clone(), None)]).unwrap(),
            Decided::Written
        );
        let replacement = save_layout_findings(&mut store, &[original, "Other"]);
        let other = replacement.findings[1].id;
        assert_eq!(replacement.carried, []);
        assert_eq!(
            store
                .file_view(A)
                .unwrap()
                .state_of(replacement.findings[0].id),
            State::Pending
        );

        assert_eq!(
            store.decide(std::slice::from_ref(&approval)).unwrap(),
            [Decided::Gone]
        );
        assert_eq!(
            store
                .decide_layout(&[
                    (decision(other, State::Accepted, None), None),
                    (decision(latest, State::Pending, None), Some(approval)),
                ])
                .unwrap(),
            Decided::Gone,
        );
        assert!(store.file_view(A).unwrap().decisions.is_empty());
        assert_eq!(
            current(&store, latest),
            Some((State::Accepted, Some("Grapefruit".into())))
        );
    }

    #[test]
    fn ass_line_break_guarded_batch_preserves_newer_decisions() {
        let (_dir, mut store) = store();
        let saved = save_layout_findings(&mut store, &["Grape fruit water", "Other"]);
        let (id, other) = (saved.findings[0].id, saved.findings[1].id);
        let approval = layout_decision(id);
        let old = decision(id, State::Accepted, Some("Grapefruit"));
        let newer = decision(id, State::Rejected, Some("Newer wording"));
        store.decide(std::slice::from_ref(&old)).unwrap();
        let other_accepted = decision(other, State::Accepted, None);
        let other_pending = decision(other, State::Pending, None);
        assert_eq!(
            store
                .decide_layout(&[
                    (approval.clone(), Some(old.clone())),
                    (other_accepted.clone(), None),
                ])
                .unwrap(),
            Decided::Written,
        );
        let undo = [
            (other_pending.clone(), Some(other_accepted.clone())),
            (old.clone(), Some(approval.clone())),
        ];
        assert_eq!(store.decide_layout(&undo).unwrap(), Decided::Written);
        let restored = store.file_view(A).unwrap();
        assert_eq!(restored.decisions[&id], old);
        assert_eq!(restored.decisions[&other], other_pending);
        assert_eq!(
            store.decide_layout(&[(approval, Some(old))]).unwrap(),
            Decided::Written,
        );
        store
            .decide(&[other_accepted.clone(), newer.clone()])
            .unwrap();
        assert_eq!(store.decide_layout(&undo).unwrap(), Decided::Changed);
        let got = store.file_view(A).unwrap();
        assert_eq!(got.decisions[&id], newer);
        assert_eq!(got.decisions[&other], other_accepted);
    }

    #[test]
    fn a_check_made_again_replaces_the_current_one_and_its_decisions_carry_over() {
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        let tracks = [track("cues")];
        let first = store
            .save(
                &attempt(scan.id, A, &tracks, "2026-10-17T10:01:00Z"),
                vec![Made {
                    with: llm(),
                    lines: 4,
                    findings: vec![
                        typo(A, "leave befor it", "leave before it"),
                        typo(A, "go trough it", "go through it"),
                        typo(A, "Ihave to", "I have to"),
                    ],
                }],
            )
            .unwrap();
        let ids: Vec<u64> = first.findings.iter().map(|f| f.id).collect();
        assert_eq!(ids, [1, 2, 3]);
        assert_eq!(first.carried.len(), 0);
        // Reworded and accepted; rejected; accepted, then cleared.
        store
            .decide(&[
                decision(1, State::Accepted, Some("leave before it!")),
                decision(2, State::Rejected, None),
                decision(3, State::Accepted, None),
                decision(3, State::Pending, None),
            ])
            .unwrap();
        let again = store
            .save(
                &attempt(scan.id, A, &tracks, "2026-10-17T12:00:00Z"),
                vec![Made {
                    with: llm(),
                    lines: 4,
                    findings: vec![
                        typo(A, "Ihave to", "I have to"),
                        typo(A, "go trough it", "go through it"),
                        // The same line, another fix: a finding of its own.
                        typo(A, "leave befor it", "leave beforehand"),
                        typo(A, "leave befor it", "leave before it"),
                    ],
                }],
            )
            .unwrap();
        let ids: Vec<u64> = again.findings.iter().map(|f| f.id).collect();
        assert_eq!(ids, [4, 5, 6, 7]);
        assert_eq!(
            again.carried,
            [
                Decision {
                    finding: 5,
                    ..decision(2, State::Rejected, None)
                },
                Decision {
                    finding: 7,
                    ..decision(1, State::Accepted, Some("leave before it!"))
                },
            ]
        );
        assert_eq!(current(&store, 4), None);
        assert_eq!(current(&store, 6), None);
        assert_eq!(
            current(&store, 7),
            Some((State::Accepted, Some("leave before it!".into())))
        );
        // The first check stays, as history, replaced by the second.
        let checks = checks_of(&store, A);
        assert_eq!(checks, [(1, Some(2), None), (2, None, None)]);
    }

    #[test]
    fn a_carried_decision_never_overrides_one_the_finding_has() {
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        let tracks = [track("cues")];
        let a = attempt(scan.id, A, &tracks, "2026-10-17T10:01:00Z");
        store
            .save(
                &a,
                vec![Made {
                    with: llm(),
                    lines: 1,
                    findings: vec![typo(A, "go trough it", "go through it")],
                }],
            )
            .unwrap();
        store.decide(&[decision(1, State::Accepted, None)]).unwrap();
        // The new check and its finding, the finding's own decision, then the carry.
        let tx = store.write().unwrap();
        let (new, old) = insert_check(&tx, &a, &llm(), 1, None).unwrap();
        let finding = insert_finding(&tx, new, &typo(A, "go trough it", "go through it")).unwrap();
        insert_decision(&tx, &decision(finding, State::Rejected, None)).unwrap();
        assert_eq!(carry(&tx, A, old.unwrap(), new).unwrap(), []);
        tx.commit().unwrap();
        assert_eq!(current(&store, finding), Some((State::Rejected, None)));
    }

    #[test]
    fn a_timing_finding_takes_the_decision_of_the_same_fix_on_its_own_track_only() {
        use crate::store::{Basis, FixStretch, TimingFix};
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        let tracks = [track("cues")];
        let late = |track, frames| Finding {
            style: String::new(),
            original: "1 frame late".into(),
            suggestion: "shift 1 frame earlier".into(),
            source: "timing".into(),
            timing: Some(TimingFix {
                track,
                frame_ns: 41_708_333,
                stretches: vec![FixStretch {
                    from_ms: None,
                    to_ms: None,
                    frames,
                    first: None,
                    last: None,
                    frame_ms: Some(1000),
                }],
                unshifted: vec![],
                scope: None,
                basis: Basis::Cuts {
                    times: 85,
                    agreeing: 2,
                    windows: 2,
                },
            }),
            ..typo(A, "", "")
        };
        let timing = CheckedWith::timing(&["eng".into()], 1);
        let save = |store: &mut Store, findings| {
            store
                .save(
                    &attempt(scan.id, A, &tracks, "2026-10-17T10:01:00Z"),
                    vec![Made {
                        with: timing.clone(),
                        lines: 0,
                        findings,
                    }],
                )
                .unwrap()
        };
        save(&mut store, vec![late(2, 1), late(4, 1)]);
        store
            .decide(&[
                decision(1, State::Accepted, None),
                decision(2, State::Rejected, None),
            ])
            .unwrap();
        // Each track's finding takes its own track's decision, never the other's.
        let again = save(&mut store, vec![late(4, 1), late(2, 1)]);
        let carried: Vec<(u64, State)> =
            again.carried.iter().map(|d| (d.finding, d.state)).collect();
        assert_eq!(carried, [(3, State::Rejected), (4, State::Accepted)]);
        // Another fix of the same track is another finding.
        let other = save(&mut store, vec![late(2, 2)]);
        assert_eq!(other.carried, []);
    }

    #[test]
    fn a_timing_decision_carries_by_its_track_and_stretches_whatever_the_rules_rest_them_on() {
        use crate::store::{Basis, FixStretch, LineRef, TimingFix};
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        let tracks = [track("cues")];
        let line = |raw: &str, start_ms| LineRef {
            raw: raw.into(),
            start_ms,
            end_ms: start_ms + 2000,
        };
        // Late to `to_ms` by `frames`, then in sync; read with `times` cuts, shown by `frame_ms`,
        // its first line `first`.
        let fix = |to_ms: i64, frames, times, frame_ms, first: &str| Finding {
            style: String::new(),
            original: format!("partial, from {times} times"),
            suggestion: "shift earlier: start – 0:07:55.78".into(),
            source: "timing".into(),
            timing: Some(TimingFix {
                track: 2,
                frame_ns: 41_708_333,
                stretches: vec![
                    FixStretch {
                        from_ms: None,
                        to_ms: Some(to_ms),
                        frames,
                        first: Some(line(first, 1000)),
                        last: Some(line("Last.", 470_000)),
                        frame_ms: Some(frame_ms),
                    },
                    FixStretch {
                        from_ms: Some(to_ms + 5000),
                        to_ms: None,
                        frames: 0,
                        first: None,
                        last: None,
                        frame_ms: None,
                    },
                ],
                unshifted: vec![],
                scope: None,
                basis: Basis::Cuts {
                    times,
                    agreeing: 2,
                    windows: 2,
                },
            }),
            ..typo(A, "", "")
        };
        let timing = CheckedWith::timing(&["eng".into()], 1);
        let save = |store: &mut Store, finding: Finding| {
            store
                .save(
                    &attempt(scan.id, A, &tracks, "2026-10-17T10:01:00Z"),
                    vec![Made {
                        with: timing.clone(),
                        lines: 0,
                        findings: vec![finding],
                    }],
                )
                .unwrap()
        };
        save(&mut store, fix(475_780, 1, 289, 246_788, "First."));
        store.decide(&[decision(1, State::Accepted, None)]).unwrap();
        // New rules: other counts and words, another frame to show it by, another first line.
        let again = save(
            &mut store,
            fix(475_780, 1, 301, 250_000, "First, read again."),
        );
        let carried: Vec<(u64, State)> =
            again.carried.iter().map(|d| (d.finding, d.state)).collect();
        assert_eq!(carried, [(2, State::Accepted)]);
        // A stretch that ends elsewhere is another fix, and so is one moved by another count.
        assert_eq!(
            save(&mut store, fix(476_000, 1, 301, 250_000, "First.")).carried,
            []
        );
        store.decide(&[decision(3, State::Rejected, None)]).unwrap();
        assert_eq!(
            save(&mut store, fix(476_000, 2, 301, 250_000, "First.")).carried,
            []
        );
    }

    #[test]
    fn mixed_acceptance_carries_only_for_the_same_edit() {
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        let tracks = [track("cues")];
        let timing = CheckedWith::timing(&["eng".into()], 1);
        let save = |store: &mut Store, value: &serde_json::Value, wording: &str| {
            let finding = Finding {
                source: "timing".into(),
                original: wording.into(),
                timing: Some(serde_json::from_value(value.clone()).unwrap()),
                ..typo(A, "", "")
            };
            store
                .save(
                    &attempt(scan.id, A, &tracks, "2026-10-17T10:01:00Z"),
                    vec![Made {
                        with: timing.clone(),
                        lines: 0,
                        findings: vec![finding],
                    }],
                )
                .unwrap()
                .carried
        };
        let mut fix = serde_json::json!({
            "track": 2, "frame_ns": 40_000_000,
            "stretches": [
                {"from_ms": null, "to_ms": 800, "frames": 0},
                {"from_ms": 1000, "to_ms": 1160, "frames": 2},
                {"from_ms": 1600, "to_ms": null, "frames": 0}
            ],
            "basis": {"kind": "cuts", "times": 6, "agreeing": 1, "windows": 1},
            "scope": {"events": [
                {"raw": "Prefix", "before_ns": [400_000_000, 800_000_000], "after_ns": null},
                {"raw": "Moving", "before_ns": [1_000_000_000, 1_160_000_000], "after_ns": [920_000_000, 1_080_000_000]}
            ]}
        });
        assert_eq!(save(&mut store, &fix, "first evidence"), []);
        store.decide(&[decision(1, State::Accepted, None)]).unwrap();
        fix["scope"]["events"].as_array_mut().unwrap().reverse();
        let carried = save(&mut store, &fix, "different evidence");
        assert_eq!(carried[0].state, State::Accepted);
        let mut changed = fix.clone();
        changed["scope"]["events"][0]["raw"] = "Replaced".into();
        assert_eq!(save(&mut store, &changed, "different moving row"), []);
        store.decide(&[decision(3, State::Accepted, None)]).unwrap();
        changed["unshifted"] =
            serde_json::json!([{"raw": "another", "start_ms": 1000, "end_ms": 1160}]);
        assert_eq!(save(&mut store, &changed, "different exclusion"), []);
        store.decide(&[decision(4, State::Accepted, None)]).unwrap();
        changed["unshifted"][0]["start_ms"] = 1040.into();
        assert_eq!(save(&mut store, &changed, "different exclusion times"), []);
        store.decide(&[decision(5, State::Accepted, None)]).unwrap();
        changed["scope"] = serde_json::Value::Null;
        assert_eq!(save(&mut store, &changed, "legacy"), []);
    }

    #[test]
    fn forced_recheck_schedules_timing_after_a_text_only_swap_restamps_the_check() {
        use crate::{llm, scan, settings::Settings, timing};
        let (dir, mut store) = store();
        let file = dir.path().join("subtitles.mkv");
        let files = std::slice::from_ref(&file);
        std::fs::write(&file, b"before text fixes").unwrap();
        let path = file.to_str().unwrap();
        let mut h = header("2026-10-17T10:00:00Z");
        h.prompt_version = llm::PROMPT_VERSION;
        let run = store.begin_scan(&h, files).unwrap();
        let (backend, langs) = scan::resume(
            &run,
            None,
            None,
            &[],
            &Settings::parse(dir.path(), "").unwrap(),
        )
        .unwrap();
        let from = scan::file_stamp(&file).unwrap();
        let a = Attempt {
            size: from.0,
            mtime: from.1,
            ..attempt(run.id, path, &[], "2026-10-17T10:01:00Z")
        };
        let checked = CheckedWith::timing(&langs, timing::RULES_VERSION);
        let saved = store
            .save(
                &a,
                vec![
                    Made {
                        with: CheckedWith::new(&backend.label, &langs, llm::PROMPT_VERSION),
                        lines: 1,
                        findings: vec![typo(path, "Before.", "After.")],
                    },
                    Made {
                        with: checked.clone(),
                        lines: 1,
                        findings: vec![],
                    },
                ],
            )
            .unwrap();
        std::fs::write(&file, b"after text fixes").unwrap();
        let to = scan::file_stamp(&file).unwrap();
        let swap = Swapped {
            path: path.into(),
            from,
            to,
        };
        let mark = Applied {
            finding: saved.findings[0].id,
            at: a.at,
        };
        assert!(store.mark_applied(&[mark], Some(&swap)).unwrap());
        assert!(store.is_fresh(path, to.0, to.1, &checked).unwrap());
        let mut opts = scan::Options {
            jobs: backend.jobs,
            backend,
            langs,
            force: false,
            verbose: false,
            into: Some(run.name),
            chunk_lines: None,
            asr: None,
        };
        let mut log = std::io::sink();
        assert!(matches!(
            scan::plan(files, &opts, &mut store, &mut log).unwrap(),
            scan::Planned::Nothing(_)
        ));
        opts.force = true;
        let scan::Planned::Scan(recheck) = scan::plan(files, &opts, &mut store, &mut log).unwrap()
        else {
            panic!("forced recheck skipped a restamped file");
        };
        assert_eq!(recheck.todo(), &[(file, vec![Check::Llm, Check::Timing])]);
    }

    /// Whether a scan at `when` that failed on `A`, or checked it, leaves it fresh.
    fn tried(store: &mut Store, when: &str, failed: bool) -> bool {
        let scan = store.begin_scan(&header(when), &[A.into()]).unwrap();
        let tracks = [track("[eng]")];
        let a = attempt(scan.id, A, &tracks, when);
        if failed {
            store.fail(&a, &[(llm(), 1)], "HTTP 400").unwrap();
        } else {
            let made = Made {
                with: llm(),
                lines: 1,
                findings: vec![],
            };
            store.save(&a, vec![made]).unwrap();
        }
        store.is_fresh(A, a.size, a.mtime, &llm()).unwrap()
    }

    #[test]
    fn the_attempt_made_last_is_the_latest_though_the_clock_was_set_back_before_it() {
        let (dir, mut store) = store();
        // Two processes, each with a connection of its own.
        let mut other = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
        let failed = |store: &Store| store.file_view(A).unwrap().files[0].error.is_some();
        for (ahead, back) in [
            ("2026-10-18T10:00:00Z", "2026-10-17T10:00:00Z"),
            // Less than the later attempt's part of a second before the last moment there is.
            ("9999-12-30T22:00:00.9Z", "2026-10-17T10:00:00.999999999Z"),
            // The last moment there is.
            ("9999-12-30T22:00:00.999999999Z", "2026-10-17T10:00:00Z"),
        ] {
            assert!(!tried(&mut store, ahead, true));
            assert!(tried(&mut other, back, false));
            assert!(!failed(&store));
            assert!(tried(&mut store, ahead, false));
            assert!(!tried(&mut other, back, true));
            assert!(failed(&store));
        }
    }

    #[test]
    fn a_file_with_an_attempt_from_the_future_is_checked_once_more_and_not_every_time() {
        let (_dir, mut store) = store();
        tried(&mut store, "2026-10-16T10:00:00Z", true);
        tried(&mut store, "2026-10-17T10:00:00Z", false);
        // As a subcheck that took a scan's time as it was could leave it.
        let ahead = "UPDATE checks SET at = '2030-01-01T00:00:00Z' WHERE error IS NOT NULL";
        store.conn.execute(ahead, []).unwrap();
        let a = attempt(1, A, &[], "2026-10-18T10:00:00Z");
        assert!(!store.is_fresh(A, a.size, a.mtime, &llm()).unwrap());
        assert!(tried(&mut store, "2026-10-18T10:00:00Z", false));
    }

    #[test]
    fn a_failed_attempt_replaces_nothing_and_is_retried_until_a_save_succeeds() {
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        let tracks = [track("cues")];
        let a = attempt(scan.id, A, &tracks, "2026-10-17T10:01:00Z");
        let timing = CheckedWith::timing(&["eng".into()], 1);
        let both = || {
            vec![
                Made {
                    with: llm(),
                    lines: 4,
                    findings: vec![typo(A, "go trough it", "go through it")],
                },
                Made {
                    with: CheckedWith::timing(&["eng".into()], 1),
                    lines: 4,
                    findings: vec![],
                },
            ]
        };
        store.save(&a, both()).unwrap();
        assert!(store.is_fresh(A, 10, a.mtime, &llm()).unwrap());
        assert!(store.is_fresh(A, 10, a.mtime, &timing).unwrap());
        store.fail(&a, &[(llm(), 4)], "LLM: boom").unwrap();
        let checks = checks_of(&store, A);
        assert_eq!(
            checks,
            [
                (1, None, None),
                (2, None, None),
                (3, None, Some("LLM: boom".into())),
            ]
        );
        // The failed LLM attempt is newer than the LLM check, so a scan makes it again; the
        // timing check has no failed attempt of its own and stays fresh.
        assert!(!store.is_fresh(A, 10, a.mtime, &llm()).unwrap());
        assert!(store.is_fresh(A, 10, a.mtime, &timing).unwrap());
        // A later save of that kind is newer than the failure.
        store.save(&a, both()).unwrap();
        assert!(store.is_fresh(A, 10, a.mtime, &llm()).unwrap());
        assert!(store.is_fresh(A, 10, a.mtime, &timing).unwrap());
    }

    /// Each check of `path`, oldest first: its size and mtime.
    fn stamps_of(store: &Store, path: &str) -> Vec<(u64, Timestamp)> {
        let mut stmt = store
            .conn
            .prepare("SELECT size, mtime FROM checks WHERE path = ?1 ORDER BY id")
            .unwrap();
        stmt.query_map([path], |r| Ok((r.get(0)?, time(r, 1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn a_swap_moves_the_current_checks_that_were_of_the_file_apply_read() {
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        let tracks = [track("cues")];
        let a = attempt(scan.id, A, &tracks, "2026-10-17T10:01:00Z");
        let timing = CheckedWith::timing(&["eng".into()], 1);
        // A failed timing attempt (1); an LLM check (2) that another (3) replaces; and a timing
        // check (4), newer than the failure.
        store
            .fail(&a, &[(timing.clone(), 4)], "timing: boom")
            .unwrap();
        store
            .save(
                &a,
                vec![Made {
                    with: llm(),
                    lines: 4,
                    findings: vec![],
                }],
            )
            .unwrap();
        let saved = store
            .save(
                &a,
                vec![
                    Made {
                        with: llm(),
                        lines: 4,
                        findings: vec![typo(A, "go trough it", "go through it")],
                    },
                    Made {
                        with: timing.clone(),
                        lines: 4,
                        findings: vec![],
                    },
                ],
            )
            .unwrap();
        let fix = Applied {
            finding: saved.findings[0].id,
            at: at("2026-10-18T09:00:00Z"),
        };
        let old = (10, a.mtime);
        let new = (12, at("2026-10-18T09:00:00Z"));
        // From a stamp the checks were not made of (the file changed after the scan): nothing
        // moves, and the mark is saved all the same.
        let elsewhere = Swapped {
            path: A.into(),
            from: (11, a.mtime),
            to: new,
        };
        assert!(
            !store
                .mark_applied(std::slice::from_ref(&fix), Some(&elsewhere))
                .unwrap()
        );
        assert_eq!(stamps_of(&store, A), [old; 4]);
        let marks: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM applied", [], |r| r.get(0))
            .unwrap();
        assert_eq!(marks, 1);
        // From the stamp they were made of: the current checks of both kinds move; the failed
        // attempt and the replaced check stay as they were.
        let swapped = Swapped {
            path: A.into(),
            from: old,
            to: new,
        };
        assert!(store.mark_applied(&[], Some(&swapped)).unwrap());
        assert_eq!(stamps_of(&store, A), [old, old, new, new]);
        assert!(store.is_fresh(A, new.0, new.1, &llm()).unwrap());
        assert!(store.is_fresh(A, new.0, new.1, &timing).unwrap());
        assert!(!store.is_fresh(A, old.0, old.1, &llm()).unwrap());
        // No swap: the marks alone.
        assert!(!store.mark_applied(&[fix], None).unwrap());
    }

    #[test]
    fn saving_one_kind_of_check_leaves_the_current_check_of_another_kind_and_its_decisions() {
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        let tracks = [track("cues")];
        let a = attempt(scan.id, A, &tracks, "2026-10-17T10:01:00Z");
        // An LLM-style finding under a timing check, on purpose: with no kind guard in the carry,
        // the LLM check saved next would take its decision from it.
        store
            .save(
                &a,
                vec![Made {
                    with: CheckedWith::timing(&["eng".into()], 1),
                    lines: 0,
                    findings: vec![typo(A, "go trough it", "go through it")],
                }],
            )
            .unwrap();
        store.decide(&[decision(1, State::Accepted, None)]).unwrap();
        let saved = store
            .save(
                &a,
                vec![Made {
                    with: llm(),
                    lines: 4,
                    findings: vec![typo(A, "go trough it", "go through it")],
                }],
            )
            .unwrap();
        assert_eq!(saved.carried, []);
        assert_eq!(checks_of(&store, A), [(1, None, None), (2, None, None)]);
        assert_eq!(current(&store, 1), Some((State::Accepted, None)));
        assert_eq!(current(&store, 2), None);
    }

    #[test]
    fn a_failed_attempt_between_two_saves_is_not_replaced_and_the_old_size_is_stale() {
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        let tracks = [track("cues")];
        let a = attempt(scan.id, A, &tracks, "2026-10-17T10:01:00Z");
        let made = || {
            vec![Made {
                with: llm(),
                lines: 4,
                findings: vec![typo(A, "go trough it", "go through it")],
            }]
        };
        store.save(&a, made()).unwrap();
        store.decide(&[decision(1, State::Accepted, None)]).unwrap();
        store.fail(&a, &[(llm(), 4)], "LLM: boom").unwrap();
        let bigger = Attempt { size: 11, ..a };
        let saved = store.save(&bigger, made()).unwrap();
        assert_eq!(
            checks_of(&store, A),
            [
                (1, Some(3), None),
                (2, None, Some("LLM: boom".into())),
                (3, None, None),
            ]
        );
        let carried: Vec<(u64, State)> =
            saved.carried.iter().map(|d| (d.finding, d.state)).collect();
        assert_eq!(carried, [(2, State::Accepted)]);
        assert!(store.is_fresh(A, 11, a.mtime, &llm()).unwrap());
        assert!(!store.is_fresh(A, 10, a.mtime, &llm()).unwrap());
    }

    #[test]
    fn of_findings_with_one_carry_key_the_one_decided_last_carries_unless_it_was_cleared() {
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        let tracks = [track("cues")];
        let a = attempt(scan.id, A, &tracks, "2026-10-17T10:01:00Z");
        let twins = || {
            vec![Made {
                with: llm(),
                lines: 4,
                findings: vec![
                    typo(A, "go trough it", "go through it"),
                    typo(A, "go trough it", "go through it"),
                ],
            }]
        };
        store.save(&a, twins()).unwrap();
        store
            .decide(&[
                decision(1, State::Accepted, None),
                decision(2, State::Rejected, None),
            ])
            .unwrap();
        // One decision for each new finding, the later-decided one.
        let again = store.save(&a, twins()).unwrap();
        let carried: Vec<(u64, State)> =
            again.carried.iter().map(|d| (d.finding, d.state)).collect();
        assert_eq!(carried, [(3, State::Rejected), (4, State::Rejected)]);
        // A later decision cleared back to pending is none to carry: the earlier one is.
        store
            .decide(&[
                decision(3, State::Accepted, None),
                decision(4, State::Rejected, None),
                decision(4, State::Pending, None),
            ])
            .unwrap();
        let last = store.save(&a, twins()).unwrap();
        let carried: Vec<(u64, State)> =
            last.carried.iter().map(|d| (d.finding, d.state)).collect();
        assert_eq!(carried, [(5, State::Accepted), (6, State::Accepted)]);
    }

    #[test]
    fn a_check_is_fresh_for_the_file_as_it_is_and_what_checked_it() {
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[])
            .unwrap();
        let cues = [track("cues")];
        let save = |store: &mut Store, path: &str, tracks: &[TrackRecord], truncated| {
            let a = Attempt {
                truncated,
                ..attempt(scan.id, path, tracks, "2026-10-17T10:01:00Z")
            };
            store
                .save(
                    &a,
                    vec![Made {
                        with: llm(),
                        lines: 4,
                        findings: vec![],
                    }],
                )
                .unwrap();
        };
        save(&mut store, A, &cues, None);
        let mtime = at("2026-10-17T10:00:00Z");
        let fresh = |store: &Store, path, size, mtime, with: &CheckedWith| {
            store.is_fresh(path, size, mtime, with).unwrap()
        };
        assert!(fresh(&store, A, 10, mtime, &llm()));
        assert!(!fresh(&store, A, 11, mtime, &llm()));
        assert!(!fresh(&store, A, 10, at("2026-10-17T10:00:01Z"), &llm()));
        assert!(!fresh(&store, "/m/Show/E02.mkv", 10, mtime, &llm()));
        // Another backend, other languages, or a new prompt is another check.
        let gpt = CheckedWith::new("gpt", &["eng".into()], 1);
        let und = CheckedWith::new("claude", &["und".into()], 1);
        let v2 = CheckedWith::new("claude", &["eng".into()], 2);
        for with in [&gpt, &und, &v2] {
            assert!(!fresh(&store, A, 10, mtime, with), "{with:?}");
        }
        // Languages are a set; and the timing check is a check of its own.
        let repeated = CheckedWith::new("claude", &["eng".into(), "eng".into()], 1);
        assert!(fresh(&store, A, 10, mtime, &repeated));
        let timing = CheckedWith::timing(&["eng".into()], 1);
        assert!(!fresh(&store, A, 10, mtime, &timing));
        // A partial copy, or a track that could not be read: checked on every scan.
        let cut = "/m/Show/cut.mkv";
        let truncated = Truncated {
            declared_end: 20,
            file_size: 10,
        };
        save(&mut store, cut, &cues, Some(truncated));
        assert!(!fresh(&store, cut, 10, mtime, &llm()));
        let lost = "/m/Show/lost.mkv";
        save(
            &mut store,
            lost,
            &[track("skipped: unsupported: bzlib")],
            None,
        );
        assert!(!fresh(&store, lost, 10, mtime, &llm()));
    }

    #[test]
    fn llm_calls_read_back_with_their_numbers_or_none() {
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[])
            .unwrap();
        let calls = [
            LlmCall {
                file: A.into(),
                lines: 4,
                usage: Some(Usage {
                    input_tokens: 1203,
                    output_tokens: 40,
                    cache_read_tokens: Some(200),
                    cache_write_tokens: Some(1000),
                    cost_usd: Some(0.0125),
                }),
            },
            LlmCall {
                file: A.into(),
                lines: 4,
                usage: Some(Usage {
                    input_tokens: 1500,
                    output_tokens: 40,
                    ..Usage::default()
                }),
            },
            LlmCall {
                file: A.into(),
                lines: 4,
                usage: None,
            },
        ];
        store.add_usage(scan.id, &calls).unwrap();
        assert_eq!(store.usage(scan.id).unwrap(), calls);
        assert_eq!(store.usage(scan.id + 1).unwrap(), []);
    }

    #[test]
    fn two_writers_wait_for_each_other_within_the_busy_timeout() {
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        let tracks = [track("cues")];
        store
            .save(
                &attempt(scan.id, A, &tracks, "2026-10-17T10:01:00Z"),
                vec![Made {
                    with: llm(),
                    lines: 1,
                    findings: vec![typo(A, "go trough it", "go through it")],
                }],
            )
            .unwrap();
        let mut other = store.reopen().unwrap();
        let held = store.write().unwrap();
        let start = std::time::Instant::now();
        let waited = std::thread::spawn(move || {
            let done = other.decide(&[decision(1, State::Accepted, None)]);
            (done, start.elapsed(), other)
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        held.commit().unwrap();
        let (done, waited_for, mut other) = waited.join().unwrap();
        done.unwrap();
        assert!(
            waited_for >= std::time::Duration::from_millis(250),
            "{waited_for:?}"
        );
        assert_eq!(current(&store, 1), Some((State::Accepted, None)));
        // Past the timeout, the write fails as busy.
        other
            .conn
            .busy_timeout(std::time::Duration::from_millis(50))
            .unwrap();
        let held = store.write().unwrap();
        let e = other
            .decide(&[decision(1, State::Rejected, None)])
            .unwrap_err();
        assert!(is_busy(&e), "{e}");
        drop(held);
    }

    /// Three checks of A in a row: the first two find the same three typos (IDs 1–3, 4–6), the
    /// third `last` (from 7).
    fn checked_three_times(store: &mut Store, last: Vec<Finding>) {
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        let tracks = [track("cues")];
        let three = || {
            vec![
                typo(A, "leave befor it", "leave before it"),
                typo(A, "go trough it", "go through it"),
                typo(A, "Ihave to", "I have to"),
            ]
        };
        for findings in [three(), three(), last] {
            store
                .save(
                    &attempt(scan.id, A, &tracks, "2026-10-17T10:01:00Z"),
                    vec![Made {
                        with: llm(),
                        lines: 3,
                        findings,
                    }],
                )
                .unwrap();
        }
    }

    #[test]
    fn a_decision_on_a_replaced_finding_follows_it_to_the_current_check() {
        let (_dir, mut store) = store();
        checked_three_times(
            &mut store,
            vec![
                typo(A, "leave befor it", "leave before it"),
                typo(A, "go trough it", "go through it"),
                typo(A, "Ihave to", "I have to"),
            ],
        );
        // Review read the first check; two have replaced it since.
        let outcomes = store
            .decide(&[
                decision(2, State::Rejected, None),
                decision(9, State::Accepted, Some("I have to!")),
            ])
            .unwrap();
        assert_eq!(outcomes, [Decided::Followed(vec![8]), Decided::Written]);
        assert_eq!(current(&store, 8), Some((State::Rejected, None)));
        assert_eq!(current(&store, 2), None, "nothing on the replaced finding");
        assert_eq!(
            current(&store, 9),
            Some((State::Accepted, Some("I have to!".into())))
        );
        // An undo is a decision too, and follows the same way.
        assert_eq!(
            store.decide(&[decision(2, State::Pending, None)]).unwrap(),
            [Decided::Followed(vec![8])]
        );
        assert_eq!(current(&store, 8), Some((State::Pending, None)));
    }

    #[test]
    fn a_decision_on_a_finding_that_did_not_come_back_is_not_written() {
        let (_dir, mut store) = store();
        checked_three_times(&mut store, vec![typo(A, "Ihave to", "I have to")]);
        let rows = |store: &Store| -> i64 {
            store
                .conn
                .query_row("SELECT COUNT(*) FROM decisions", [], |r| r.get(0))
                .unwrap()
        };
        let before = rows(&store);
        assert_eq!(
            store.decide(&[decision(2, State::Rejected, None)]).unwrap(),
            [Decided::Gone]
        );
        assert_eq!(rows(&store), before);
    }

    #[test]
    fn delete_empty_scan_removes_only_scans_without_checks_or_usage() {
        let (_dir, mut store) = store();
        let empty = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        assert!(store.delete_empty_scan(empty.id).unwrap());
        assert_eq!(store.scan_named(&empty.name).unwrap(), None);
        assert_eq!(store.show_folders().unwrap(), []);

        let with_check = store
            .begin_scan(&header("2026-10-17T10:01:00Z"), &[A.into()])
            .unwrap();
        store
            .save(
                &attempt(with_check.id, A, &[track("cues")], "2026-10-17T10:01:30Z"),
                vec![Made {
                    with: llm(),
                    lines: 4,
                    findings: vec![],
                }],
            )
            .unwrap();
        assert!(!store.delete_empty_scan(with_check.id).unwrap());
        assert_eq!(
            store.scan_named(&with_check.name).unwrap(),
            Some(with_check)
        );

        let with_usage = store
            .begin_scan(&header("2026-10-17T10:02:00Z"), &[A.into()])
            .unwrap();
        store
            .add_usage(
                with_usage.id,
                &[LlmCall {
                    file: A.into(),
                    lines: 4,
                    usage: None,
                }],
            )
            .unwrap();
        assert!(!store.delete_empty_scan(with_usage.id).unwrap());
        assert_eq!(
            store.scan_named(&with_usage.name).unwrap(),
            Some(with_usage)
        );
    }

    fn sample_asr_finding(new_start_ms: i64) -> Finding {
        use crate::asr::place::{PlaceSummary, PlacementClass};
        use crate::store::{RetimeCue, RetimeFix, RetimeTrackKind};

        Finding {
            id: 0,
            file: A.into(),
            style: String::new(),
            original: "median 400 ms".into(),
            suggestion: "retime 2 cues".into(),
            reason: "95% word match".into(),
            source: "asr".into(),
            occurrences: vec![],
            before: vec![],
            after: vec![],
            timing: None,
            retime: Some(Box::new(RetimeFix {
                track: 6,
                kind: RetimeTrackKind::Srt,
                block_count: 2,
                phase_ms: 0,
                untouched_blocks: 0,
                audio_track: 1,
                audio_name: "English".into(),
                audio_language: "eng".into(),
                lead_ms: 150,
                summary: PlaceSummary {
                    total_cues: 2,
                    total_words: 4,
                    matched_words: 4,
                    word_match_pct: 100,
                    has_vad: true,
                    median_move_ms: 400,
                    p90_move_ms: 400,
                    max_move_ms: 400,
                    vad_confirmed: 2,
                    word_only: 0,
                    gap_filled: 0,
                    shifted: 0,
                    sound: 0,
                    flagged: 0,
                },
                cues: vec![
                    RetimeCue {
                        block: 0,
                        style: String::new(),
                        raw: "Line one.".into(),
                        before_ns: (1_000_000_000, 2_000_000_000),
                        after_ns: (new_start_ms * 1_000_000, (new_start_ms + 1_000) * 1_000_000),
                        old_start_ms: 1_000,
                        old_end_ms: 2_000,
                        new_start_ms,
                        new_end_ms: new_start_ms + 1_000,
                        class: PlacementClass::VadConfirmed,
                        flags: vec![],
                        move_ms: new_start_ms - 1_000,
                        text_preview: String::new(),
                    },
                    RetimeCue {
                        block: 1,
                        style: String::new(),
                        raw: "Line two.".into(),
                        before_ns: (4_000_000_000, 5_000_000_000),
                        after_ns: (4_400_000_000, 5_400_000_000),
                        old_start_ms: 4_000,
                        old_end_ms: 5_000,
                        new_start_ms: 4_400,
                        new_end_ms: 5_400,
                        class: PlacementClass::VadConfirmed,
                        flags: vec![],
                        move_ms: 400,
                        text_preview: String::new(),
                    },
                ],
                flagged_order: vec![],
                paired: vec![],
            })),
        }
    }

    #[test]
    fn asr_check_roundtrips_retime_fix_and_carries_pending_nonempty_skips() {
        let (_dir, mut store) = store();
        let mut h = header("2026-10-17T10:00:00Z");
        h.asr_backend = Some("whisper:ggml-small.en-q5_1".into());
        let scan = store.begin_scan(&h, &[A.into()]).unwrap();
        assert_eq!(
            store
                .scan_named(&scan.name)
                .unwrap()
                .unwrap()
                .header
                .asr_backend,
            Some("whisper:ggml-small.en-q5_1".into())
        );

        let tracks = [track("cues")];
        let asr_with = CheckedWith::asr("whisper:ggml-small.en-q5_1", &["eng".into()], 1);
        let first = store
            .save(
                &attempt(scan.id, A, &tracks, "2026-10-17T10:01:00Z"),
                vec![Made {
                    with: asr_with.clone(),
                    lines: 0,
                    findings: vec![sample_asr_finding(1_400)],
                }],
            )
            .unwrap();
        let fid = first.findings[0].id;
        assert!(
            store
                .is_fresh(A, 10, at("2026-10-17T10:00:00Z"), &asr_with)
                .unwrap()
        );

        let pending_skips = Decision {
            finding: fid,
            state: State::Pending,
            edited: None,
            layout: None,
            retime_skipped: vec![1],
            at: at("2026-10-17T10:02:00Z"),
        };
        store.decide(std::slice::from_ref(&pending_skips)).unwrap();
        let view = store.run_view(&scan).unwrap();
        assert_eq!(view.findings[0].retime, first.findings[0].retime);
        assert_eq!(view.decisions[&fid].retime_skipped, vec![1]);

        let second = store
            .save(
                &attempt(scan.id, A, &tracks, "2026-10-17T10:03:00Z"),
                vec![Made {
                    with: asr_with.clone(),
                    lines: 0,
                    findings: vec![sample_asr_finding(1_400)],
                }],
            )
            .unwrap();
        assert_eq!(second.carried.len(), 1);
        assert_eq!(second.carried[0].finding, second.findings[0].id);
        assert_eq!(second.carried[0].state, State::Pending);
        assert_eq!(second.carried[0].retime_skipped, vec![1]);

        let second_id = second.findings[0].id;
        store
            .decide(&[Decision {
                finding: second_id,
                state: State::Pending,
                edited: None,
                layout: None,
                retime_skipped: vec![],
                at: at("2026-10-17T10:03:30Z"),
            }])
            .unwrap();
        let empty_pending = store
            .save(
                &attempt(scan.id, A, &tracks, "2026-10-17T10:03:45Z"),
                vec![Made {
                    with: asr_with.clone(),
                    lines: 0,
                    findings: vec![sample_asr_finding(1_400)],
                }],
            )
            .unwrap();
        assert_eq!(empty_pending.carried, []);

        store
            .decide(&[Decision {
                finding: empty_pending.findings[0].id,
                state: State::Pending,
                edited: None,
                layout: None,
                retime_skipped: vec![1],
                at: at("2026-10-17T10:03:50Z"),
            }])
            .unwrap();
        let third = store
            .save(
                &attempt(scan.id, A, &tracks, "2026-10-17T10:04:00Z"),
                vec![Made {
                    with: asr_with,
                    lines: 0,
                    findings: vec![sample_asr_finding(1_600)],
                }],
            )
            .unwrap();
        assert_eq!(third.carried, []);
    }

    #[test]
    fn set_asr_backend_updates_null_scans_row() {
        let (_dir, mut store) = store();
        let scan = store
            .begin_scan(&header("2026-10-17T10:00:00Z"), &[A.into()])
            .unwrap();
        assert_eq!(scan.header.asr_backend, None);
        store.set_asr_backend(scan.id, "whisper:small.en").unwrap();
        assert_eq!(
            store
                .scan_named(&scan.name)
                .unwrap()
                .unwrap()
                .header
                .asr_backend,
            Some("whisper:small.en".into())
        );
    }
}
