//! What an opened file is called. A browser names a file by the folder that was opened
//! (`/Show/E01.mkv`) and no more; a database from a computer names it by its whole path. An
//! opened file that the database has goes by the database's name, so that its findings are its own
//! again, and an export of them is at home on that computer.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use jiff::Timestamp;
use subcheck_core::store::{Check, DecidedFinding, Known, State, same_file, same_time};

use crate::msg::{Opened, Stake};

/// What an opened file is known by.
pub struct Place {
    pub path: String,
    pub time: Timestamp,
    /// Whether it is at its own path while its folder is elsewhere.
    pub left: bool,
}

/// What each of `opened` is known by, given the files `recorded` and what was `decided` on
/// their findings: no two by one path.
///
/// No other file takes an opened one's own path, or a copy opened beside it could be taken for it. A
/// path starts at the opened folder, so a record at it of another size is of another show's file or
/// of this one before it was changed, and nothing tells which. A file that fits no record goes beside
/// the rest of its folder, but stays at its own path where that alone of the two has decisions:
/// they would be out of sight.
pub fn known(
    opened: &[Opened],
    recorded: &[(Known, Timestamp)],
    decided: &[DecidedFinding],
) -> Vec<Place> {
    let decided = decided.iter().filter(|d| is_decided(d));
    let decided: HashSet<&str> = decided.map(|d| d.finding.file.as_str()).collect();
    let files: Vec<Known> = recorded.iter().map(|(file, _)| file.clone()).collect();
    let times: HashMap<&str, (u64, Timestamp)> = recorded
        .iter()
        .map(|(file, at)| (file.path.as_str(), (file.size, *at)))
        .collect();
    let has = |file: &Opened| {
        let recorded = times.get(file.path.as_str());
        recorded.is_some_and(|(size, _)| *size == file.size)
    };
    let own: HashSet<&str> = opened.iter().map(|file| file.path.as_str()).collect();
    let mut taken = HashSet::new();
    let found: Vec<Option<String>> = opened
        .iter()
        .map(|file| {
            if has(file) {
                return Some(file.path.clone());
            }
            let file = Known {
                path: file.path.clone(),
                size: file.size,
            };
            same_file(&file, &files)
                .map(|f| f.path.clone())
                .filter(|path| !own.contains(path.as_str()) && taken.insert(path.clone()))
        })
        .collect();

    // A folder is where most of its files were found to be, so a new episode goes beside the rest.
    let mut parents: HashMap<&str, HashMap<&str, usize>> = HashMap::new();
    for (file, found) in opened.iter().zip(&found) {
        if let (Some(folder), Some(found)) = (folder(&file.path), found)
            && let Some(parent) = found.strip_suffix(&file.path)
        {
            *parents
                .entry(folder)
                .or_default()
                .entry(parent)
                .or_default() += 1;
        }
    }
    let parent = |path: &str| {
        let counts = parents.get(folder(path)?)?;
        let most = counts.iter().max_by_key(|(parent, n)| (**n, **parent))?;
        Some(*most.0)
    };
    opened
        .iter()
        .zip(&found)
        .map(|(file, found)| {
            let modified = Timestamp::from_millisecond(file.modified).unwrap_or_default();
            let parent = parent(&file.path);
            let path = found.clone().unwrap_or_else(|| {
                parent
                    .map(|parent| format!("{parent}{}", file.path))
                    .filter(|path| {
                        !decided.contains(file.path.as_str()) || decided.contains(path.as_str())
                    })
                    .filter(|path| !own.contains(path.as_str()) && taken.insert(path.clone()))
                    .unwrap_or_else(|| file.path.clone())
            });
            let time = match times.get(path.as_str()) {
                Some((size, at)) if *size == file.size && same_time(*at, modified) => *at,
                _ => modified,
            };
            let left = path == file.path && parent.is_some_and(|parent| !parent.is_empty());
            Place { path, time, left }
        })
        .collect()
}

/// Whether a decision on the finding stands, and a view shows it.
pub fn is_decided(d: &DecidedFinding) -> bool {
    d.current && d.decision.state != State::Pending
}

