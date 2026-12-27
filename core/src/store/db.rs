//! The database: where it is, how it is opened, and its schema.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;
#[cfg(not(target_family = "wasm"))]
use std::time::Instant;

use anyhow::{Context, bail};
use rusqlite::{Connection, TransactionBehavior};

use super::state_dir_from;

/// The schema this subcheck makes and reads, kept in the database's `user_version`. A later
/// change is a migration keyed on the number.
pub const SCHEMA_VERSION: i64 = 3;

/// How long a writer waits for another's transaction before it gives up.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// A nested value is JSON, written by the serde type the rest of subcheck has for it;
/// a time is a `jiff::Timestamp` as text. `check`, `before` and `after` are quoted because SQLite
/// reads them as keywords: `CHECK` starts a constraint, `BEFORE` and `AFTER` belong to triggers.
///
/// A check's `replaced_by` is deferred to the commit: a check made again points the current one at
/// the new one's ID before the new row exists, since the partial unique index allows only one
/// current check of a kind per file at a time (see `write::insert_check`).
const SCHEMA: &str = r#"
CREATE TABLE scans (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    started TEXT NOT NULL,
    backend TEXT NOT NULL,
    langs TEXT NOT NULL,
    prompt_version INTEGER NOT NULL,
    version TEXT NOT NULL,
    command TEXT NOT NULL,
    asr_backend TEXT
);
CREATE TABLE scan_files (
    scan INTEGER NOT NULL REFERENCES scans(id),
    path TEXT NOT NULL,
    PRIMARY KEY (scan, path)
);
CREATE TABLE checks (
    id INTEGER PRIMARY KEY,
    scan INTEGER NOT NULL REFERENCES scans(id),
    path TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('llm', 'timing', 'asr')),
    size INTEGER NOT NULL,
    mtime TEXT NOT NULL,
    backend TEXT NOT NULL,
    langs TEXT NOT NULL,
    version INTEGER NOT NULL,
    lines INTEGER NOT NULL,
    tracks TEXT NOT NULL,
    truncated TEXT,
    error TEXT,
    at TEXT NOT NULL,
    replaced_by INTEGER REFERENCES checks(id) DEFERRABLE INITIALLY DEFERRED
);
CREATE UNIQUE INDEX checks_current ON checks(path, kind)
    WHERE replaced_by IS NULL AND error IS NULL;
CREATE INDEX checks_path ON checks(path);
CREATE TABLE findings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    "check" INTEGER NOT NULL REFERENCES checks(id),
    path TEXT NOT NULL,
    style TEXT NOT NULL,
    original TEXT NOT NULL,
    suggestion TEXT NOT NULL,
    reason TEXT NOT NULL,
    source TEXT NOT NULL,
    occurrences TEXT NOT NULL,
    "before" TEXT NOT NULL,
    "after" TEXT NOT NULL,
    timing TEXT,
    retime TEXT
);
CREATE INDEX findings_check ON findings("check");
CREATE TABLE decisions (
    id INTEGER PRIMARY KEY,
    finding INTEGER NOT NULL REFERENCES findings(id),
    state TEXT NOT NULL CHECK (state IN ('pending', 'accepted', 'rejected')),
    edited TEXT,
    at TEXT NOT NULL,
    ass_layout TEXT,
    retime_skipped TEXT
);
CREATE INDEX decisions_finding ON decisions(finding);
CREATE TABLE applied (
    finding INTEGER NOT NULL REFERENCES findings(id),
    at TEXT NOT NULL
);
CREATE INDEX applied_finding ON applied(finding);
CREATE TABLE usage (
    id INTEGER PRIMARY KEY,
    scan INTEGER NOT NULL REFERENCES scans(id),
    path TEXT NOT NULL,
    lines INTEGER NOT NULL,
    input_tokens INTEGER,
    output_tokens INTEGER,
    cache_read_tokens INTEGER,
    cache_write_tokens INTEGER,
    cost_usd REAL
);
CREATE INDEX usage_scan ON usage(scan);
"#;

const MIGRATE_V2_TO_V3: &str = r"
ALTER TABLE scans ADD COLUMN asr_backend TEXT;
ALTER TABLE findings ADD COLUMN retime TEXT;
ALTER TABLE decisions ADD COLUMN retime_skipped TEXT;
CREATE TABLE checks_new (
    id INTEGER PRIMARY KEY,
    scan INTEGER NOT NULL REFERENCES scans(id),
    path TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('llm', 'timing', 'asr')),
    size INTEGER NOT NULL,
    mtime TEXT NOT NULL,
    backend TEXT NOT NULL,
    langs TEXT NOT NULL,
    version INTEGER NOT NULL,
    lines INTEGER NOT NULL,
    tracks TEXT NOT NULL,
    truncated TEXT,
    error TEXT,
    at TEXT NOT NULL,
    replaced_by INTEGER REFERENCES checks(id) DEFERRABLE INITIALLY DEFERRED
);
INSERT INTO checks_new(id, scan, path, kind, size, mtime, backend, langs, version, lines,
    tracks, truncated, error, at, replaced_by)
