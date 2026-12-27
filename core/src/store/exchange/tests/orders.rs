//! Imports in any order: two or three databases of one file, each scanned, decided on, applied and
//! imported from the others at random, and after each import what must hold whatever came before
//! it. The seeds are fixed, so a failure is the same one each time; it says what led to it.

use super::*;

/// A history is up to 39 steps. These hold a rare one: a fix accepted, missed by a scan and found by
/// the next, then an import from a computer that has the first check still.
const SEEDS: std::ops::RangeInclusive<u64> = 1945..=1970;

/// Xorshift: the same numbers on every platform.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }

    fn one_of<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[usize::try_from(self.below(all.len() as u64)).unwrap()]
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

/// A computer: its database, and the file as it has it.
struct Side {
    store: Store,
    _dir: tempfile::TempDir,
    root: PathBuf,
    path: String,
    disk: (usize, String),
}

/// What a finding says: its line and the fix.
type Key = (String, String);

/// The last decision on a finding of the check made at `check`.
#[derive(Clone, Debug, PartialEq)]
struct Act {
    key: Key,
    state: State,
    at: Timestamp,
    layout: bool,
    check: String,
    current: bool,
}

impl Act {
    /// Whether it decides the finding for the checks to come: a layout's approval is its own only.
    fn carries(&self) -> bool {
        self.current && !self.layout && self.state != State::Pending
    }
}

/// A side's records before or after an import.
#[derive(Debug)]
struct Seen {
    acts: Vec<Act>,
    /// The current check's size, time and when it was made.
    current: Option<(usize, String, String)>,
    /// What the current check found.
    found: Vec<Key>,
    fresh: bool,
}