/// Whether a scan here would replace the decided finding too: it makes no check by ASR.
pub fn scan_replaces(d: &DecidedFinding) -> bool {
    is_decided(d) && d.finding.check() != Check::Asr
}

/// `/Show/` of `/Show/E01.mkv`: the folder that was opened. `None` for a file opened by itself.
fn folder(path: &str) -> Option<&str> {
    let end = path.get(1..)?.find('/')?;
    path.get(..end + 2)
}

/// Whether `path`, as the page names an opened file, came in one of `folders`, by their names.
pub fn came_in(path: &str, folders: &[String]) -> bool {
    folder(path).is_some_and(|f| folders.iter().any(|name| name == f.trim_matches('/')))
}

/// What the person knows the file at `path` by, as the page names it: the folder that was opened, or
/// the file where it was opened alone.
pub fn opened_as(path: &str) -> &str {
    folder(path).unwrap_or(path).trim_matches('/')
}

/// The same for a file that is not open, by its recorded path: the folder it was in.
pub fn recorded_as(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some((folder, _)) if !folder.is_empty() => folder.trim_matches('/'),
        _ => path.trim_matches('/'),
    }
}

/// The decisions on each file that would be replaced, `(name, decisions)`, by the name.
pub fn stakes<'a>(files: impl IntoIterator<Item = (&'a str, usize)>) -> Vec<Stake> {
    let mut stakes: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for (name, decisions) in files {
        let (files, all) = stakes.entry(name).or_default();
        *files += 1;
        *all += decisions;
    }
    stakes
        .into_iter()
        .map(|(name, (files, decisions))| Stake {
            name: name.to_string(),
            files,
            decisions,
        })
        .collect()
}