SELECT id, scan, path, kind, size, mtime, backend, langs, version, lines,
    tracks, truncated, error, at, replaced_by
FROM checks;
DROP TABLE checks;
ALTER TABLE checks_new RENAME TO checks;
CREATE UNIQUE INDEX checks_current ON checks(path, kind)
    WHERE replaced_by IS NULL AND error IS NULL;
CREATE INDEX checks_path ON checks(path);
";

/// Indexes added since version 3 was first made, for queries every scan and view runs on tables
/// that only grow. They change no table, so a database that lacks them is given them as it is
/// opened ([`Store::add_indexes`]) and `user_version` stays as it is: the command and the apps are
/// installed separately, and an older one would refuse a later version. It reads and writes a
/// database with these in it as before, SQLite keeping them up to date.
const INDEXES: [(&str, &str); 3] = [
    ("usage_scan_path", "usage(scan, path)"),
    ("scan_files_path", "scan_files(path)"),
    ("checks_scan", "checks(scan)"),
];

/// The error for a database whose schema is newer than [`SCHEMA_VERSION`].
pub(super) const LATER: &str = "subcheck.db was made by a later subcheck";

/// The names of the tables a database of subcheck's has, and the SQL of each index it can have, the
/// same whichever subcheck made it, with one space between its words.
pub(super) fn own_schema() -> rusqlite::Result<(HashSet<String>, HashSet<String>)> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(SCHEMA)?;
    for (name, on) in INDEXES {
        conn.execute_batch(&format!("CREATE INDEX {name} ON {on};"))?;
    }
    let texts = |sql: &str| -> rusqlite::Result<HashSet<String>> {
        conn.prepare(sql)?
            .query_map([], |r| Ok(one_spaced(&r.get::<_, String>(0)?)))?
            .collect()
    };
    Ok((
        texts("SELECT name FROM sqlite_schema WHERE type = 'table'")?,
        texts("SELECT sql FROM sqlite_schema WHERE type = 'index' AND sql IS NOT NULL")?,
    ))
}

pub(super) fn one_spaced(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Where the database is, and whether `SUBCHECK_DB` said so: an error opening it names both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub path: PathBuf,
    pub from_env: bool,
}

impl Location {
    /// The path as an error names it.
    fn named(&self) -> String {
        if self.from_env {
            format!("{} (from SUBCHECK_DB)", self.path.display())
        } else {
            self.path.display().to_string()
        }
    }
}

/// Where the database is, from explicit inputs: `SUBCHECK_DB` (`db`) when it is set and not
/// empty, which must be absolute, as a relative one would resolve against the cwd; else
/// `subcheck.db` in the state directory ([`state_dir_from`]). `HOME` is needed only for that.
pub fn location_from(
    db: Option<&Path>,
    home: Option<&Path>,
    xdg_state: Option<&Path>,
    macos: bool,
) -> Result<Location, String> {
    if let Some(db) = db.filter(|p| !p.as_os_str().is_empty()) {
        if !db.is_absolute() {
            return Err("SUBCHECK_DB must be an absolute path".into());
        }
        return Ok(Location {
            path: db.to_path_buf(),
            from_env: true,
        });
    }
    let home = home
        .filter(|h| h.is_absolute())
        .ok_or("HOME is not set to an absolute path")?;
    Ok(Location {
        path: state_dir_from(home, xdg_state, macos).join("subcheck.db"),
        from_env: false,
    })
}

/// Where this process's database is.
pub fn location() -> Result<Location, String> {
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    location_from(
        var("SUBCHECK_DB").as_deref(),
        var("HOME").as_deref(),
        var("XDG_STATE_HOME").as_deref(),
        cfg!(target_os = "macos"),
    )
}

/// The database, open. One per thread that writes: a scan's thread has its own (see
/// [`Store::reopen`]), and SQLite's locks keep the writers apart.
pub struct Store {
    pub(super) conn: Connection,
    path: PathBuf,
    /// The path came from `SUBCHECK_DB`, which errors on it say.
    from_env: bool,
}

impl Store {
    /// This process's database ([`location`]), made if there is none yet: in the state directory,
    /// with the directory; a `SUBCHECK_DB` whose directory is missing is an error. The error names
    /// the path, and says when it came from `SUBCHECK_DB`.
    pub fn open() -> anyhow::Result<Store> {
        Store::open_location(&location().map_err(anyhow::Error::msg)?)
    }