impl Seen {
    fn of(side: &Side) -> Seen {
        let conn = &side.store.conn;
        let mut acts = conn
            .prepare(
                r#"SELECT f.original, f.suggestion, d.at, d.ass_layout IS NOT NULL, c.at,
                          c.replaced_by IS NULL, d.state
                   FROM checks c JOIN findings f ON f."check" = c.id
                   JOIN decisions d ON d.id = (SELECT MAX(id) FROM decisions WHERE finding = f.id)
                   WHERE c.error IS NULL ORDER BY f.id"#,
            )
            .unwrap();
        let acts = acts
            .query_map([], |r| {
                Ok(Act {
                    key: (r.get(0)?, r.get(1)?),
                    at: time(r, 2)?,
                    layout: r.get(3)?,
                    check: r.get(4)?,
                    current: r.get(5)?,
                    state: super::super::super::write::state_of(r, 6)?,
                })
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let current = conn
            .query_row(
                "SELECT size, mtime, at FROM checks WHERE replaced_by IS NULL AND error IS NULL",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .unwrap();
        let found = side.store.file_view(&side.path).unwrap().findings;
        Seen {
            acts,
            current,
            found: found
                .into_iter()
                .map(|f| (f.original, f.suggestion))
                .collect(),
            fresh: fresh(&side.store, &side.path, side.disk.0 as u64, &side.disk.1),
        }
    }

    /// Whether the current check is of the file as `side` has it.
    fn is_of(&self, side: &Side) -> bool {
        self.current
            .as_ref()
            .is_some_and(|(size, mtime, _)| (*size, mtime) == (side.disk.0, &side.disk.1))
    }

    fn made(&self) -> Option<&String> {
        self.current.as_ref().map(|(_, _, at)| at)
    }

    fn on<'a>(&'a self, key: &'a Key) -> impl Iterator<Item = &'a Act> {
        self.acts.iter().filter(move |a| a.current && a.key == *key)
    }

    /// Whether the current check has one finding of `key`: of two, either may be the decided one.
    fn has_one(&self, key: &Key) -> bool {
        self.found.iter().filter(|k| *k == key).count() < 2
    }
}

fn clock(minute: u64) -> String {
    let start = when("2026-01-01T00:00:00Z");
    (start + std::time::Duration::from_secs(60 * minute)).to_string()
}

fn everything(store: &Store) -> Vec<Vec<Vec<Value>>> {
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
    .map(|t| rows(&store.conn, &format!("SELECT * FROM {t}"), []).unwrap())
    .collect()
}

/// Imports `from` into `to` twice, with only `to`'s file on disk. Whether the records came in; an
/// error says what does not hold.
fn import(sides: &mut [Side], to: usize, from: usize) -> Result<bool, String> {
    let _ = std::fs::remove_file(&sides[from].path);
    let (bytes, mtime) = sides[to].disk.clone();
    put(Path::new(&sides[to].path), bytes, &mtime);
    let (ours, theirs) = (Seen::of(&sides[to]), Seen::of(&sides[from]));
    let copy = Store::from_bytes(sides[from].store.to_bytes().unwrap()).unwrap();
    // By its records, too: one changed since its last scan, and then fixed, is not known by them.
    let same_file = sides[to].disk == sides[from].disk && theirs.is_of(&sides[from]);
    let side = &mut sides[to];
    let root = side.root.clone();
    let took = take(&mut side.store, &copy, &[&root]);
    let once = everything(&side.store);
    let again = take(&mut side.store, &copy, &[&root]);
    if everything(&side.store) != once || again.findings + again.decided > 0 {
        return Err(format!("the second time it took {again:?}"));
    }
    if !took.left_out.is_empty() {
        return if same_file {
            Err("the same file was left out".into())
        } else {
            Ok(false)
        };
    }
    let now = Seen::of(side);
    if ours.is_of(side) && now.made() != ours.made() {
        let later = theirs.is_of(side) && theirs.made() > ours.made();
        if !now.is_of(side) || !later {
            return Err(format!("{:?} gave way to {:?}", ours.current, now.current));
        }
    }
    if ours.fresh && !now.fresh {
        let failed_since =
            "SELECT EXISTS (SELECT 1 FROM checks WHERE error IS NOT NULL AND at > ?1)";
        let failed_since: bool = side
            .store
            .conn
            .query_row(failed_since, [ours.made()], |r| r.get(0))
            .unwrap();
        if !failed_since {
            return Err("the check is no longer fresh".into());
        }
    }
    decisions_hold(&ours, &theirs, &now)?;
    Ok(true)
}

/// Whether the decisions `now` follow from `ours` and `theirs` before the import.
fn decisions_hold(ours: &Seen, theirs: &Seen, now: &Seen) -> Result<(), String> {
    for a in now.acts.iter().filter(|a| a.current) {
        if a.state != State::Accepted {
            continue;
        }
        let stood = || ours.on(&a.key).chain(theirs.on(&a.key));
        // Or was accepted on this very check.
        let here = ours.acts.iter().chain(&theirs.acts);
        let here = here.filter(|b| b.key == a.key && b.check == a.check);
        let had = |b: &Act| (b.state, b.at, b.layout) == (a.state, a.at, a.layout);
        if !stood().chain(here).any(had) {
            return Err(format!("neither side had accepted {a:?}"));
        }
        let against = |b: &Act| b.state != State::Accepted && b.at >= a.at;
        if ours.has_one(&a.key) && now.has_one(&a.key) && stood().any(against) {
            return Err(format!("it was taken back since: {a:?}"));
        }
    }
    for a in ours.acts.iter().chain(&theirs.acts).filter(|a| a.carries()) {
        if !now.found.contains(&a.key) || now.on(&a.key).any(|b| b.state == a.state) {
            continue;
        }
        let since = |b: &Act| {
            (b.key == a.key && b.at >= a.at && b != a) || (b.key.0 == a.key.0 && b.layout)
        };
        if !ours.acts.iter().chain(&theirs.acts).any(since) {
            return Err(format!("lost: {a:?}"));
        }
    }
    Ok(())
}

/// A finding as it is shown: what it says, its decision, and whether it is applied.
type Shown = (Key, Option<(State, Timestamp)>, bool);

fn shown(side: &Side) -> Vec<Shown> {
    let view = side.store.file_view(&side.path).unwrap();
    let decided = |id| {
        let d = view.decisions.get(id)?;
        (d.state != State::Pending).then_some((d.state, d.at))
    };
    view.findings
        .iter()
        .map(|f| {
            let key = (f.original.clone(), f.suggestion.clone());
            (key, decided(&f.id), view.applied.contains(&f.id))
        })
        .collect()
}

/// A scan of the side's file that finds some of the findings there can be.
fn scan(r: &mut Rng, side: &mut Side, now: &str) -> String {
    let all = [
        ("Teh cat", "The cat"),
        ("Teh cat", "The Cat"),
        ("a dgo", "a dog"),
    ];
    let mut found: Vec<(&str, &str)> = all.into_iter().filter(|_| !r.one_in(3)).collect();
    if r.one_in(10) {
        found.push(all[2]);
    }
    let file = (side.disk.0 as u64, side.disk.1.as_str());
    checked(&mut side.store, &side.path, file, now, &found);
    format!("finds {found:?} in {:?}", side.disk)
}

/// A decision on one of the findings shown, at times at the moment of the one before.
fn decide_one(r: &mut Rng, side: &mut Side, minute: u64) -> Option<String> {
    let view = side.store.file_view(&side.path).unwrap();
    if view.findings.is_empty() {
        return None;
    }
    let f = r.one_of(&view.findings);
    let at = clock(minute - u64::from(r.one_in(8)));
    let had = view.decisions.get(&f.id).cloned();
    if f.original == "Teh cat" && r.one_in(8) {
        let layout = super::super::super::AssLayout {
            source_rows: vec![],
            result_rows: vec![],
            events: vec![],
        };
        let d = Decision {
            at: when(&at),
            layout: Some(layout),
            ..decision(f.id, State::Accepted, None)
        };
        side.store.decide_layout(&[(d, had)]).unwrap();
        return Some(format!("approves a layout of {}", f.suggestion));
    }
    let state = *r.one_of(&[
        State::Accepted,
        State::Accepted,
        State::Rejected,
        State::Pending,
    ]);
    if state == State::Pending && had.is_none() {
        return None;
    }
    decide(&mut side.store, f.id, state, &at);
    Some(format!("{state:?} {} at {at}", f.suggestion))
}

/// The accepted fixes applied, which makes the file another, of `bytes`.
fn apply(side: &mut Side, bytes: usize, now: &str) -> Option<String> {
    let view = side.store.file_view(&side.path).unwrap();
    let accepted = |id| view.state_of(id) == State::Accepted && !view.applied.contains(&id);
    let applied: Vec<Applied> = view
        .findings
        .iter()
        .filter(|f| accepted(f.id))
        .map(|f| Applied {
            finding: f.id,
            at: when(now),
        })
        .collect();
    if applied.is_empty() {
        return None;
    }
    let swapped = super::super::super::Swapped {
        path: side.path.clone(),
        from: (side.disk.0 as u64, when(&side.disk.1)),
        to: (bytes as u64, when(now)),
    };
    side.store.mark_applied(&applied, Some(&swapped)).unwrap();
    side.disk = (bytes, now.to_string());
    Some(format!("applies its fixes: {:?}", side.disk))
}

/// One history. An error is what does not hold, after what led to it.
fn history(seed: u64) -> Result<usize, String> {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let shared = tempfile::tempdir().unwrap();
    let same_path = rng.one_in(2);
    let mut sides: Vec<Side> = (0..2 + rng.below(2))
        .map(|i| {
            let (dir, store) = store();
            let root = if same_path {
                shared.path().to_path_buf()
            } else {
                shared.path().join(i.to_string())
            };
            Side {
                store,
                _dir: dir,
                path: root.join("Show/E01.mkv").to_str().unwrap().to_string(),
                root,
                disk: (10, clock(0)),
            }
        })
        .collect();
    let names: Vec<usize> = (0..sides.len()).collect();
    let mut log: Vec<String> = Vec::new();
    let mut imports = 0;
    for step in 0..16 + rng.below(24) {
        let minute = 10 + step;
        let now = clock(minute);
        let (i, j) = (*rng.one_of(&names), *rng.one_of(&names));
        let said = match rng.below(12) {
            0..=2 => Some(scan(&mut rng, &mut sides[i], &now)),
            3..=5 => decide_one(&mut rng, &mut sides[i], minute),
            6 => apply(&mut sides[i], 11 + log.len(), &now),
            7 if i == j => None,
            7 => {
                sides[i].disk = sides[j].disk.clone();
                if rng.one_in(2) {
                    sides[i].disk.1.clone_from(&now);
                }
                Some(format!("copies {j}'s file: {:?}", sides[i].disk))
            }
            8 => {
                let side = &mut sides[i];
                let file = (side.disk.0 as u64, side.disk.1.as_str());
                failed(&mut side.store, &side.path, file, &now);
                Some("fails to scan".into())
            }
            _ if i == j => None,
            n => {
                log.push(format!("{now} {i} imports {j}"));
                let said = |e| format!("history {seed}:\n{}\n{e}", log.join("\n"));
                imports += 1;
                let mut both = import(&mut sides, i, j).map_err(said)?;
                if n == 11 {
                    both &= import(&mut sides, j, i).map_err(said)?;
                    let shows = [i, j].map(|side| shown(&sides[side]));
                    if both && sides[i].disk == sides[j].disk && shows[0] != shows[1] {
                        return Err(said(format!("{i} and {j} show {shows:?}")));
                    }
                }
                None
            }
        };
        log.extend(said.map(|said| format!("{now} {i} {said}")));
    }
    Ok(imports)
}

#[test]
fn whatever_the_order_of_imports_no_check_or_decision_is_lost_or_made_up() {
    let imports: usize = SEEDS
        .map(|seed| history(seed).unwrap_or_else(|e| panic!("{e}")))
        .sum();
    assert!(imports > 50, "{imports}");
}