/// What to scan, or show, for the files opened as `opened` and known as `known`, less those known
/// by a path in `without`: each folder that was opened, where its files are together and none of
/// `without` is under it, else the files. One left behind by its folder goes alone too: what else is
/// recorded there is another show's.
pub fn roots(opened: &[Opened], known: &[Place], without: &BTreeSet<String>) -> Vec<String> {
    let mut roots = Vec::new();
    for (file, Place { path, left, .. }) in opened.iter().zip(known) {
        if without.contains(path) {
            continue;
        }
        let root = folder(&file.path)
            .and_then(|folder| {
                let parent = path.strip_suffix(&file.path)?;
                (!*left).then(|| format!("{parent}{}", folder.trim_end_matches('/')))
            })
            .filter(|root| !without.iter().any(|path| Path::new(path).starts_with(root)))
            .unwrap_or_else(|| path.clone());
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use subcheck_core::store::{Decision, Finding};

    use super::*;

    fn opened(path: &str, size: u64, modified: i64) -> Opened {
        Opened {
            path: path.into(),
            size,
            modified,
        }
    }

    fn recorded(path: &str, size: u64, at: &str) -> (Known, Timestamp) {
        let path = path.into();
        (Known { path, size }, at.parse().unwrap())
    }

    /// A decision on a finding of the current check, made by `source`, of the file at `path`.
    fn decided(path: &str, source: &str, state: State) -> DecidedFinding {
        DecidedFinding {
            finding: Finding {
                id: 1,
                file: path.into(),
                style: String::new(),
                original: "befor".into(),
                suggestion: "before".into(),
                reason: String::new(),
                source: source.into(),
                occurrences: Vec::new(),
                before: Vec::new(),
                after: Vec::new(),
                timing: None,
                retime: None,
            },
            decision: Decision {
                finding: 1,
                state,
                edited: None,
                layout: None,
                retime_skipped: Vec::new(),
                at: Timestamp::UNIX_EPOCH,
            },
            size: 9,
            current: true,
            applied: None,
        }
    }

    #[test]
    fn a_folder_the_database_has_goes_by_its_path_there_new_files_too() {
        let had = [
            recorded("/videos/Show/S1/E01.mkv", 5, "2026-01-01T00:00:00.123456Z"),
            recorded("/videos/Show/S1/E02.mkv", 6, "2026-01-01T00:00:00Z"),
        ];
        let first = had[0].1.as_millisecond();
        let files = [
            opened("/Show/S1/E01.mkv", 5, first),
            opened("/Show/S1/E02.mkv", 6, 7000),
            opened("/Show/S1/E03.mkv", 7, 8000),
            opened("/Other/E03.mkv", 7, 8000),
            opened("/E09.mkv", 1, 0),
        ];
        let known = known(&files, &had, &[]);
        let paths: Vec<&str> = known.iter().map(|place| place.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/videos/Show/S1/E01.mkv",
                "/videos/Show/S1/E02.mkv",
                "/videos/Show/S1/E03.mkv",
                "/Other/E03.mkv",
                "/E09.mkv",
            ]
        );
        // The browser's milliseconds are the recorded time; another time is its own.
        assert_eq!(known[0].time, had[0].1);
        assert_eq!(known[1].time.as_millisecond(), 7000);
        assert_eq!(
            roots(&files, &known, &BTreeSet::new()),
            ["/videos/Show", "/Other", "/E09.mkv"]
        );
        // With one of its files left out, a folder's others go by themselves.
        let without = BTreeSet::from(["/videos/Show/S1/E02.mkv".to_string()]);
        assert_eq!(
            roots(&files, &known, &without),
            [
                "/videos/Show/S1/E01.mkv",
                "/videos/Show/S1/E03.mkv",
                "/Other",
                "/E09.mkv",
            ]
        );
    }

    #[test]
    fn a_copy_never_takes_the_path_of_a_file_that_is_open_too() {
        let had = [recorded("/Videos/Show/E01.mkv", 5, "2026-01-01T00:00:00Z")];
        let files = [
            opened("/Videos/A copy/E01.mkv", 5, 0),
            opened("/Videos/Show/E01.mkv", 5, 0),
        ];
        let paths: Vec<String> = known(&files, &had, &[])
            .into_iter()
            .map(|place| place.path)
            .collect();
        assert_eq!(paths, ["/Videos/A copy/E01.mkv", "/Videos/Show/E01.mkv"]);

        // Nor does a new file, by going beside its folder's others, take one another file has.
        let had = [
            recorded("/v/Show/E01.mkv", 5, "2026-01-01T00:00:00Z"),
            recorded("/v/Show/E02.mkv", 6, "2026-01-01T00:00:00Z"),
        ];
        let files = [
            opened("/Other/E02.mkv", 6, 0),
            opened("/Show/E01.mkv", 5, 0),
            opened("/Show/E02.mkv", 7, 0),
        ];
        let paths: Vec<String> = known(&files, &had, &[])
            .into_iter()
            .map(|place| place.path)
            .collect();
        assert_eq!(
            paths,
            ["/v/Show/E02.mkv", "/v/Show/E01.mkv", "/Show/E02.mkv"]
        );
    }

    #[test]
    fn a_path_recorded_of_another_file_does_not_hide_the_files_own_record() {
        // This browser scanned one show, and has a computer's records of the other.
        let had = [
            recorded("/Season 1/E01.mkv", 9, "2026-01-01T00:00:00Z"),
            recorded("/Season 1/E02.mkv", 9, "2026-01-01T00:00:00Z"),
            recorded("/videos/A/Season 1/E01.mkv", 5, "2026-01-01T00:00:00Z"),
        ];
        let paths = |files: &[Opened]| -> Vec<String> {
            let known = known(files, &had, &[]);
            known.into_iter().map(|place| place.path).collect()
        };
        let first = opened("/Season 1/E01.mkv", 5, 0);
        // A new episode goes beside the rest of its show, not over the other show's.
        assert_eq!(
            paths(&[first, opened("/Season 1/E02.mkv", 6, 0)]),
            ["/videos/A/Season 1/E01.mkv", "/videos/A/Season 1/E02.mkv"]
        );
        // The other show's own files are at their own paths.
        assert_eq!(
            paths(&[opened("/Season 1/E01.mkv", 9, 0)]),
            ["/Season 1/E01.mkv"]
        );
        // One changed since, with no other record, is still at its own.
        assert_eq!(
            paths(&[opened("/Season 1/E01.mkv", 7, 0)]),
            ["/Season 1/E01.mkv"]
        );
        // A copy opened beside it finds the record taken, whichever comes first.
        let copy = opened("/B copy/E01.mkv", 9, 0);
        let own = opened("/Season 1/E01.mkv", 9, 0);
        assert_eq!(
            paths(&[copy, own]),
            ["/B copy/E01.mkv", "/Season 1/E01.mkv"]
        );
    }

    #[test]
    fn a_file_stays_at_its_own_record_where_that_has_decisions_to_lose() {
        let mut had = vec![
            recorded("/Season 1/E01.mkv", 9, "2026-01-01T00:00:00Z"),
            recorded("/Season 1/E02.mkv", 9, "2026-01-01T00:00:00Z"),
            recorded("/videos/A/Season 1/E01.mkv", 5, "2026-01-01T00:00:00Z"),
        ];
        let files = [
            opened("/Season 1/E01.mkv", 5, 0),
            opened("/Season 1/E02.mkv", 6, 0),
            opened("/Season 1/E03.mkv", 6, 0),
        ];
        // Those on E01 do not hold it: its own record is another.
        let held = [
            decided("/Season 1/E01.mkv", "llm", State::Accepted),
            decided("/Season 1/E02.mkv", "llm", State::Rejected),
        ];
        let paths = |had: &[(Known, Timestamp)], decided: &[DecidedFinding]| -> Vec<String> {
            let known = known(&files, had, decided);
            known.into_iter().map(|place| place.path).collect()
        };
        let stays = [
            "/videos/A/Season 1/E01.mkv",
            "/Season 1/E02.mkv",
            "/videos/A/Season 1/E03.mkv",
        ];
        assert_eq!(paths(&had, &held), stays);
        // A record beside the rest, of a third size, changes nothing either way.
        let third = recorded("/videos/A/Season 1/E02.mkv", 7, "2026-01-01T00:00:00Z");
        had.push(third);
        assert_eq!(paths(&had, &held), stays);
        let beside = [
            "/videos/A/Season 1/E01.mkv",
            "/videos/A/Season 1/E02.mkv",
            "/videos/A/Season 1/E03.mkv",
        ];
        assert_eq!(paths(&had, &[]), beside);
        // With decisions to lose at both, it goes beside the rest: a scan asks about those there,
        // and leaves its own path's alone.
        let [first, second] = held;
        let there = decided("/videos/A/Season 1/E02.mkv", "llm", State::Accepted);
        assert_eq!(paths(&had, &[first, second, there]), beside);
    }

    #[test]
    fn a_decision_on_speech_holds_a_file_though_no_scan_here_replaces_it() {
        let had = [
            recorded("/S/E01.mkv", 9, "2026-01-01T00:00:00Z"),
            recorded("/S/E02.mkv", 9, "2026-01-01T00:00:00Z"),
            recorded("/v/S/E01.mkv", 5, "2026-01-01T00:00:00Z"),
        ];
        let files = [opened("/S/E01.mkv", 5, 0), opened("/S/E02.mkv", 6, 0)];
        let second = |on: DecidedFinding| known(&files, &had, &[on])[1].path.clone();
        let on = |source, state| decided("/S/E02.mkv", source, state);
        assert_eq!(second(on("asr", State::Accepted)), "/S/E02.mkv");
        assert!(!scan_replaces(&on("asr", State::Accepted)));
        assert_eq!(second(on("timing", State::Rejected)), "/S/E02.mkv");
        assert!(scan_replaces(&on("timing", State::Rejected)));

        // One taken back, or on a check that has given way to a later one, holds nothing.
        let gone = DecidedFinding {
            current: false,
            ..on("llm", State::Accepted)
        };
        for none in [on("llm", State::Pending), gone] {
            assert!(!scan_replaces(&none));
            assert_eq!(second(none), "/v/S/E02.mkv");
        }
    }

    #[test]
    fn a_file_left_behind_by_its_folder_is_named_alone() {
        let files = [
            opened("/S/E01.mkv", 5, 0),
            opened("/S/E02.mkv", 6, 0),
            opened("/S/E03.mkv", 7, 0),
            opened("/T/E01.mkv", 8, 0),
        ];
        let had = [
            recorded("/v/S/E01.mkv", 5, "2026-01-01T00:00:00Z"),
            recorded("/S/E02.mkv", 6, "2026-01-01T00:00:00Z"),
            recorded("/v/S/E03.mkv", 7, "2026-01-01T00:00:00Z"),
        ];
        let apart = known(&files, &had, &[]);
        let all = BTreeSet::new();
        assert_eq!(roots(&files, &apart, &all), ["/v/S", "/S/E02.mkv", "/T"]);
        let without = BTreeSet::from(["/S/E02.mkv".to_string()]);
        assert_eq!(roots(&files, &apart, &without), ["/v/S", "/T"]);
        let without = BTreeSet::from(["/v/S/E01.mkv".to_string()]);
        assert_eq!(
            roots(&files, &apart, &without),
            ["/S/E02.mkv", "/v/S/E03.mkv", "/T"]
        );
        let together = known(&files, &[], &[]);
        assert_eq!(roots(&files, &together, &all), ["/S", "/T"]);

        // With most of the folder at its own paths, it is that folder still.
        let most: Vec<Opened> = (1..=21)
            .map(|n| opened(&format!("/Show/E{n:02}.mkv"), n, 0))
            .collect();
        let mut had: Vec<(Known, Timestamp)> = (1..=20)
            .map(|n| recorded(&format!("/Show/E{n:02}.mkv"), n, "2026-01-01T00:00:00Z"))
            .collect();
        let last = "/videos/Show/E21.mkv";
        had.push(recorded(last, 21, "2026-01-01T00:00:00Z"));
        let mostly = known(&most, &had, &[]);
        assert_eq!(mostly[20].path, last);
        assert_eq!(roots(&most, &mostly, &all), ["/Show", "/videos/Show"]);

        // Files held for their decisions do not make the folder theirs, however many.
        let had = [recorded("/v/S/E01.mkv", 5, "2026-01-01T00:00:00Z")];
        let held = ["/S/E02.mkv", "/S/E03.mkv"].map(|path| decided(path, "llm", State::Accepted));
        assert_eq!(
            roots(&files, &known(&files, &had, &held), &all),
            ["/v/S", "/S/E02.mkv", "/S/E03.mkv", "/T"]
        );
    }

    #[test]
    fn stakes_are_told_by_the_folder_that_was_opened() {
        let files = [
            ("/Season 1/E01.mkv", 2),
            ("/Season 1/extras/E09.mkv", 3),
            ("/E01.mkv", 1),
        ];
        let stake = |name: &str, files, decisions| Stake {
            name: name.into(),
            files,
            decisions,
        };
        assert_eq!(
            stakes(files.map(|(path, n)| (opened_as(path), n))),
            [stake("E01.mkv", 1, 1), stake("Season 1", 2, 5)]
        );
        assert_eq!(recorded_as("/videos/Show/S1/E01.mkv"), "videos/Show/S1");
        assert_eq!(recorded_as("/E01.mkv"), "E01.mkv");

        let folders = ["Season 1".to_string()];
        assert!(came_in("/Season 1/extras/E09.mkv", &folders));
        assert!(!came_in("/Season 10/E01.mkv", &folders));
        assert!(!came_in("/Season 1", &folders));
    }

    #[test]
    fn two_opened_files_never_share_a_recorded_one() {
        let had = [recorded("/v/E01.mkv", 5, "2026-01-01T00:00:00Z")];
        let files = [opened("/A/E01.mkv", 5, 0), opened("/B/E01.mkv", 5, 0)];
        let known = known(&files, &had, &[]);
        assert_eq!(known[0].path, "/v/E01.mkv");
        assert_eq!(known[1].path, "/B/E01.mkv");
        assert_eq!(
            roots(&files, &known, &BTreeSet::new()),
            ["/v/E01.mkv", "/B"]
        );
    }
}