    /// [`Store::open`] once the location is known.
    pub(crate) fn open_location(at: &Location) -> anyhow::Result<Store> {
        #[cfg(not(target_family = "wasm"))]
        if !at.from_env
            && let Some(dir) = at.path.parent()
        {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let mut store =
            Store::open_at(&at.path).with_context(|| format!("opening {}", at.named()))?;
        store.from_env = at.from_env;
        Ok(store)
    }

    /// The database at `path`, made at [`SCHEMA_VERSION`] if it is new. WAL, so readers never
    /// wait for a writer; a writer waits [`BUSY_TIMEOUT`] for another; foreign keys enforced.
    pub fn open_at(path: &Path) -> anyhow::Result<Store> {
        Store::of(Connection::open(path)?, path.to_path_buf())
    }

    /// The database `conn` is open on, as [`Store::open_at`] opens the one at `path`.
    pub(super) fn of(mut conn: Connection, path: PathBuf) -> anyhow::Result<Store> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "foreign_keys", true)?;
        // A plain read first: WAL is stored in the file, so another program's database must be
        // refused before it is switched. Subcheck commits its tables and `user_version` together,
        // so this never sees subcheck's own half-made schema; `make_schema` checks again under
        // its lock for two first opens at once.
        // Both reads are in one transaction, or a first open could commit between them.
        let read = conn.unchecked_transaction()?;
        let version: i64 = read.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version == 0 && Store::has_tables(&read)? {
            bail!("not a subcheck database");
        }
        drop(read);
        #[cfg(not(target_family = "wasm"))]
        Store::write_ahead(&conn)?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version != SCHEMA_VERSION {
            Store::make_schema(&mut conn)?;
        }
        Store::add_indexes(&mut conn)?;
        Ok(Store {
            conn,
            path,
            from_env: false,
        })
    }

    /// Put the file in WAL mode, so that scan and review write from separate processes without
    /// waiting for each other's reads. A browser's one worker is alone with its file, on storage
    /// that has no WAL.
    #[cfg(not(target_family = "wasm"))]
    fn write_ahead(conn: &Connection) -> rusqlite::Result<()> {
        // Switching a new file to WAL fails at once, not after the busy timeout, when another
        // connection is doing the same, so it is retried here for as long as one would wait.
        let began = Instant::now();
        loop {
            match conn.pragma_update(None, "journal_mode", "WAL") {
                Err(rusqlite::Error::SqliteFailure(e, _))
                    if e.code == rusqlite::ErrorCode::DatabaseBusy
                        && began.elapsed() < BUSY_TIMEOUT =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                done => return done,
            }
        }
    }

    /// Whether the file has any table, index or view.
    fn has_tables(conn: &Connection) -> rusqlite::Result<bool> {
        conn.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master)", [], |r| {
            r.get(0)
        })
    }

    /// Create or migrate the schema under the write lock: concurrent opens may have read
    /// the same version, but only the first one needs to change it.
    fn make_schema(conn: &mut Connection) -> anyhow::Result<()> {
        // Rebuilding `checks` to expand its `kind` CHECK constraint requires foreign keys off
        // outside the transaction; restore unconditionally before returning.
        conn.pragma_update(None, "foreign_keys", false)?;
        let migrated = (|| -> anyhow::Result<bool> {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
            match version {
                SCHEMA_VERSION => return Ok(false),
                0 if Store::has_tables(&tx)? => bail!("not a subcheck database"),
                0 => tx.execute_batch(SCHEMA)?,
                1 | 2 => {
                    if version == 1 {
                        tx.execute_batch("ALTER TABLE decisions ADD COLUMN ass_layout TEXT;")?;
                    }
                    tx.execute_batch(MIGRATE_V2_TO_V3)?;
                }
                v if v > SCHEMA_VERSION => bail!(LATER),
                v => bail!("subcheck.db has schema version {v}, which no subcheck made"),
            }
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            tx.commit()?;
            Ok(matches!(version, 1 | 2))
        })();
        let reenable = conn.pragma_update(None, "foreign_keys", true);
        let ran_migration = migrated?;
        reenable?;
        if ran_migration {
            let violation: Option<String> = conn
                .prepare("PRAGMA foreign_key_check")?
                .query_map([], |r| r.get::<_, String>(0))?
                .next()
                .transpose()?;
            if let Some(table) = violation {
                bail!("subcheck.db failed foreign_key_check on {table} after migration");
            }
        }
        Ok(())
    }

    /// Make the [`INDEXES`] the database lacks: all of them in a new or migrated one, and in one
    /// last written by a subcheck from before them. They only make queries faster, so a database
    /// that cannot be written now (another writer holds it past the busy timeout, it is read-only,
    /// or the disk is full) is opened without them, and the next open tries again. Any other
    /// failure, a corrupt database's say, is an error.
    fn add_indexes(conn: &mut Connection) -> rusqlite::Result<()> {
        // A plain read when there is nothing to make, which is every open but the first: an
        // open must not wait for a writer.
        let names: Vec<String> = INDEXES
            .iter()
            .map(|(name, _)| format!("'{name}'"))
            .collect();
        let have: usize = conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ({})",
                names.join(", ")
            ),
            [],
            |r| r.get(0),
        )?;
        if have == INDEXES.len() {
            return Ok(());
        }
        let made = (|| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // Another open may have made them since the read above.
            for (name, on) in INDEXES {
                tx.execute_batch(&format!("CREATE INDEX IF NOT EXISTS {name} ON {on};"))?;
            }
            tx.commit()
        })();
        match made {
            Err(rusqlite::Error::SqliteFailure(e, _))
                if matches!(
                    e.code,
                    rusqlite::ErrorCode::DatabaseBusy
                        | rusqlite::ErrorCode::ReadOnly
                        | rusqlite::ErrorCode::DiskFull
                ) =>
            {
                Ok(())
            }
            made => made,
        }
    }

    /// Another connection to the same database, for another thread.
    pub fn reopen(&self) -> anyhow::Result<Store> {
        let at = Location {
            path: self.path.clone(),
            from_env: self.from_env,
        };
        let mut store =
            Store::open_at(&self.path).with_context(|| format!("opening {}", at.named()))?;
        store.from_env = self.from_env;
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Wait `timeout` for another writer instead of [`BUSY_TIMEOUT`], so a test of a save that
    /// stays busy need not wait five seconds.
    #[cfg(test)]
    pub(crate) fn set_busy_timeout(&self, timeout: Duration) -> rusqlite::Result<()> {
        self.conn.busy_timeout(timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("subcheck.db");
        (dir, path)
    }

    #[test]
    fn a_new_database_is_made_at_version_1_in_wal_with_foreign_keys() {
        let (_dir, path) = temp();
        let store = Store::open_at(&path).unwrap();
        let pragma = |name: &str| -> String {
            store
                .conn
                .pragma_query_value(None, name, |r| r.get::<_, rusqlite::types::Value>(0))
                .map(|v| match v {
                    rusqlite::types::Value::Integer(n) => n.to_string(),
                    rusqlite::types::Value::Text(t) => t,
                    other => format!("{other:?}"),
                })
                .unwrap()
        };
        assert_eq!(pragma("user_version"), SCHEMA_VERSION.to_string());
        assert_eq!(pragma("journal_mode"), "wal");
        assert_eq!(pragma("foreign_keys"), "1");
        assert_eq!(pragma("busy_timeout"), "5000");
        // Opened again, it is kept as it is.
        store
            .conn
            .execute(
                "INSERT INTO scans(name, started, backend, langs, prompt_version, version, \
                 command) VALUES ('r', 't', 'claude', '[]', 1, '0', '[]')",
                [],
            )
            .unwrap();
        drop(store);
        let again = Store::open_at(&path).unwrap();
        let n: i64 = again
            .conn
            .query_row("SELECT COUNT(*) FROM scans", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        assert_eq!(again.path(), path);
        assert_eq!(again.reopen().unwrap().path(), path);
    }

    #[test]
    fn a_file_with_tables_that_are_not_subchecks_is_refused_and_left_as_it_was() {
        let (_dir, path) = temp();
        let other = Connection::open(&path).unwrap();
        other
            .execute_batch("CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT);")
            .unwrap();
        drop(other);
        let Err(e) = Store::open_at(&path) else {
            panic!("opened a database that is not subcheck's");
        };
        assert_eq!(e.to_string(), "not a subcheck database");
        let at = Location {
            path: path.clone(),
            from_env: true,
        };
        let text = format!("{:#}", Store::open_location(&at).err().unwrap());
        assert_eq!(
            text,
            format!(
                "opening {} (from SUBCHECK_DB): not a subcheck database",
                path.display()
            )
        );
        let tables: Vec<String> = Connection::open(&path)
            .unwrap()
            .prepare("SELECT name FROM sqlite_master")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(tables, ["notes"]);
        let mode: String = Connection::open(&path)
            .unwrap()
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "delete");
    }

    #[test]
    fn an_empty_sqlite_file_is_taken_as_new() {
        let (_dir, path) = temp();
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "application_id", 7)
            .unwrap();
        Store::open_at(&path).unwrap();
    }

    #[test]
    fn reopening_a_database_that_has_gone_names_where_its_path_came_from() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/subcheck.db");
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        let mut store = Store::open_at(&path).unwrap();
        store.from_env = true;
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        let text = format!("{:#}", store.reopen().err().unwrap());
        assert!(
            text.starts_with(&format!("opening {} (from SUBCHECK_DB): ", path.display())),
            "{text}"
        );
    }

    #[test]
    fn a_database_a_later_subcheck_made_is_refused() {
        let (_dir, path) = temp();
        Store::open_at(&path).unwrap();
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        let Err(e) = Store::open_at(&path) else {
            panic!("opened a later subcheck's database");
        };
        assert_eq!(e.to_string(), "subcheck.db was made by a later subcheck");
    }

    #[test]
    fn a_database_that_cannot_be_opened_is_named_with_where_its_path_came_from() {
        let dir = tempfile::tempdir().unwrap();
        let at = Location {
            path: dir.path().join("missing/subcheck.db"),
            from_env: true,
        };
        let text = format!("{:#}", Store::open_location(&at).err().unwrap());
        assert!(
            text.starts_with(&format!(
                "opening {} (from SUBCHECK_DB): ",
                at.path.display()
            )),
            "{text}"
        );
    }

    #[test]
    fn only_the_state_directory_is_made_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        // A SUBCHECK_DB whose directory is missing is an error, and makes nothing.
        let env = Location {
            path: dir.path().join("gone/subcheck.db"),
            from_env: true,
        };
        assert!(Store::open_location(&env).is_err());
        assert!(!dir.path().join("gone").exists());
        // The state directory is made.
        let state = Location {
            path: dir.path().join("state/subcheck/subcheck.db"),
            from_env: false,
        };
        let store = Store::open_location(&state).unwrap();
        assert_eq!(store.path(), state.path);
        assert!(state.path.exists());
    }

    #[test]
    fn many_opening_a_new_database_at_once_all_succeed() {
        const THREADS: usize = 8;
        for round in 0..30 {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("subcheck.db");
            let barrier = std::sync::Barrier::new(THREADS);
            let results: Vec<_> = std::thread::scope(|s| {
                let handles: Vec<_> = (0..THREADS)
                    .map(|_| {
                        s.spawn(|| {
                            barrier.wait();
                            Store::open_at(&path)
                                .map(drop)
                                .map_err(|e| format!("{e:#}"))
                        })
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });
            for r in results {
                assert_eq!(r, Ok(()), "round {round}");
            }
            let store = Store::open_at(&path).unwrap();
            let mode: String = store
                .conn
                .pragma_query_value(None, "journal_mode", |r| r.get(0))
                .unwrap();
            let version: i64 = store
                .conn
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .unwrap();
            assert_eq!((mode.as_str(), version), ("wal", SCHEMA_VERSION));
        }
    }

    #[test]
    fn a_file_has_at_most_one_current_check_of_each_kind() {
        let (_dir, path) = temp();
        let store = Store::open_at(&path).unwrap();
        let c = &store.conn;
        c.execute(
            "INSERT INTO scans(name, started, backend, langs, prompt_version, version, command) \
             VALUES ('r', 't', 'claude', '[]', 1, '0', '[]')",
            [],
        )
        .unwrap();
        let check = |kind: &str, error: Option<&str>, replaced_by: Option<i64>| {
            c.execute(
                "INSERT INTO checks(scan, path, kind, size, mtime, backend, langs, version, lines, \
                 tracks, error, at, replaced_by) \
                 VALUES (1, '/m/a.mkv', ?1, 1, 't', '', '[]', 1, 0, '[]', ?2, 't', ?3)",
                rusqlite::params![kind, error, replaced_by],
            )
        };
        check("llm", None, None).unwrap();
        let e = check("llm", None, None).unwrap_err();
        assert!(e.to_string().contains("UNIQUE constraint failed"), "{e}");
        // A failed attempt, a check of the other kind, and one replaced are no current check.
        check("llm", Some("boom"), None).unwrap();
        check("timing", None, None).unwrap();
        check("asr", None, None).unwrap();
        let e = check("asr", None, None).unwrap_err();
        assert!(e.to_string().contains("UNIQUE constraint failed"), "{e}");
        check("llm", None, Some(1)).unwrap();
        // A kind there is none of.
        assert!(check("audio", None, None).is_err());
    }

    /// The names of the [`INDEXES`] the database at `conn` has.
    fn added_indexes(conn: &Connection) -> Vec<String> {
        let mut has = conn
            .prepare("SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = ?1")
            .unwrap();
        INDEXES
            .iter()
            .filter(|(name, _)| has.exists([name]).unwrap())
            .map(|(name, _)| name.to_string())
            .collect()
    }

    /// A version-3 database as a subcheck from before the [`INDEXES`] left it.
    fn without_added_indexes(path: &Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute_batch(
            "INSERT INTO scans(name, started, backend, langs, prompt_version, version, command) \
             VALUES ('r', 't', 'claude', '[]', 1, '0', '[]');
             INSERT INTO scan_files(scan, path) VALUES (1, '/m/a.mkv');",
        )
        .unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)
            .unwrap();
        assert_eq!(added_indexes(&conn), Vec::<String>::new());
    }

    #[test]
    fn the_added_indexes_are_made_in_a_new_database_and_in_one_from_before_them() {
        let all = ["usage_scan_path", "scan_files_path", "checks_scan"];
        let (_dir, path) = temp();
        assert_eq!(added_indexes(&Store::open_at(&path).unwrap().conn), all);

        let (_dir, path) = temp();
        without_added_indexes(&path);
        let store = Store::open_at(&path).unwrap();
        assert_eq!(added_indexes(&store.conn), all);
        // Still the version an older subcheck opens, with its rows.
        let version: i64 = store
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 3);
        let files: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM scan_files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(files, 1);
    }

    #[test]
    fn a_database_that_cannot_be_written_now_is_opened_without_the_added_indexes() {
        let (_dir, path) = temp();
        without_added_indexes(&path);
        // Another writer holds the database past the busy timeout.
        let mut writer = Connection::open(&path).unwrap();
        let held = writer
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let mut conn = Connection::open(&path).unwrap();
        conn.busy_timeout(Duration::from_millis(10)).unwrap();
        Store::add_indexes(&mut conn).unwrap();
        assert_eq!(added_indexes(&conn), Vec::<String>::new());
        // Opened read-only.
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
        let mut read_only = Connection::open_with_flags(&path, flags).unwrap();
        Store::add_indexes(&mut read_only).unwrap();
        assert_eq!(added_indexes(&read_only), Vec::<String>::new());
        // The next open, with no other writer, makes them.
        drop(held);
        Store::add_indexes(&mut conn).unwrap();
        assert_eq!(added_indexes(&conn).len(), 3);
    }

    #[test]
    fn a_database_with_no_room_for_the_added_indexes_is_opened_without_them() {
        let (_dir, path) = temp();
        without_added_indexes(&path);
        let mut conn = Connection::open(&path).unwrap();
        // No page more than it has now, which fails as a full disk does.
        let pages: i64 = conn
            .pragma_query_value(None, "page_count", |r| r.get(0))
            .unwrap();
        let limit = |conn: &Connection, pages: i64| {
            conn.query_row(&format!("PRAGMA max_page_count = {pages}"), [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
        };
        assert_eq!(limit(&conn, pages), pages);
        Store::add_indexes(&mut conn).unwrap();
        assert_eq!(added_indexes(&conn), Vec::<String>::new());
        // With room again, the next open makes them.
        limit(&conn, pages + 100);
        Store::add_indexes(&mut conn).unwrap();
        assert_eq!(added_indexes(&conn).len(), 3);
    }

    #[test]
    fn a_corrupt_table_is_an_error_and_not_a_database_without_the_added_indexes() {
        use std::os::unix::fs::FileExt;
        let (_dir, path) = temp();
        without_added_indexes(&path);
        let conn = Connection::open(&path).unwrap();
        let (root, size): (u64, u64) = (
            conn.query_row(
                "SELECT rootpage FROM sqlite_master WHERE name = 'usage'",
                [],
                |r| r.get(0),
            )
            .unwrap(),
            conn.pragma_query_value(None, "page_size", |r| r.get(0))
                .unwrap(),
        );
        // Closing the last connection writes the WAL back into the file.
        drop(conn);
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.write_all_at(&[0xFF; 64], (root - 1) * size).unwrap();
        let mut conn = Connection::open(&path).unwrap();
        let err = Store::add_indexes(&mut conn).unwrap_err();
        assert_eq!(
            err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseCorrupt),
            "{err}"
        );
    }

    #[test]
    fn an_open_with_the_added_indexes_made_does_not_wait_for_a_writer() {
        let (_dir, path) = temp();
        Store::open_at(&path).unwrap();
        let mut writer = Connection::open(&path).unwrap();
        let _held = writer
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let began = Instant::now();
        Store::open_at(&path).unwrap();
        assert!(began.elapsed() < BUSY_TIMEOUT / 2, "{:?}", began.elapsed());
    }

    #[test]
    fn the_queries_the_added_indexes_are_for_use_them() {
        let (_dir, path) = temp();
        let store = Store::open_at(&path).unwrap();
        let c = &store.conn;
        c.execute_batch("CREATE TEMP TABLE shown(path TEXT PRIMARY KEY, pos INTEGER NOT NULL);")
            .unwrap();
        let plan = |sql: &str| -> String {
            c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map([], |r| r.get::<_, String>(3))
                .unwrap()
                .map(Result::unwrap)
                .collect::<Vec<_>>()
                .join("; ")
        };
        // A paths view's LLM calls (`view::add_paths_calls`).
        let calls = plan(
            "SELECT id FROM usage WHERE id IN (
                 SELECT u.id FROM temp.shown s
                 JOIN checks c ON c.path = s.path AND c.kind = 'llm'
                     AND c.replaced_by IS NULL AND c.error IS NULL
                 JOIN usage u ON u.scan = c.scan AND u.path = c.path)
             ORDER BY id",
        );
        assert!(
            calls.contains("INDEX usage_scan_path (scan=? AND path=?)"),
            "{calls}"
        );
        // `Store::newest_scan_naming`.
        let naming =
            plan("SELECT id FROM scans WHERE id IN (SELECT scan FROM scan_files WHERE path = 'p')");
        assert!(
            naming.contains("INDEX scan_files_path (path=?)"),
            "{naming}"
        );
        // `Store::scan_has_checks` and `Store::delete_empty_scan`.
        for sql in [
            "SELECT EXISTS(SELECT 1 FROM checks WHERE scan = 1)",
            "SELECT COUNT(*) FROM checks WHERE scan = 1",
        ] {
            let checks = plan(sql);
            assert!(checks.contains("INDEX checks_scan (scan=?)"), "{checks}");
        }
    }

    const V1_SCHEMA: &str = r#"
CREATE TABLE scans (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    started TEXT NOT NULL,
    backend TEXT NOT NULL,
    langs TEXT NOT NULL,
    prompt_version INTEGER NOT NULL,
    version TEXT NOT NULL,
    command TEXT NOT NULL
);
CREATE TABLE scan_files (
    scan INTEGER NOT NULL REFERENCES scans(id),
    path TEXT NOT NULL,
    PRIMARY KEY (scan, path)
);
CREATE TABLE checks (
    id INTEGER PRIMARY KEY,
    scan INTEGER NOT NULL REFERENCES scans(id),
    path TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('llm', 'timing')),
    size INTEGER NOT NULL,
    mtime TEXT NOT NULL,
    backend TEXT NOT NULL,
    langs TEXT NOT NULL,
    version INTEGER NOT NULL,
    lines INTEGER NOT NULL,
    tracks TEXT NOT NULL,
    truncated TEXT,
    error TEXT,
    at TEXT NOT NULL,
    replaced_by INTEGER REFERENCES checks(id) DEFERRABLE INITIALLY DEFERRED
);
CREATE UNIQUE INDEX checks_current ON checks(path, kind)
    WHERE replaced_by IS NULL AND error IS NULL;
CREATE INDEX checks_path ON checks(path);
CREATE TABLE findings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    "check" INTEGER NOT NULL REFERENCES checks(id),
    path TEXT NOT NULL,
    style TEXT NOT NULL,
    original TEXT NOT NULL,
    suggestion TEXT NOT NULL,
    reason TEXT NOT NULL,
    source TEXT NOT NULL,
    occurrences TEXT NOT NULL,
    "before" TEXT NOT NULL,
    "after" TEXT NOT NULL,
    timing TEXT
);
CREATE INDEX findings_check ON findings("check");
CREATE TABLE decisions (
    id INTEGER PRIMARY KEY,
    finding INTEGER NOT NULL REFERENCES findings(id),
    state TEXT NOT NULL CHECK (state IN ('pending', 'accepted', 'rejected')),
    edited TEXT,
    at TEXT NOT NULL
);
CREATE INDEX decisions_finding ON decisions(finding);
CREATE TABLE applied (
    finding INTEGER NOT NULL REFERENCES findings(id),
    at TEXT NOT NULL
);
CREATE INDEX applied_finding ON applied(finding);
CREATE TABLE usage (
    id INTEGER PRIMARY KEY,
    scan INTEGER NOT NULL REFERENCES scans(id),
    path TEXT NOT NULL,
    lines INTEGER NOT NULL,
    input_tokens INTEGER,
    output_tokens INTEGER,
    cache_read_tokens INTEGER,
    cache_write_tokens INTEGER,
    cost_usd REAL
);
CREATE INDEX usage_scan ON usage(scan);
"#;

    #[test]
    fn migrates_v1_and_v2_databases_to_v3_preserving_rows_and_foreign_keys() {
        for old_version in [1_i64, 2] {
            let (_dir, path) = temp();
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "foreign_keys", true).unwrap();
            conn.execute_batch(V1_SCHEMA).unwrap();
            if old_version == 2 {
                conn.execute_batch("ALTER TABLE decisions ADD COLUMN ass_layout TEXT;")
                    .unwrap();
            }
            conn.execute_batch(
                r#"
INSERT INTO scans(id, name, started, backend, langs, prompt_version, version, command)
    VALUES (1, 'run-1', '2026-10-17T10:00:00Z', 'claude', '["eng"]', 1, '0.1.0', '[]');
INSERT INTO scan_files(scan, path) VALUES (1, '/m/E01.mkv');
INSERT INTO checks(id, scan, path, kind, size, mtime, backend, langs, version, lines, tracks, error, at, replaced_by)
    VALUES (2, 1, '/m/E01.mkv', 'llm', 100, '2026-10-17T10:00:00Z', 'claude', '["eng"]', 1, 10, '[]', NULL, '2026-10-17T10:01:00Z', NULL);
INSERT INTO checks(id, scan, path, kind, size, mtime, backend, langs, version, lines, tracks, error, at, replaced_by)
    VALUES (1, 1, '/m/E01.mkv', 'llm', 100, '2026-10-17T10:00:00Z', 'claude', '["eng"]', 1, 10, '[]', NULL, '2026-10-17T10:00:00Z', 2);
INSERT INTO findings(id, "check", path, style, original, suggestion, reason, source, occurrences, "before", "after", timing)
    VALUES (1, 2, '/m/E01.mkv', 'Default', 'teh', 'the', 'typo', 'llm', '[]', '[]', '[]', NULL);
INSERT INTO decisions(id, finding, state, edited, at)
    VALUES (1, 1, 'accepted', NULL, '2026-10-17T10:02:00Z');
INSERT INTO applied(finding, at) VALUES (1, '2026-10-17T10:03:00Z');
INSERT INTO usage(scan, path, lines, input_tokens, output_tokens) VALUES (1, '/m/E01.mkv', 10, 50, 5);
"#,
            )
            .unwrap();
            conn.pragma_update(None, "user_version", old_version)
                .unwrap();
            drop(conn);

            let store = Store::open_at(&path).unwrap();
            let c = &store.conn;
            let version: i64 = c
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .unwrap();
            assert_eq!(version, 3, "migrated from v{old_version}");
            let fk_on: i64 = c
                .pragma_query_value(None, "foreign_keys", |r| r.get(0))
                .unwrap();
            assert_eq!(fk_on, 1);
            let mut fk_check = c.prepare("PRAGMA foreign_key_check").unwrap();
            let violations: Vec<String> = fk_check
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            assert!(violations.is_empty(), "v{old_version}: {violations:?}");

            // Preserved rows and self-reference chain.
            let replaced_by: Option<i64> = c
                .query_row("SELECT replaced_by FROM checks WHERE id = 1", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(replaced_by, Some(2));
            let scan_asr: Option<String> = c
                .query_row("SELECT asr_backend FROM scans WHERE id = 1", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(scan_asr, None);
            let finding_retime: Option<String> = c
                .query_row("SELECT retime FROM findings WHERE id = 1", [], |r| r.get(0))
                .unwrap();
            assert_eq!(finding_retime, None);
            let skipped: Option<String> = c
                .query_row(
                    "SELECT retime_skipped FROM decisions WHERE id = 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(skipped, None);

            // Accepts 'asr' check kind and rejects unknown kinds.
            c.execute(
                "INSERT INTO checks(scan, path, kind, size, mtime, backend, langs, version, lines, tracks, error, at, replaced_by)
                 VALUES (1, '/m/E01.mkv', 'asr', 100, '2026-10-17T10:00:00Z', 'whisper:small.en', '[\"eng\"]', 1, 0, '[]', NULL, '2026-10-17T10:04:00Z', NULL)",
                [],
            )
            .unwrap();
            assert!(
                c.execute(
                    "INSERT INTO checks(scan, path, kind, size, mtime, backend, langs, version, lines, tracks, error, at, replaced_by)
                     VALUES (1, '/m/E01.mkv', 'audio', 100, '2026-10-17T10:00:00Z', '', '[]', 1, 0, '[]', NULL, '2026-10-17T10:04:00Z', NULL)",
                    [],
                )
                .is_err()
            );
        }
    }

    #[test]
    fn the_database_is_where_subcheck_db_says_else_in_the_state_directory() {
        let home = Some(Path::new("/home/u"));
        let xdg = Some(Path::new("/x/state"));
        let at =
            |db: Option<&str>, home, xdg, macos| location_from(db.map(Path::new), home, xdg, macos);
        assert_eq!(
            at(Some("/d/mine.db"), home, xdg, false),
            Ok(Location {
                path: "/d/mine.db".into(),
                from_env: true
            })
        );
        // No HOME is needed then.
        assert!(at(Some("/d/mine.db"), None, None, false).is_ok());
        assert_eq!(
            at(Some("mine.db"), home, xdg, false),
            Err("SUBCHECK_DB must be an absolute path".into())
        );
        // Empty is not set.
        let state = |path: &str| {
            Ok(Location {
                path: path.into(),
                from_env: false,
            })
        };
        assert_eq!(
            at(Some(""), home, xdg, false),
            state("/x/state/subcheck/subcheck.db")
        );
        assert_eq!(
            at(None, home, None, false),
            state("/home/u/.local/state/subcheck/subcheck.db")
        );
        assert_eq!(
            at(None, home, None, true),
            state("/home/u/Library/Application Support/subcheck/subcheck.db")
        );
        assert_eq!(
            at(None, home, xdg, true),
            state("/x/state/subcheck/subcheck.db")
        );
        assert_eq!(
            at(None, None, xdg, false),
            Err("HOME is not set to an absolute path".into())
        );
    }
}
