use super::*;

fn element(id: u32, body: &[u8]) -> Vec<u8> {
    let id = id.to_be_bytes();
    let id = &id[id.iter().position(|&b| b != 0).unwrap()..];
    let size = (0x1000_0000_u32 | u32::try_from(body.len()).unwrap()).to_be_bytes();
    [id, &size, body].concat()
}

fn uint(id: u32, n: u64) -> Vec<u8> {
    element(id, &n.to_be_bytes())
}

fn master(id: u32, parts: &[Vec<u8>]) -> Vec<u8> {
    element(id, &parts.concat())
}

fn track(number: u64, kind: u64, codec: &[u8], default: Option<u64>) -> Vec<u8> {
    track_with_private(number, kind, codec, default, None)
}

fn track_with_private(
    number: u64,
    kind: u64,
    codec: &[u8],
    default: Option<u64>,
    private: Option<&[u8]>,
) -> Vec<u8> {
    let mut fields = vec![
        uint(mkv::TRACK_NUMBER, number),
        uint(mkv::TRACK_UID, number),
        uint(mkv::TRACK_TYPE, kind),
        element(mkv::CODEC_ID, codec),
    ];
    if let Some(ns) = default {
        fields.push(uint(mkv::DEFAULT_DURATION, ns));
    }
    if let Some(private) = private {
        fields.push(element(mkv::CODEC_PRIVATE, private));
    }
    master(mkv::TRACK_ENTRY, &fields)
}

fn cue(track: u64, time: u64, cluster: u64, relative: u64) -> Vec<u8> {
    master(
        mkv::CUE_POINT,
        &[
            uint(mkv::CUE_TIME, time),
            master(
                mkv::CUE_TRACK_POSITIONS,
                &[
                    uint(mkv::CUE_TRACK, track),
                    uint(mkv::CUE_CLUSTER_POSITION, cluster),
                    uint(mkv::CUE_RELATIVE_POSITION, relative),
                ],
            ),
        ],
    )
}

struct Subtitle<'a> {
    number: u8,
    start: u64,
    duration: Option<u64>,
    text: &'a [u8],
    flags: u8,
    cued: bool,
}

fn events(moved: bool) -> Vec<Subtitle<'static>> {
    [
        (400, 40, b"Prefix." as &[u8]),
        (if moved { 920 } else { 1000 }, 160, b"Middle."),
        (1600, 200, b"Suffix."),
    ]
    .into_iter()
    .map(|(start, duration, text)| Subtitle {
        number: 1,
        start,
        duration: Some(duration),
        text,
        flags: 0,
        cued: true,
    })
    .collect()
}

fn file(path: &Path, entries: &[Subtitle], default_duration: Option<u64>) {
    file_with_video(
        path,
        entries,
        default_duration,
        1_000_000,
        0,
        b"S_TEXT/UTF8",
    );
}

fn file_with_video(
    path: &Path,
    entries: &[Subtitle],
    default_duration: Option<u64>,
    scale: u64,
    first_cue: u64,
    codec: &[u8],
) {
    let mut tracks = vec![
        track(1, mkv::TRACK_TYPE_SUBTITLE, codec, default_duration),
        track(2, mkv::TRACK_TYPE_VIDEO, b"V_VP8", Some(40_000_000)),
    ];
    if entries.iter().any(|e| e.number == 3) {
        tracks.push(track(3, mkv::TRACK_TYPE_SUBTITLE, b"S_TEXT/UTF8", None));
    }
    write_fixture(path, entries, scale, first_cue, &tracks, false);
}

fn write_fixture(
    path: &Path,
    entries: &[Subtitle],
    scale: u64,
    first_cue: u64,
    tracks: &[Vec<u8>],
    duplicate_timestamp: bool,
) {
    write_fixture_with_extras(
        path,
        entries,
        scale,
        first_cue,
        tracks,
        duplicate_timestamp,
        FixtureExtras::default(),
    );
}

#[derive(Clone, Copy, Default)]
struct FixtureExtras<'a> {
    block_child: Option<(u8, &'a [u8])>,
    info_child: Option<&'a [u8]>,
    trailing_info: Option<&'a [u8]>,
}

fn write_fixture_with_extras(
    path: &Path,
    entries: &[Subtitle],
    scale: u64,
    first_cue: u64,
    tracks: &[Vec<u8>],
    duplicate_timestamp: bool,
    extras: FixtureExtras<'_>,
) {
    let app = b"synthetic";
    let tracks = master(mkv::TRACKS, tracks);
    let mut info = vec![element(mkv::WRITING_APP, app)];
    info.extend(extras.info_child.map(<[u8]>::to_vec));
    info.push(uint(mkv::TIMESTAMP_SCALE, scale));
    let mut segment = [master(mkv::INFO, &info), tracks].concat();
    let tag = |name, value| {
        master(
            mkv::SIMPLE_TAG,
            &[
                element(mkv::TAG_NAME, name),
                element(mkv::TAG_STRING, value),
            ],
        )
    };
    let count = entries.iter().filter(|e| e.cued).count();
    segment.extend(master(
        mkv::TAGS,
        &[master(
            mkv::TAG,
            &[
                master(mkv::TARGETS, &[uint(mkv::TAG_TRACK_UID, 1)]),
                tag(b"_STATISTICS_WRITING_APP", app),
                tag(
                    b"NUMBER_OF_FRAMES",
                    entries
                        .iter()
                        .filter(|e| e.number == 1 && e.cued)
                        .count()
                        .to_string()
                        .as_bytes(),
                ),
            ],
        )],
    ));
    let mut cues: Vec<_> = (0..10)
        .map(|n| cue(2, first_cue + n * 2_000_000_000 / scale, 0, 0))
        .collect();
    let cluster_start =
        segment.len() + master(mkv::CUES, &[]).len() + cue(1, 0, 0, 0).len() * (cues.len() + count);
    let mut clusters = Vec::new();
    for entry in entries {
        let stamp = uint(mkv::TIMESTAMP, entry.start);
        if entry.cued {
            cues.push(cue(
                u64::from(entry.number),
                entry.start,
                (cluster_start + clusters.len()) as u64,
                stamp.len() as u64,
            ));
        }
        let body = [&[0x80 | entry.number, 0, 0, entry.flags][..], entry.text].concat();
        let block = match entry.duration {
            Some(d) => {
                let mut children = vec![element(mkv::BLOCK, &body), uint(mkv::BLOCK_DURATION, d)];
                if let Some((number, child)) = extras.block_child
                    && number == entry.number
                {
                    children.push(child.to_vec());
                }
                master(mkv::BLOCK_GROUP, &children)
            }
            None => element(mkv::SIMPLE_BLOCK, &body),
        };
        let mut parts = vec![stamp, block];
        if duplicate_timestamp {
            parts.push(parts[0].clone());
        }
        clusters.extend(master(mkv::CLUSTER, &parts));
    }
    segment.extend(master(mkv::CUES, &cues));
    assert_eq!(segment.len(), cluster_start);
    segment.extend(clusters);
    if let Some(info) = extras.trailing_info {
        segment.extend(element(mkv::INFO, info));
    }
    fs::write(
        path,
        [element(mkv::EBML, b""), element(mkv::SEGMENT, &segment)].concat(),
    )
    .unwrap();
}

fn finding(path: &Path, prefix_duration: i64) -> Finding {
    let middle = store::LineRef {
        raw: "Middle.".into(),
        start_ms: 1000,
        end_ms: 1160,
    };
    let stretch = |from_ms, frames, anchor: Option<store::LineRef>| store::FixStretch {
        from_ms,
        to_ms: None,
        frames,
        first: anchor.clone(),
        last: anchor,
        frame_ms: None,
    };
    let row = |raw: &str, before_ns, after_ns| store::ScopeEvent {
        raw: raw.into(),
        before_ns,
        after_ns,
    };
    Finding {
        id: 7,
        file: path.to_string_lossy().into_owned(),
        style: String::new(),
        original: "two frames late".into(),
        suggestion: "shift two frames earlier".into(),
        reason: String::new(),
        source: "timing".into(),
        occurrences: vec![],
        before: vec![],
        after: vec![],
        timing: Some(store::TimingFix {
            track: 0,
            frame_ns: 40_000_000,
            stretches: vec![
                stretch(None, 0, None),
                stretch(Some(1000), 2, Some(middle)),
                stretch(Some(1600), 0, None),
            ],
            unshifted: vec![],
            scope: Some(store::TimingScope {
                events: vec![
                    row(
                        "Prefix.",
                        (400_000_000, 400_000_000 + prefix_duration),
                        None,
                    ),
                    row(
                        "Middle.",
                        (1_000_000_000, 1_160_000_000),
                        Some((920_000_000, 1_080_000_000)),
                    ),
                    row("Suffix.", (1_600_000_000, 1_800_000_000), None),
                ],
            }),
            basis: store::Basis::Cuts {
                times: 6,
                agreeing: 1,
                windows: 1,
            },
        }),
        retime: None,
    }
}

fn second_guard(path: &Path) -> Finding {
    let mut sibling = finding(path, 40_000_000);
    sibling.id += 1;
    sibling.timing.as_mut().unwrap().track = 2;
    sibling
}

fn two_guard_tracks() -> Vec<Vec<u8>> {
    vec![
        track(1, mkv::TRACK_TYPE_SUBTITLE, b"S_TEXT/UTF8", None),
        track(2, mkv::TRACK_TYPE_VIDEO, b"V_VP8", Some(40_000_000)),
        track(3, mkv::TRACK_TYPE_SUBTITLE, b"S_TEXT/UTF8", None),
    ]
}

fn sibling_rows(moved: bool) -> Vec<Subtitle<'static>> {
    events(moved)
        .into_iter()
        .map(|row| Subtitle { number: 3, ..row })
        .collect()
}

#[test]
fn review_local_block_failure_leaves_sibling_guard_provable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let bad = finding(&path, 40_000_000);
    let sibling = second_guard(&path);
    let tracks = two_guard_tracks();
    let mut rows = events(false);
    rows.extend(sibling_rows(true));
    rows[0].flags = 0x02;
    let selected = [&bad, &sibling];
    let mode = Mode::Apply {
        backup: true,
        full: false,
    };
    let apply = job(&path, &selected, &mode, OsStr::new("unused"));
    for structural in [true, false] {
        write_fixture(&path, &rows, 1_000_000, 0, &tracks, structural);
        let before = fs::read(&path).unwrap();
        let done = apply.run(&mut Vec::new()).unwrap();
        let refused = Outcome::ByHand(shift::RECHECK.into());
        let expected = if structural {
            refused.clone()
        } else {
            Outcome::AlreadyApplied
        };
        assert_eq!(done.outcomes, [(bad.id, refused), (sibling.id, expected)]);
        assert!(!done.remuxed);
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[test]
fn follow_up_cluster_timestamp_is_required_even_for_refused_blocks() {
    let mut results = Vec::new();
    for cluster_index in [0, 1] {
        for missing in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("original.mkv");
            let mut rows = events(false);
            rows[0].flags = 0x02;
            rows.extend(sibling_rows(true));
            write_fixture(&path, &rows, 1_000_000, 0, &two_guard_tracks(), false);
            let (reader, layout) = mkv::open(&path).unwrap();
            let first = reader.header_at(layout.first_cluster.unwrap()).unwrap();
            let cluster = if cluster_index == 0 {
                first
            } else {
                reader.header_at(first.end().unwrap()).unwrap()
            };
            let timestamp = reader.header_at(cluster.data_start).unwrap();
            assert_eq!(timestamp.id, mkv::TIMESTAMP);
            let mut authored = fs::read(&path).unwrap();
            if missing {
                authored[usize::try_from(timestamp.offset).unwrap()] = 0xEC; // Void
            } else {
                let start = usize::try_from(timestamp.data_start).unwrap();
                authored[start..start + 8].copy_from_slice(&u64::MAX.to_be_bytes());
            }
            fs::write(&path, &authored).unwrap();
            let (mut store, scan, accepted) = accept_many(
                &path,
                vec![finding(&path, 40_000_000), second_guard(&path)],
                None,
            );
            let tool = fake_mkvmerge(dir.path());
            let mut out = Vec::new();
            let summary = run(
                &accepted,
                &mut store,
                dir.path(),
                &Mode::Apply {
                    backup: true,
                    full: false,
                },
                false,
                tool.as_os_str(),
                &mut out,
                &|_| {},
            )
            .unwrap();
            assert_eq!(summary.remuxed, 0, "{}", String::from_utf8_lossy(&out));
            let applied = store.run_view(&scan).unwrap().applied.len();
            results.push((cluster_index, missing, summary.by_hand, applied));
            assert_eq!(fs::read(&path).unwrap(), authored);
        }
    }
    assert_eq!(
        results,
        [
            (0, true, 2, 0),
            (0, false, 2, 0),
            (1, true, 2, 0),
            (1, false, 2, 0)
        ]
    );
}

fn guarded_header_track(codec: &[u8]) -> Vec<u8> {
    master(
        mkv::TRACK_ENTRY,
        &[
            uint(mkv::TRACK_NUMBER, 1),
            uint(mkv::TRACK_UID, 1),
            uint(mkv::TRACK_TYPE, mkv::TRACK_TYPE_SUBTITLE),
            element(mkv::CODEC_ID, codec),
            element(
                mkv::CODEC_PRIVATE,
                b"ordinary header above the injected cap",
            ),
        ],
    )
}

#[test]
fn review_local_header_limit_allows_a_verified_sibling_shift() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let mut tracks = two_guard_tracks();
    tracks[0] = guarded_header_track(b"S_TEXT/UTF8");
    let bad = finding(&path, 40_000_000);
    let sibling = second_guard(&path);
    for (path, moved) in [
        (&path, false),
        (&dir.path().join("output-fixture.mkv"), true),
    ] {
        let mut rows = events(false);
        rows.extend(sibling_rows(moved));
        write_fixture(path, &rows, 1_000_000, 0, &tracks, false);
    }
    let tool = fake_mkvmerge(dir.path());
    let selected = [&bad, &sibling];
    let mode = Mode::Apply {
        backup: true,
        full: false,
    };
    let refused = Outcome::ByHand(shift::RECHECK.into());
    let before = fs::read(&path).unwrap();
    let untouched = blocks::with_codec_private_limit(16, || {
        job(&path, &[&bad], &mode, OsStr::new("unused")).run(&mut Vec::new())
    })
    .unwrap();
    assert_eq!(untouched.outcomes, [(bad.id, refused.clone())]);
    assert!(!untouched.remuxed);
    assert_eq!(fs::read(&path).unwrap(), before);

    let done = blocks::with_codec_private_limit(16, || {
        job(&path, &selected, &mode, tool.as_os_str()).run(&mut Vec::new())
    })
    .unwrap();
    assert_eq!(
        done.outcomes,
        [
            (bad.id, refused),
            (
                sibling.id,
                Outcome::Shifted {
                    events: 1,
                    cut: vec![]
                }
            ),
        ]
    );
    assert!(done.remuxed);
}

#[test]
fn follow_up_layout_retry_requires_a_proved_codec_private() {
    for moved in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("original.mkv");
        let mut tracks = two_guard_tracks();
        tracks[0] = guarded_header_track(b"S_TEXT/ASS");
        let raw = ["Prefix.", r"{\pos(120,70)}Grape\Nfruit \Nwater", "Suffix."]
            .map(|text| format!("0,Default,,0,0,0,,{text}"));
        let payloads = std::array::from_fn::<_, 3, _>(|i| format!("{i},{}", raw[i]));
        let mut rows = events(false);
        for (row, payload) in rows.iter_mut().zip(&payloads) {
            row.text = payload.as_bytes();
        }
        write_fixture(&path, &rows, 1_000_000, 0, &tracks, false);
        let mut timing = finding(&path, 40_000_000);
        let fix = timing.timing.as_mut().unwrap();
        for (row, raw) in fix.scope.as_mut().unwrap().events.iter_mut().zip(&raw) {
            row.raw.clone_from(raw);
        }
        let middle = &mut fix.stretches[1];
        let anchor = middle.first.as_mut().unwrap();
        anchor.raw.clone_from(&raw[1]);
        middle.last = Some(anchor.clone());
        let typo = Finding {
            style: "Default".into(),
            source: "llm".into(),
            original: "Grape fruit water".into(),
            suggestion: "Grapefruit".into(),
            occurrences: vec![crate::text::Occurrence {
                track: 0,
                start_ms: 1000,
                end_ms: 1160,
            }],
            timing: None,
            ..timing.clone()
        };
        let (mut store, scan, accepted) = accept(&path, timing, Some(typo));
        let typo = accepted
            .findings
            .iter()
            .find(|f| f.timing.is_none())
            .unwrap();
        let layout = preview_layout(&accepted, typo).unwrap();
        let exactly_written = format!("1,{}", layout.events[0].result);
        assert_eq!(layout.result_rows, ["Grape-", "fruit"]);
        store
            .decide(&[store::Decision {
                finding: typo.id,
                state: store::State::Accepted,
                edited: None,
                layout: Some(layout),
                at: Timestamp::now(),
                retime_skipped: Vec::new(),
            }])
            .unwrap();
        rows[1].text = exactly_written.as_bytes();
        if moved {
            rows[1].start = 920;
        }
        write_fixture(&path, &rows, 1_000_000, 0, &tracks, false);
        let before = fs::read(&path).unwrap();
        let stamp = file_stamp(&path).unwrap();
        let tool = fake_mkvmerge(dir.path());
        for (limit, expected_marks) in [(16, 0), (1024, 1 + usize::from(moved))] {
            let accepted = store.run_view(&scan).unwrap();
            let mut out = Vec::new();
            let summary = blocks::with_codec_private_limit(limit, || {
                run(
                    &accepted,
                    &mut store,
                    dir.path(),
                    &Mode::Apply {
                        backup: true,
                        full: false,
                    },
                    false,
                    tool.as_os_str(),
                    &mut out,
                    &|_| {},
                )
            })
            .unwrap();
            assert_eq!(
                (summary.already, summary.by_hand, summary.remuxed),
                (expected_marks, 2 - expected_marks, 0),
                "moved={moved}, limit={limit}: {}",
                String::from_utf8_lossy(&out)
            );
            assert_eq!(store.run_view(&scan).unwrap().applied.len(), expected_marks);
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(file_stamp(&path).unwrap(), stamp);
            assert!(!backup_path(&path).exists());
        }
    }
}

#[test]
fn review_a_refused_header_stays_bounded_if_preservation_requires_a_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let mut tracks = two_guard_tracks();
    tracks[0] = guarded_header_track(b"S_TEXT/ASS");
    let mut rows = vec![Subtitle {
        number: 1,
        start: 400,
        duration: None,
        text: b"0,0,Default,,0,0,0,,Point.",
        flags: 0,
        cued: false,
    }];
    rows.extend(sibling_rows(false));
    write_fixture(&path, &rows, 1_000_000, 0, &tracks, false);
    let authored = set_lavf_writing_app(&path);

    let bad = finding(&path, 40_000_000);
    let sibling = second_guard(&path);
    let result = blocks::with_codec_private_limit(16, || {
        job(
            &path,
            &[&bad, &sibling],
            &Mode::DryRun,
            OsStr::new("unused"),
        )
        .run(&mut Vec::new())
    });
    assert!(matches!(result, Err(why) if why.contains("codec private bytes")));
    assert_eq!(fs::read(&path).unwrap(), authored);
}

fn set_lavf_writing_app(path: &Path) -> Vec<u8> {
    let mut authored = fs::read(path).unwrap();
    let app = authored.windows(9).position(|s| s == b"synthetic").unwrap();
    authored[app..app + 9].copy_from_slice(b"Lavf mock");
    fs::write(path, &authored).unwrap();
    authored
}

#[test]
fn follow_up_guarded_preservation_rechecks_the_source_at_swap() {
    for replace_at_swap in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("original.mkv");
        let output = dir.path().join("output-fixture.mkv");
        let mut tracks = two_guard_tracks();
        tracks[0] = guarded_header_track(b"S_TEXT/ASS");
        let mut rows = vec![Subtitle {
            number: 1,
            start: 400,
            duration: None,
            text: b"0,0,Default,,0,0,0,,Point.",
            flags: 0,
            cued: false,
        }];
        rows.extend(sibling_rows(false));
        write_fixture(&path, &rows, 1_000_000, 0, &tracks, false);
        let original = set_lavf_writing_app(&path);
        rows[0].duration = Some(0);
        rows[1].text = b"Edited prefix.";
        write_fixture(&output, &rows, 1_000_000, 0, &tracks, false);
        let timing = finding(&path, 40_000_000);
        let typo = Finding {
            source: "llm".into(),
            original: "Prefix.".into(),
            suggestion: "Edited prefix.".into(),
            occurrences: vec![crate::text::Occurrence {
                track: 2,
                start_ms: 400,
                end_ms: 440,
            }],
            timing: None,
            ..timing.clone()
        };
        let (mut store, scan, accepted) = accept(&path, timing, Some(typo));
        let tool = fake_mkvmerge(dir.path());
        let peer = dir.path().join("peer.mkv");
        fs::write(&peer, b"peer replacement").unwrap();
        let mut out = Vec::new();
        let summary = run(
            &accepted,
            &mut store,
            dir.path(),
            &Mode::Apply {
                backup: true,
                full: false,
            },
            false,
            tool.as_os_str(),
            &mut out,
            &|event| {
                if replace_at_swap && matches!(event, Event::Stage(_, Stage::Swap)) {
                    fs::rename(&peer, &path).unwrap();
                }
            },
        )
        .unwrap();
        let out = String::from_utf8_lossy(&out);
        assert!(out.contains("preserving zero-length ASS events"), "{out}");
        let applied = store.run_view(&scan).unwrap().applied;
        if replace_at_swap {
            assert!(!peer.exists(), "the swap hook did not run: {out}");
            assert!(
                fs::read(&path).unwrap() == b"peer replacement",
                "the remux overwrote the peer source ({} applied marks): {out}",
                applied.len()
            );
            assert_eq!((summary.failed, summary.remuxed), (1, 0), "{out}");
            assert!(out.contains("file changed during apply"), "{out}");
            assert!(applied.is_empty());
            assert!(!backup_path(&path).exists());
        } else {
            assert_eq!((summary.failed, summary.remuxed), (0, 1), "{out}");
            assert_eq!(applied.len(), 1);
            assert_eq!(fs::read(&path).unwrap(), fs::read(&output).unwrap());
            assert_eq!(fs::read(backup_path(&path)).unwrap(), original);
        }
    }
}

fn job<'a>(path: &'a Path, timing: &'a [&'a Finding], mode: &'a Mode, tool: &'a OsStr) -> Job<'a> {
    Job {
        path,
        name: "synthetic".into(),
        fixes: &[],
        timing,
        retimes: &[],
        applied_retimes: &[],
        mode,
        karaoke: false,
        state: path.parent().unwrap(),
        mkvmerge: tool,
        report: &|_| {},
    }
}

fn fake_mkvmerge(dir: &Path) -> PathBuf {
    crate::test_support::script(
        dir,
        "fake-mkvmerge",
        "case \"$1\" in\n  --version) exit 0 ;;\n  -J) printf '%s\\n' '{\"tracks\":[]}' ;;\n  *) cp \"$(dirname \"$0\")/output-fixture.mkv\" \"$3\" ;;\nesac\n",
    )
}

#[test]
fn guarded_review_refuses_a_rounded_default_in_preflight() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let mut original = events(false);
    original[0].duration = None;
    file(&path, &original, Some(40_400_000));
    let f = finding(&path, 40_400_000);
    let done = job(&path, &[&f], &Mode::DryRun, OsStr::new("unused"))
        .run(&mut Vec::new())
        .unwrap();
    assert_eq!(
        done.outcomes,
        [(f.id, Outcome::ByHand(shift::RECHECK.into()))]
    );
}

#[test]
fn guarded_review_checks_complete_exact_output_before_swap_and_in_check_mode() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let out = remux_path(&path);
    file(&path, &events(false), Some(40_400_000));
    let mut output = events(true);
    let tool = fake_mkvmerge(dir.path());
    let f = finding(&path, 40_000_000);
    let check =
        || job(&path, &[&f], &Mode::Check { full: false }, tool.as_os_str()).run(&mut Vec::new());
    file(&out, &output, None);
    assert!(check().is_ok());
    output[0].duration = None;
    file(&out, &output, Some(40_400_000));
    assert!(matches!(check(), Err(why) if why.contains("scope")));
    output[0].duration = Some(40);
    output.push(Subtitle {
        number: 1,
        start: 1900,
        duration: Some(100),
        text: b"Uncued extra.",
        flags: 0,
        cued: false,
    });
    file(&out, &output, None);
    let (r, layout) = mkv::open(&out).unwrap();
    let ordinary = blocks::read_tracks(&r, &layout, &[1], false).unwrap();
    assert_eq!(ordinary[0].path, blocks::ReadPath::Cues);
    assert_eq!(ordinary[0].blocks.len(), 3);
    assert!(matches!(check(), Err(why) if why.contains("scope")));

    fs::rename(out, dir.path().join("output-fixture.mkv")).unwrap();
    let before = fs::read(&path).unwrap();
    let apply = job(
        &path,
        &[&f],
        &Mode::Apply {
            backup: true,
            full: false,
        },
        tool.as_os_str(),
    )
    .run(&mut Vec::new());
    assert!(matches!(apply, Err(why) if why.contains("scope")));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(!backup_path(&path).exists());
}

const STATE_TEST_ASS_HEADER: &[u8] = b"[Script Info]\nScriptType: v4.00+\n\
    [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n";
const GUARDED_ASS_ROWS: [&str; 3] = [
    "0,D,,0,0,0,,Prefix.",
    "0,D,,0,0,0,,Middle.",
    "0,D,,0,0,0,,Suffix.",
];

fn exact_ass_track(number: u64) -> Vec<u8> {
    track_with_private(
        number,
        mkv::TRACK_TYPE_SUBTITLE,
        b"S_TEXT/ASS",
        None,
        Some(STATE_TEST_ASS_HEADER),
    )
}

fn exact_ass_track_with_children(number: u64, children: &[Vec<u8>]) -> Vec<u8> {
    let track = exact_ass_track(number);
    let header = crate::ebml::parse_header(&track, 0).unwrap();
    let body = track[usize::try_from(header.data_start).unwrap()..].to_vec();
    element(mkv::TRACK_ENTRY, &[body, children.concat()].concat())
}

#[test]
fn exact_ass_refuses_conflicting_defaults_when_the_original_packet_depends_on_them() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let track = exact_ass_track_with_children(
        1,
        &[
            uint(mkv::DEFAULT_DURATION, 40_000_000),
            uint(mkv::DEFAULT_DURATION, 41_000_000),
        ],
    );
    for duration in [Some(41), None] {
        let rows = [Subtitle {
            number: 1,
            start: 252,
            duration,
            text: b"0,0,D,,0,0,0,,Marker.",
            flags: 0,
            cued: true,
        }];
        write_fixture(
            &path,
            &rows,
            1_000_000,
            0,
            std::slice::from_ref(&track),
            false,
        );
        for guards in [BTreeSet::new(), [0].into()] {
            let ids = [0].into();
            let (source, headers) = Source::open(&path, None, &ids, &guards).unwrap();
            assert_eq!(source.layout.tracks[0].default_duration, Some(41_000_000));
            let chosen = chosen(&source.layout, &source.refused, headers, &ids).unwrap();
            let view = source.view(chosen[0].0, &chosen[0].1);
            // The edit makes the duration explicit; the original still depends on its default.
            let moved = [(0, (252, Some(41)))].into();
            for result in [
                exact::writable(&view, &BTreeMap::new(), source.writable),
                exact::writable_guarded(&view, &moved, source.writable),
            ] {
                if duration.is_some() {
                    assert_eq!(result, Ok(Output::Mks));
                } else {
                    assert!(
                        matches!(result, Err(why) if why.to_string().contains("ambiguous DefaultDuration")),
                        "{result:?}"
                    );
                }
            }
            let plain = [(0, (250, Some(40)))].into();
            assert_eq!(
                exact::writable(&view, &plain, source.writable),
                Ok(Output::Text(exact::Early::NONE))
            );
        }
    }
}

#[test]
fn exact_ass_refuses_unsupported_track_timing_on_guarded_and_independent_sources() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let mut rows = [Subtitle {
        number: 1,
        start: 252,
        duration: Some(41),
        text: b"0,0,D,,0,0,0,,Marker.",
        flags: 0,
        cued: true,
    }];
    let scale = |bytes: &[u8]| element(0x0023_314F, bytes);
    let neutral_scale = scale(&1.0_f32.to_be_bytes());
    for (children, why) in [
        (
            vec![neutral_scale.clone(), uint(0x56AA, 0), uint(0x537F, 0)],
            None,
        ),
        (
            vec![scale(&0.5_f64.to_be_bytes())],
            Some("TrackTimestampScale"),
        ),
        (
            vec![scale(&f32::NAN.to_be_bytes())],
            Some("TrackTimestampScale"),
        ),
        (vec![scale(&[0, 0, 0])], Some("TrackTimestampScale")),
        (
            vec![neutral_scale.clone(), neutral_scale],
            Some("TrackTimestampScale"),
        ),
        (vec![element(0x56AA, &[])], None),
        (vec![uint(0x56AA, 1)], Some("CodecDelay")),
        (vec![element(0x56AA, &[0; 9])], Some("CodecDelay")),
        (vec![uint(0x56AA, 0), uint(0x56AA, 0)], Some("CodecDelay")),
        (
            vec![element(0x56AA, &[]), uint(0x56AA, 1)],
            Some("CodecDelay"),
        ),
        (vec![element(0x537F, &[0xff])], Some("TrackOffset")),
    ] {
        let tracks = [exact_ass_track_with_children(1, &children)];
        for duration in [41, 40] {
            rows[0].duration = Some(duration);
            write_fixture(&path, &rows, 1_000_000, 0, &tracks, false);
            for guards in [BTreeSet::new(), [0].into()] {
                let ids = [0].into();
                let (source, headers) = Source::open(&path, None, &ids, &guards).unwrap();
                let chosen = chosen(&source.layout, &source.refused, headers, &ids).unwrap();
                let view = source.view(chosen[0].0, &chosen[0].1);
                let result = exact::writable(&view, &BTreeMap::new(), source.writable);
                match (duration, why) {
                    (40, _) => assert_eq!(result, Ok(Output::Text(exact::Early { ms: 2 }))),
                    (_, Some(name)) => {
                        assert!(
                            matches!(result, Err(why) if why.to_string().contains(name)),
                            "{name}: {result:?}"
                        );
                    }
                    (_, None) => assert_eq!(result, Ok(Output::Mks)),
                }
            }
        }
    }
}

#[test]
fn an_unsupported_ass_modifier_is_refused_before_the_independent_packet_proof() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let rows = [Subtitle {
        number: 1,
        start: 252,
        duration: Some(41),
        text: b"0,0,D,,0,0,0,,Marker.",
        flags: 0,
        cued: true,
    }];
    write_fixture_with_extras(
        &path,
        &rows,
        1_000_000,
        0,
        &[exact_ass_track_with_children(1, &[uint(0x56AA, 1)])],
        false,
        FixtureExtras {
            block_child: Some((1, &uint(mkv::BLOCK_DURATION, 41))),
            ..FixtureExtras::default()
        },
    );
    let ids = [0].into();
    let (source, headers) = Source::open(&path, None, &ids, &BTreeSet::new()).unwrap();
    assert!(
        blocks::read_exact_ass(&source.r, &source.layout, 1)
            .unwrap_err()
            .to_string()
            .contains("multiple durations")
    );
    let chosen = chosen(&source.layout, &source.refused, headers, &ids).unwrap();
    let view = source.view(chosen[0].0, &chosen[0].1);
    assert_eq!(view.writable, Ok(Output::Mks));
    let result = exact::prove_output(&view, Output::Mks);
    assert!(
        matches!(result, Err(why) if why.to_string().contains("CodecDelay")),
        "{result:?}"
    );
}

#[test]
fn exact_ass_caches_the_ambiguous_default_verdict() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let rows = [Subtitle {
        number: 1,
        start: 252,
        duration: Some(41),
        text: b"0,0,D,,0,0,0,,Marker.",
        flags: 0,
        cued: true,
    }];
    let tracks = [exact_ass_track_with_children(
        1,
        &[
            uint(mkv::DEFAULT_DURATION, 40_000_000),
            uint(mkv::DEFAULT_DURATION, 41_000_000),
        ],
    )];
    write_fixture(&path, &rows, 1_000_000, 0, &tracks, false);
    for guarded in [BTreeSet::new(), [0].into()] {
        let before = exact::DEFAULT_SCANS.get();
        let ids = [0].into();
        let (source, headers) = Source::open(&path, None, &ids, &guarded).unwrap();
        let chosen = chosen(&source.layout, &source.refused, headers, &ids).unwrap();
        let view = source.view(chosen[0].0, &chosen[0].1);
        assert_eq!(view.writable, Ok(Output::Mks));
        for _ in 0..3 {
            assert_eq!(exact::prove_output(&view, Output::Mks), Ok(Output::Mks));
        }
        assert_eq!(exact::DEFAULT_SCANS.get() - before, 1, "guards {guarded:?}");
    }
}

#[test]
fn exact_ass_refuses_invisible_blocks_and_simple_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let tracks = [exact_ass_track_with_children(
        1,
        &[uint(mkv::DEFAULT_DURATION, 41_000_000)],
    )];
    for duration in [Some(41), None, Some(0)] {
        for flags in [0, 0x08] {
            let rows = [
                Subtitle {
                    number: 1,
                    start: 252,
                    duration,
                    text: b"0,0,D,,0,0,0,,Marker.",
                    flags,
                    cued: true,
                },
                Subtitle {
                    number: 1,
                    start: 460,
                    duration: Some(200),
                    text: b"1,0,D,,0,0,0,,Text.",
                    flags: 0,
                    cued: true,
                },
            ];
            write_fixture(&path, &rows, 1_000_000, 0, &tracks, false);
            for guarded in [BTreeSet::new(), [0].into()] {
                let ids = [0].into();
                let (source, headers) = Source::open(&path, None, &ids, &guarded).unwrap();
                let chosen = chosen(&source.layout, &source.refused, headers, &ids).unwrap();
                let view = source.view(chosen[0].0, &chosen[0].1);
                let result = exact::writable(&view, &BTreeMap::new(), source.writable);
                if flags == 0 {
                    assert_eq!(result, Ok(Output::Mks));
                } else {
                    assert!(
                        matches!(result, Err(why) if why.to_string().contains("Invisible")),
                        "{guarded:?}, {duration:?}: {result:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn exact_ass_refuses_conflicting_or_malformed_segment_scales() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let rows = [Subtitle {
        number: 1,
        start: 252,
        duration: Some(41),
        text: b"0,0,D,,0,0,0,,Marker.",
        flags: 0,
        cued: true,
    }];
    for (extra, trailing, allowed) in [
        (uint(mkv::TIMESTAMP_SCALE, 500_000), false, false),
        (element(mkv::TIMESTAMP_SCALE, &[0; 9]), false, false),
        (uint(mkv::TIMESTAMP_SCALE, 0), false, false),
        (uint(mkv::TIMESTAMP_SCALE, 1_000_000), false, true),
        (uint(mkv::TIMESTAMP_SCALE, 500_000), true, false),
    ] {
        write_fixture_with_extras(
            &path,
            &rows,
            1_000_000,
            0,
            &[exact_ass_track(1)],
            false,
            FixtureExtras {
                info_child: (!trailing).then_some(extra.as_slice()),
                trailing_info: trailing.then_some(extra.as_slice()),
                ..FixtureExtras::default()
            },
        );
        for guarded in [BTreeSet::new(), [0].into()] {
            let ids = [0].into();
            let (source, headers) = Source::open(&path, None, &ids, &guarded).unwrap();
            assert_eq!(source.layout.timestamp_scale, 1_000_000);
            let chosen = chosen(&source.layout, &source.refused, headers, &ids).unwrap();
            let view = source.view(chosen[0].0, &chosen[0].1);
            assert_eq!(
                exact::writable(&view, &[(0, (250, Some(40)))].into(), source.writable),
                Ok(Output::Text(exact::Early::NONE))
            );
            let result = exact::writable(&view, &BTreeMap::new(), source.writable);
            if allowed {
                assert_eq!(result, Ok(Output::Mks));
            } else {
                assert!(
                    matches!(result, Err(why) if why.to_string().contains("TimestampScale")),
                    "{result:?}"
                );
            }
        }
    }
}

#[test]
fn a_retime_of_mixed_ass_to_text_skips_the_strict_source_walk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let rows = [Subtitle {
        number: 1,
        start: 252,
        duration: Some(41),
        text: b"0,0,D,,0,0,0,,Marker.",
        flags: 0,
        cued: true,
    }];
    write_fixture(&path, &rows, 1_000_000, 0, &[exact_ass_track(1)], false);
    let ids = [0].into();
    let (source, headers) = Source::open(&path, None, &ids, &BTreeSet::new()).unwrap();
    let chosen = chosen(&source.layout, &source.refused, headers, &ids).unwrap();
    let mut views = source.views(&chosen);
    assert_eq!(views[0].writable, Ok(Output::Mks));
    let moved = retime::Plan {
        outcome: Outcome::NotFound,
        times: [(0, vec![(0, 250, Some(40))])].into(),
        applied_maps: BTreeMap::new(),
    };
    select_retime_outputs(&mut views, &moved, source.writable).unwrap();
    assert_eq!(views[0].writable, Ok(Output::Text(exact::Early::NONE)));
    assert!(source.exact_proofs[&0].get().is_none());
}

fn codec_state() -> Vec<u8> {
    element(mkv::CODEC_STATE, b"[Script Info]\nTitle: Changed in stream")
}

#[test]
fn ass_plans_from_trusted_cues_but_proves_the_complete_exact_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let tracks = [exact_ass_track(1)];
    let ids = [0].into();
    for start in [250, 252] {
        let rows = [
            Subtitle {
                number: 1,
                start,
                duration: Some(if start == 250 { 40 } else { 41 }),
                text: b"0,0,D,,0,0,0,,Marker.",
                flags: 0,
                cued: true,
            },
            Subtitle {
                number: 1,
                start: 460,
                duration: Some(40),
                text: b"1,0,D,,0,0,0,,Unindexed event.",
                flags: 0,
                cued: false,
            },
        ];
        write_fixture(&path, &rows, 1_000_000, 0, &tracks, false);
        let (source, headers) = Source::open(&path, None, &ids, &BTreeSet::new()).unwrap();
        // The synthetic statistics agree with the Cues but omit the second packet.
        assert_eq!(source.layout.frame_counts.get(&1), Some(&1));
        assert_eq!(source.read[&0].len(), 1);
        let chosen = chosen(&source.layout, &source.refused, headers, &ids).unwrap();
        let view = source.view(chosen[0].0, &chosen[0].1);
        if start == 250 {
            assert_eq!(view.writable, Ok(Output::Text(exact::Early::NONE)));
            assert!(source.exact_proofs[&0].get().is_none());
        } else {
            let result = view
                .writable
                .and_then(|output| exact::prove_output(&view, output));
            assert!(
                matches!(result, Err(why) if why.to_string().contains("packets differ from the planning read"))
            );
        }
    }
}

#[test]
fn exact_ass_source_refuses_codec_state_only_on_the_track_being_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let tracks = [exact_ass_track(1), exact_ass_track(3)];
    let cue = Subtitle {
        number: 1,
        start: 252,
        duration: Some(41),
        text: b"0,0,D,,0,0,0,,Marker.",
        flags: 0,
        cued: true,
    };
    let rows = [Subtitle { number: 3, ..cue }, cue];
    let typo = Finding {
        style: "D".into(),
        original: "Marker.".into(),
        occurrences: vec![crate::text::Occurrence {
            track: 0,
            start_ms: 252,
            end_ms: 293,
        }],
        timing: None,
        ..finding(&path, 41_000_000)
    };
    let fixes = [Fix {
        finding: &typo,
        text: "A marker.".into(),
        layout: None,
    }];
    for guarded in [BTreeSet::new(), [0].into()] {
        for state_track in [3, 1] {
            write_fixture_with_extras(
                &path,
                &rows,
                1_000_000,
                0,
                &tracks,
                false,
                FixtureExtras {
                    block_child: Some((state_track, &codec_state())),
                    ..FixtureExtras::default()
                },
            );
            let ids = [0].into();
            let (source, headers) = Source::open(&path, None, &ids, &guarded).unwrap();
            let chosen = chosen(&source.layout, &source.refused, headers, &ids).unwrap();
            let views = source.views(&chosen);
            assert_eq!(views[0].writable, Ok(Output::Mks));
            let outcome = patch::plan(&views, &fixes, false).outcomes.pop().unwrap().1;
            if state_track == 1 {
                assert!(
                    matches!(&outcome, Outcome::ByHand(why) if why.contains("CodecState")),
                    "guards {guarded:?}: {outcome:?}"
                );
            } else {
                assert_eq!(outcome, Outcome::Patched);
            }
        }
    }
}

fn mixed_exact_ass_fixture(
    path: &Path,
    moved: bool,
    codec_state_track: u8,
    track_timing: Option<(u64, &[Vec<u8>])>,
    invisible: Option<u8>,
    info_child: Option<&[u8]>,
) {
    let ass = |number| {
        let children = track_timing
            .filter(|(n, _)| *n == number)
            .map_or(&[][..], |(_, children)| children);
        exact_ass_track_with_children(number, children)
    };
    let tracks = [
        ass(1),
        track(2, mkv::TRACK_TYPE_VIDEO, b"V_VP8", Some(40_000_000)),
        ass(3),
    ];
    let payloads: Vec<_> = GUARDED_ASS_ROWS
        .iter()
        .enumerate()
        .map(|(i, raw)| format!("{i},{raw}"))
        .collect();
    let mut rows = events(moved);
    rows[0].duration = Some(41);
    for (row, text) in rows.iter_mut().zip(&payloads) {
        row.text = text.as_bytes();
    }
    rows.extend([
        Subtitle {
            number: 2,
            start: 0,
            duration: Some(40),
            text: b"Invented video frame.",
            flags: 0,
            cued: false,
        },
        Subtitle {
            number: 3,
            start: 252,
            duration: Some(41),
            text: if moved {
                b"0,0,D,,0,0,0,,The marker."
            } else {
                b"0,0,D,,0,0,0,,Teh marker."
            },
            flags: 0,
            cued: false,
        },
    ]);
    for row in &mut rows {
        if Some(row.number) == invisible {
            row.flags |= 0x08;
        }
    }
    write_fixture_with_extras(
        path,
        &rows,
        1_000_000,
        0,
        &tracks,
        false,
        FixtureExtras {
            block_child: Some((codec_state_track, &codec_state())),
            info_child,
            ..FixtureExtras::default()
        },
    );
}

#[test]
fn exact_ass_check_rejects_playback_changes_on_guarded_and_independent_replacements() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let out = remux_path(&path);
    let mut timing = finding(&path, 41_000_000);
    let fix = timing.timing.as_mut().unwrap();
    let scope = fix.scope.as_mut().unwrap();
    for (row, raw) in scope.events.iter_mut().zip(GUARDED_ASS_ROWS) {
        row.raw = raw.into();
    }
    let middle = &mut fix.stretches[1];
    for anchor in [&mut middle.first, &mut middle.last] {
        anchor.as_mut().unwrap().raw = GUARDED_ASS_ROWS[1].into();
    }
    mixed_exact_ass_fixture(&path, false, 2, None, None, None);
    let typo = Finding {
        id: 8,
        style: "D".into(),
        source: "llm".into(),
        original: "Teh marker.".into(),
        suggestion: "The marker.".into(),
        occurrences: vec![crate::text::Occurrence {
            track: 2,
            start_ms: 252,
            end_ms: 293,
        }],
        timing: None,
        ..timing.clone()
    };
    let fixes = [Fix {
        finding: &typo,
        text: typo.suggestion.clone(),
        layout: None,
    }];
    let selected = [&timing];
    let tool = fake_mkvmerge(dir.path());
    let check = Job {
        fixes: &fixes,
        ..job(
            &path,
            &selected,
            &Mode::Check { full: false },
            tool.as_os_str(),
        )
    };
    let neutral_delay = [element(0x56AA, &[])];
    mixed_exact_ass_fixture(&out, true, 2, Some((3, &neutral_delay)), Some(2), None);
    let mut report = Vec::new();
    check.run(&mut report).unwrap();
    let report = String::from_utf8(report).unwrap();
    assert!(report.contains("track 0: writing exact .mks"), "{report}");
    assert!(report.contains("track 2: writing exact .mks"), "{report}");
    for (state_track, id) in [(1, 0), (3, 2)] {
        mixed_exact_ass_fixture(&out, true, state_track, None, None, None);
        let result = check.run(&mut Vec::new());
        assert!(
            matches!(&result, Err(why) if why.contains(&format!("track {id}")) && why.contains("CodecState")),
            "track {id} was not rejected for CodecState"
        );
        let timing = [uint(0x56AA, 1)];
        mixed_exact_ass_fixture(
            &out,
            true,
            2,
            Some((u64::from(state_track), &timing)),
            None,
            None,
        );
        let result = check.run(&mut Vec::new());
        assert!(
            matches!(&result, Err(why) if why.contains(&format!("track {id}")) && why.contains("CodecDelay")),
            "track {id} was not rejected for CodecDelay: {:?}",
            result.err()
        );
        mixed_exact_ass_fixture(&out, true, 2, None, Some(state_track), None);
        let result = check.run(&mut Vec::new());
        assert!(
            matches!(&result, Err(why) if why.contains(&format!("track {id}")) && why.contains("Invisible")),
            "track {id} was not rejected for Invisible: {:?}",
            result.err()
        );
    }
    let extra = uint(mkv::TIMESTAMP_SCALE, 500_000);
    mixed_exact_ass_fixture(&out, true, 2, None, None, Some(&extra));
    let result = check.run(&mut Vec::new());
    assert!(
        matches!(&result, Err(why) if why.contains("TimestampScale")),
        "{:?}",
        result.err()
    );
}

#[test]
fn missing_subtitle_stats_force_a_walk_of_an_indexed_peer_before_check() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let out = remux_path(&path);
    let mut rows = sibling_rows(false);
    rows.push(Subtitle {
        number: 1,
        start: 2000,
        duration: Some(100),
        text: b"Indexed peer event.",
        flags: 0,
        cued: true,
    });
    let mut candidate = sibling_rows(true);
    candidate.push(Subtitle { ..rows[3] });
    file(&out, &candidate, None);
    rows.push(Subtitle {
        start: 2200,
        text: b"Unindexed peer event.",
        cued: false,
        ..rows[3]
    });
    file(&path, &rows, None);
    let (r, layout) = mkv::open(&path).unwrap();
    assert_eq!(layout.frame_counts.get(&1), Some(&1));
    assert!(!layout.frame_counts.contains_key(&3));
    let indexed = blocks::read_tracks(&r, &layout, &[1], false).unwrap();
    assert_eq!(indexed[0].path, blocks::ReadPath::Cues);
    assert_eq!(indexed[0].blocks.len(), 1);

    let timing = second_guard(&path);
    let selected = [&timing];
    let tool = fake_mkvmerge(dir.path());
    let check = job(
        &path,
        &selected,
        &Mode::Check { full: false },
        tool.as_os_str(),
    );
    let result = check.run(&mut Vec::new());
    assert!(
        matches!(&result, Err(why) if why.contains("track 0: 1 events, was 2")),
        "{:?}",
        result.err()
    );
    candidate.push(Subtitle { ..rows[4] });
    file(&out, &candidate, None);
    assert!(check.run(&mut Vec::new()).is_ok());

    rows[4].text = b"\xff";
    file(&path, &rows, None);
    let (source, _) = Source::open(&path, None, &[2].into(), &[2].into()).unwrap();
    assert_eq!(
        source.writable,
        Err(exact::Unwritable::NotUtf8 { track: 0 })
    );
}

#[test]
fn missing_subtitle_stats_force_a_walk_when_rereading_a_refused_track() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let mut rows = sibling_rows(false);
    rows.extend([
        Subtitle {
            number: 1,
            start: 2000,
            cued: true,
            ..rows[0]
        },
        Subtitle {
            number: 1,
            start: 2200,
            cued: false,
            ..rows[0]
        },
    ]);
    let duplicate_duration = uint(mkv::BLOCK_DURATION, 40);
    write_fixture_with_extras(
        &path,
        &rows,
        1_000_000,
        0,
        &two_guard_tracks(),
        false,
        FixtureExtras {
            block_child: Some((1, &duplicate_duration)),
            ..FixtureExtras::default()
        },
    );
    let (source, _) = Source::open(&path, None, &[0, 2].into(), &[0].into()).unwrap();
    assert_eq!(source.refused, [0].into());
    let fallback = source.read_refused().unwrap();
    assert_eq!(
        fallback[&0].iter().map(|b| b.timestamp).collect::<Vec<_>>(),
        [2000, 2200]
    );
}

#[test]
fn guarded_review_checks_the_remux_grid_before_swap_or_mark() {
    check_remux_grid(false);
}

#[test]
fn guarded_review_checks_the_remux_grid_when_patching_already_shifted_text() {
    check_remux_grid(true);
}

fn accept(path: &Path, timing: Finding, typo: Option<Finding>) -> (Store, store::ScanRow, Run) {
    accept_many(path, vec![timing], typo)
}

fn accept_many(
    path: &Path,
    timing: Vec<Finding>,
    typo: Option<Finding>,
) -> (Store, store::ScanRow, Run) {
    let mut store = Store::open_at(&path.with_extension("db")).unwrap();
    let langs = vec!["eng".into()];
    let scan = store
        .begin_scan(
            &store::RunHeader {
                started: Timestamp::now(),
                backend: "test".into(),
                command: vec![],
                prompt_version: 1,
                version: "0".into(),
                langs: langs.clone(),
                asr_backend: None,
            },
            &[path.to_owned()],
        )
        .unwrap();
    let (size, mtime) = file_stamp(path).unwrap();
    let attempt = store::Attempt {
        scan: scan.id,
        path: path.to_str().unwrap(),
        size,
        mtime,
        tracks: &[],
        truncated: None,
        at: Timestamp::now(),
    };
    let mut made = vec![store::Made {
        with: store::CheckedWith::timing(&langs, 1),
        lines: 3,
        findings: timing,
    }];
    if let Some(typo) = typo {
        made.push(store::Made {
            with: store::CheckedWith::new("test", &langs, 1),
            lines: 3,
            findings: vec![typo],
        });
    }
    let saved = store.save(&attempt, made).unwrap();
    store
        .decide(
            &saved
                .findings
                .iter()
                .map(|f| store::Decision {
                    finding: f.id,
                    state: store::State::Accepted,
                    edited: None,
                    layout: None,
                    at: Timestamp::now(),
                    retime_skipped: Vec::new(),
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
    let accepted = store.run_view(&scan).unwrap();
    (store, scan, accepted)
}

fn near_grid_findings(path: &Path, prefix_end: i64) -> (Finding, Finding) {
    let mut timing = finding(path, 40_000_000);
    let fix = timing.timing.as_mut().unwrap();
    let anchor = store::LineRef {
        raw: "Middle.".into(),
        start_ms: 480,
        end_ms: 640,
    };
    fix.stretches[1].from_ms = Some(480);
    fix.stretches[1].first = Some(anchor.clone());
    fix.stretches[1].last = Some(anchor);
    fix.stretches[2].from_ms = Some(800);
    let rows = &mut fix.scope.as_mut().unwrap().events;
    rows[0].before_ns = (300_000_000, prefix_end * 1_000_000);
    rows[1].before_ns = (480_000_000, 640_000_000);
    rows[1].after_ns = Some((400_000_000, 560_000_000));
    rows[2].before_ns = (800_000_000, 1_000_000_000);
    let typo = Finding {
        id: 8,
        timing: None,
        original: "Middle.".into(),
        suggestion: "Edited.".into(),
        source: "llm".into(),
        occurrences: vec![crate::text::Occurrence {
            track: 0,
            start_ms: 480,
            end_ms: 640,
        }],
        ..timing.clone()
    };
    (timing, typo)
}

fn near_grid_file(path: &Path, prefix_end: i64, moved: bool, fine: bool, edited: bool) {
    // Frame 399.6 ms leaves a gap in the source; rounded to 400 ms it can close it.
    let (ticks, scale, cue) = if fine {
        (10, 100_000, 396)
    } else {
        (1, 1_000_000, 40)
    };
    let mut rows = events(moved);
    rows[0].start = 300 * ticks;
    rows[0].duration = Some(u64::try_from(prefix_end - 300).unwrap() * ticks);
    rows[1].start = if moved { 400 } else { 480 } * ticks;
    rows[1].duration = Some(160 * ticks);
    rows[2].start = 800 * ticks;
    rows[2].duration = Some(200 * ticks);
    if edited {
        rows[1].text = b"Edited.";
    }
    file_with_video(path, &rows, None, scale, cue, b"S_TEXT/UTF8");
}

fn check_remux_grid(already: bool) {
    for prefix_end in [360, 390] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("original.mkv");
        let tool = fake_mkvmerge(dir.path());
        let (timing, typo) = near_grid_findings(&path, prefix_end);
        near_grid_file(&path, prefix_end, already, true, false);
        let text = already.then_some(Fix {
            finding: &typo,
            text: "Edited.".into(),
            layout: None,
        });
        let fixes = text.as_slice();
        let selected = [&timing];
        let mode = Mode::Check { full: false };
        let check = Job {
            fixes,
            ..job(&path, &selected, &mode, tool.as_os_str())
        };
        let out = remux_path(&path);
        near_grid_file(&out, prefix_end, true, true, already);
        let fine = check.run(&mut Vec::new()).unwrap();
        if already {
            assert_eq!(
                fine.outcomes,
                [
                    (typo.id, Outcome::Patched),
                    (timing.id, Outcome::AlreadyApplied)
                ]
            );
        } else {
            assert!(matches!(
                fine.outcomes.as_slice(),
                [(_, Outcome::Shifted { events: 1, .. })]
            ));
        }
        near_grid_file(&out, prefix_end, true, false, already);
        let result = check.run(&mut Vec::new());

        fs::rename(out, dir.path().join("output-fixture.mkv")).unwrap();
        let before = fs::read(&path).unwrap();
        let (mut store, scan, accepted) = accept(&path, timing, already.then_some(typo));
        let reports = std::cell::RefCell::new(Vec::new());
        let mut report = Vec::new();
        let summary = run(
            &accepted,
            &mut store,
            dir.path(),
            &Mode::Apply {
                backup: true,
                full: false,
            },
            false,
            tool.as_os_str(),
            &mut report,
            &|e| reports.borrow_mut().push(e),
        )
        .unwrap();
        if prefix_end == 390 {
            assert!(
                matches!(&result, Err(why) if why.contains("grid")),
                "already={already}: {:?}",
                result.err()
            );
            assert_eq!(summary.failed, 1, "{}", String::from_utf8_lossy(&report));
            assert!(
                !reports
                    .borrow()
                    .iter()
                    .any(|e| matches!(e, Event::Done { .. } | Event::Stage(_, Stage::Swap)))
            );
            assert!(store.run_view(&scan).unwrap().applied.is_empty());
            assert_eq!(fs::read(&path).unwrap(), before);
            assert!(!backup_path(&path).exists());
        } else {
            assert!(result.is_ok(), "{:?}", result.err());
            assert_eq!(summary.remuxed, 1, "{}", String::from_utf8_lossy(&report));
            assert_eq!(
                store.run_view(&scan).unwrap().applied.len(),
                1 + usize::from(already)
            );
        }
    }
}

#[test]
fn guarded_review_preserves_relative_ass_read_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let tool = fake_mkvmerge(dir.path());
    let mut timing = finding(&path, 40_000_000);
    let fix = timing.timing.as_mut().unwrap();
    let raw = [
        "0,D,,0,0,0,,Prefix.",
        "0,D,,0,0,0,,Middle.",
        "0,D,,0,0,0,,Suffix.",
        "0,D,,0,0,0,,Overlap.",
    ];
    let rows = &mut fix.scope.as_mut().unwrap().events;
    for (row, raw) in rows.iter_mut().zip(raw) {
        row.raw = raw.into();
    }
    rows.push(store::ScopeEvent {
        raw: raw[3].into(),
        ..rows[1].clone()
    });
    let middle = &mut fix.stretches[1];
    for anchor in [&mut middle.first, &mut middle.last] {
        anchor.as_mut().unwrap().raw = raw[1].into();
    }
    let out = remux_path(&path);
    let write = |path: &Path, moved: bool, order: [i64; 4]| {
        let mut entries = events(moved);
        entries.push(Subtitle { ..entries[1] });
        let payloads: Vec<_> = order
            .into_iter()
            .zip(raw)
            .map(|(n, s)| format!("{n},{s}"))
            .collect();
        for (entry, payload) in entries.iter_mut().zip(&payloads) {
            entry.text = payload.as_bytes();
        }
        file_with_video(path, &entries, None, 1_000_000, 0, b"S_TEXT/ASS");
    };
    write(&path, false, [10, 20, 40, 30]);
    let selected = [&timing];
    let check = || {
        job(
            &path,
            &selected,
            &Mode::Check { full: false },
            tool.as_os_str(),
        )
        .run(&mut Vec::new())
    };
    write(&out, true, [0, 1, 3, 2]);
    assert!(check().is_ok());
    write(&out, true, [0, 2, 3, 1]);
    assert!(matches!(check(), Err(why) if why.contains("ReadOrder")));
    write(&path, true, [0, 1, 3, 2]);
    let retry = job(&path, &selected, &Mode::DryRun, tool.as_os_str())
        .run(&mut Vec::new())
        .unwrap();
    assert_eq!(retry.outcomes, [(timing.id, Outcome::AlreadyApplied)]);
}

#[test]
fn guarded_review_budget_refusal_does_not_fall_back_to_ordinary_reads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let oversized = vec![b'x'; (4 << 20) + 1];
    let mut original = events(false);
    original.push(Subtitle {
        number: 1,
        start: 1900,
        duration: Some(100),
        text: &oversized,
        flags: 0,
        cued: false,
    });
    original.push(Subtitle {
        number: 1,
        start: 2000,
        duration: None,
        text: b"Laced",
        flags: 2,
        cued: false,
    });
    file(&path, &original, None);
    let (r, mut layout) = mkv::open(&path).unwrap();
    assert!(
        blocks::read_complete_subtitles(&r, &layout, &[1])
            .unwrap_err()
            .to_string()
            .contains("subtitle bytes")
    );
    // Without statistics the ordinary, unbounded walk would also reach the later laced block.
    layout.frame_counts.clear();
    assert!(blocks::read_tracks(&r, &layout, &[1], true).is_err());
    let at = layout.tags_at.unwrap();
    let mut bytes = fs::read(&path).unwrap();
    bytes[usize::try_from(at).unwrap()..][..4].copy_from_slice(&0x1ABC_DEF0_u32.to_be_bytes());
    fs::write(&path, bytes).unwrap();
    let f = finding(&path, 40_000_000);
    let done = job(&path, &[&f], &Mode::DryRun, OsStr::new("unused")).run(&mut Vec::new());
    assert!(
        matches!(done, Ok(done) if done.outcomes == [(f.id, Outcome::ByHand(shift::RECHECK.into()))])
    );
}

#[test]
fn guarded_review_round_two_budget_refusal_skips_an_untouched_uncued_sibling() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let oversized = vec![b'x'; (4 << 20) + 1];
    let mut original = events(false);
    original.extend([
        Subtitle {
            number: 1,
            start: 1900,
            duration: Some(100),
            text: &oversized,
            flags: 0,
            cued: false,
        },
        Subtitle {
            number: 3,
            start: 2000,
            duration: None,
            text: b"Laced sibling",
            flags: 2,
            cued: false,
        },
    ]);
    file(&path, &original, None);
    let (r, layout) = mkv::open(&path).unwrap();
    assert!(!layout.frame_counts.contains_key(&3));
    assert!(!layout.cues.iter().any(|c| c.track == 3));
    assert!(
        blocks::read_complete_subtitles(&r, &layout, &[1])
            .unwrap_err()
            .to_string()
            .contains("subtitle bytes")
    );
    assert!(
        blocks::read_tracks(&r, &layout, &[3], false)
            .unwrap_err()
            .to_string()
            .contains("laced")
    );

    let f = finding(&path, 40_000_000);
    let mode = Mode::Apply {
        backup: true,
        full: false,
    };
    let done = job(&path, &[&f], &mode, OsStr::new("unused"))
        .run(&mut Vec::new())
        .unwrap_or_else(|why| panic!("{why}"));
    assert_eq!(
        done.outcomes,
        [(f.id, Outcome::ByHand(shift::RECHECK.into()))]
    );
    assert!(!done.remuxed);
    assert_eq!(done.stamps, None);
}

#[test]
fn guarded_review_round_two_unknown_held_duration_allows_an_independent_swap() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let mut original = events(false);
    original[0].duration = None;
    original.push(Subtitle {
        number: 3,
        start: 2200,
        duration: Some(200),
        text: b"Teh sibling.",
        flags: 0,
        cued: false,
    });
    file(&path, &original, None);
    original[3].text = b"The sibling.";
    let output = dir.path().join("output-fixture.mkv");
    file(&output, &original, None);
    let tool = fake_mkvmerge(dir.path());
    let timing = finding(&path, 40_000_000);
    let typo = |id, track, start, end, original: &str| Finding {
        id,
        original: original.into(),
        source: "llm".into(),
        timing: None,
        occurrences: vec![crate::text::Occurrence {
            track,
            start_ms: start,
            end_ms: end,
        }],
        ..timing.clone()
    };
    let held = typo(8, 0, 400, 400, "Prefix.");
    let sibling = typo(9, 2, 2200, 2400, "Teh sibling.");
    let fixes = [
        Fix {
            finding: &held,
            text: "Changed prefix.".into(),
            layout: None,
        },
        Fix {
            finding: &sibling,
            text: "The sibling.".into(),
            layout: None,
        },
    ];
    let selected = [&timing];
    let mode = Mode::Apply {
        backup: true,
        full: false,
    };
    let apply = Job {
        fixes: &fixes,
        ..job(&path, &selected, &mode, tool.as_os_str())
    };
    let done = apply
        .run(&mut Vec::new())
        .unwrap_or_else(|why| panic!("{why}"));
    assert_eq!(
        done.outcomes,
        [
            (held.id, Outcome::ByHand(shift::RECHECK.into())),
            (sibling.id, Outcome::Patched),
            (timing.id, Outcome::ByHand(shift::RECHECK.into())),
        ]
    );
    assert!(done.remuxed);
    assert!(done.stamps.is_some());
    assert_eq!(fs::read(&path).unwrap(), fs::read(&output).unwrap());
}

#[test]
fn review_refused_timing_keeps_ordinary_export_and_probe_behavior() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let mut rows = events(false);
    rows[0].duration = None;
    rows.extend(sibling_rows(false));
    file(&path, &rows, None);
    rows[3].text = b"Edited prefix.";
    file(&dir.path().join("output-fixture.mkv"), &rows, None);
    let tool = fake_mkvmerge(dir.path());
    let timing = finding(&path, 40_000_000);
    let typo = Finding {
        id: 2,
        source: "llm".into(),
        original: "Prefix.".into(),
        suggestion: "Edited prefix.".into(),
        occurrences: vec![crate::text::Occurrence {
            track: 2,
            start_ms: 400,
            end_ms: 440,
        }],
        timing: None,
        ..timing.clone()
    };
    let fixes = [Fix {
        finding: &typo,
        text: typo.suggestion.clone(),
        layout: None,
    }];
    let selected = [&timing];
    let modes = [
        Mode::TracksOnly(dir.path().into()),
        Mode::Apply {
            backup: true,
            full: false,
        },
    ];
    let export = dir.path().join("synthetic.track2.srt");
    fs::write(&export, b"stale ordinary export").unwrap();
    let mut probe = remux_path(&path).into_os_string();
    probe.push(".link");
    let probe = PathBuf::from(probe);
    fs::write(&probe, b"old ordinary backup probe").unwrap();
    let results: Vec<_> = modes
        .iter()
        .map(|mode| {
            Job {
                fixes: &fixes,
                ..job(&path, &selected, mode, tool.as_os_str())
            }
            .run(&mut Vec::new())
        })
        .collect();
    let errors: Vec<_> = results
        .iter()
        .filter_map(|result| result.as_ref().err())
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    assert!(
        fs::read_to_string(export)
            .unwrap()
            .contains("Edited prefix.")
    );
    assert!(!probe.exists());
    assert!(results[1].as_ref().unwrap().remuxed);
}

#[test]
fn guarded_review_checks_time_overflow_before_writability() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    file(&path, &events(false), None);
    let (r, layout) = mkv::open(&path).unwrap();
    let mut read = blocks::read_complete_subtitles(&r, &layout, &[1]).unwrap();
    read[0].blocks[0].duration = Some(u64::MAX);
    // The parser bounds TimestampScale on disk; use the view boundary to exercise the
    // multiplication overflow that a caller-supplied scale can cause.
    let view = track_view(
        &layout.tracks[0],
        b"",
        &read[0].blocks,
        u64::MAX,
        Ok(()),
        true,
        None,
    );
    assert!(matches!(view.timing, patch::Timing::Recheck));

    let mut original = events(false);
    original[0].duration = Some(u64::MAX);
    file(&path, &original, None);
    let f = finding(&path, 40_000_000);
    let done = job(&path, &[&f], &Mode::DryRun, OsStr::new("unused"))
        .run(&mut Vec::new())
        .unwrap();
    assert_eq!(
        done.outcomes,
        [(f.id, Outcome::ByHand(shift::RECHECK.into()))]
    );
}

#[test]
fn guarded_review_refuses_a_replaced_source_before_returning_a_no_swap_mark() {
    struct ReplaceOnWrite<'a> {
        source: &'a Path,
        replacement: Option<PathBuf>,
    }
    impl Write for ReplaceOnWrite<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if let Some(replacement) = self.replacement.take() {
                fs::rename(replacement, self.source)?;
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.mkv");
    let replacement = dir.path().join("replacement.mkv");
    file(&path, &events(true), None);
    fs::write(&replacement, b"different source").unwrap();
    let f = finding(&path, 40_000_000);
    let timing = [&f];
    let apply = job(
        &path,
        &timing,
        &Mode::Apply {
            backup: true,
            full: false,
        },
        OsStr::new("unused"),
    );
    assert_eq!(
        apply.run(&mut Vec::new()).unwrap().outcomes,
        [(f.id, Outcome::AlreadyApplied)]
    );
    let result = apply.run(&mut ReplaceOnWrite {
        source: &path,
        replacement: Some(replacement),
    });
    assert!(matches!(result, Err(why) if why.contains("file changed during apply")));
}

fn sample_paired_ass_retime_finding(path: &Path, middle_raw: &str) -> Finding {
    use crate::asr::place::{PlaceSummary, PlacementClass};
    use crate::store::{PairedCue, PairedRetimeTrack, RetimeCue, RetimeFix, RetimeTrackKind};

    Finding {
        id: 0,
        file: path.to_string_lossy().into_owned(),
        style: String::new(),
        original: "ASR retime".into(),
        suggestion: "retime 1 cues (+ 1 paired track)".into(),
        reason: "100% word match".into(),
        source: "asr".into(),
        occurrences: vec![crate::text::Occurrence {
            track: 0,
            start_ms: 1_000,
            end_ms: 1_160,
        }],
        before: vec![],
        after: vec![],
        timing: None,
        retime: Some(Box::new(RetimeFix {
            track: 0,
            kind: RetimeTrackKind::Ass,
            block_count: 3,
            phase_ms: 0,
            untouched_blocks: 2,
            audio_track: 0,
            audio_name: "English".into(),
            audio_language: "eng".into(),
            lead_ms: 150,
            summary: PlaceSummary {
                total_cues: 1,
                total_words: 3,
                matched_words: 3,
                word_match_pct: 100,
                has_vad: true,
                median_move_ms: 500,
                p90_move_ms: 500,
                max_move_ms: 500,
                vad_confirmed: 1,
                word_only: 0,
                gap_filled: 0,
                shifted: 0,
                sound: 0,
                flagged: 0,
            },
            cues: vec![RetimeCue {
                block: 1,
                style: "Default".into(),
                raw: middle_raw.to_owned(),
                before_ns: (1_000_000_000, 1_160_000_000),
                after_ns: (1_500_000_000, 1_660_000_000),
                old_start_ms: 1_000,
                old_end_ms: 1_160,
                new_start_ms: 1_500,
                new_end_ms: 1_660,
                class: PlacementClass::VadConfirmed,
                flags: vec![],
                move_ms: 500,
                text_preview: String::new(),
            }],
            flagged_order: vec![],
            paired: vec![PairedRetimeTrack {
                track: 2,
                name: "Track 2".into(),
                block_count: 3,
                untouched_blocks: 2,
                cues: vec![PairedCue {
                    block: 1,
                    style: "Default".into(),
                    raw: middle_raw.to_owned(),
                    before_ns: (1_000_000_000, 1_160_000_000),
                    old_start_ms: 1_000,
                    old_end_ms: 1_160,
                    superset_index: 0,
                    exact_time: true,
                }],
            }],
        })),
    }
}

fn write_paired_ass_conflict_mkv(path: &Path) -> [String; 3] {
    let ass_track = |number: u64| {
        master(
            mkv::TRACK_ENTRY,
            &[
                uint(mkv::TRACK_NUMBER, number),
                uint(mkv::TRACK_UID, number),
                uint(mkv::TRACK_TYPE, mkv::TRACK_TYPE_SUBTITLE),
                element(mkv::CODEC_ID, b"S_TEXT/ASS"),
                element(
                    mkv::CODEC_PRIVATE,
                    b"[Script Info]\nPlayResX: 1920\nPlayResY: 1080\n",
                ),
            ],
        )
    };
    let tracks = vec![
        ass_track(1),
        track(2, mkv::TRACK_TYPE_VIDEO, b"V_VP8", Some(40_000_000)),
        ass_track(3),
    ];

    let raw = ["Prefix.", r"{\pos(120,70)}Grape\Nfruit \Nwater", "Suffix."]
        .map(|text| format!("0,Default,,0,0,0,,{text}"));
    let payloads = std::array::from_fn::<_, 3, _>(|i| format!("{i},{}", raw[i]));
    let mut rows = events(false);
    // Middle event is already at its post-retime position (1_500..1_660) on both tracks.
    rows[1].start = 1_500;
    for (row, payload) in rows.iter_mut().zip(&payloads) {
        row.text = payload.as_bytes();
    }
    let mut all_rows = rows;
    let sub_rows: Vec<_> = all_rows
        .iter()
        .map(|row| Subtitle {
            number: 3,
            start: row.start,
            duration: row.duration,
            text: row.text,
            flags: row.flags,
            cued: row.cued,
        })
        .collect();
    all_rows.extend(sub_rows);
    write_fixture(path, &all_rows, 1_000_000, 0, &tracks, false);
    raw
}

#[test]
fn preview_layout_on_paired_subset_sees_conflicting_timing_on_primary() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("paired-conflict.mkv");
    let raw = write_paired_ass_conflict_mkv(&path);

    let retime_finding = sample_paired_ass_retime_finding(&path, &raw[1]);
    let mut timing_on_primary = finding(&path, 40_000_000);
    let fix = timing_on_primary.timing.as_mut().unwrap();
    for (row, raw_line) in fix.scope.as_mut().unwrap().events.iter_mut().zip(&raw) {
        row.raw.clone_from(raw_line);
    }
    let middle = &mut fix.stretches[1];
    let anchor = middle.first.as_mut().unwrap();
    anchor.raw.clone_from(&raw[1]);
    middle.last = Some(anchor.clone());

    let typo_on_paired = Finding {
        id: 0,
        file: path.to_string_lossy().into_owned(),
        style: "Default".into(),
        original: "Grape fruit water".into(),
        suggestion: "Grapefruit".into(),
        reason: "typo".into(),
        source: "llm".into(),
        occurrences: vec![crate::text::Occurrence {
            track: 2,
            start_ms: 1_000,
            end_ms: 1_160,
        }],
        before: vec![],
        after: vec![],
        timing: None,
        retime: None,
    };

    let mut store = Store::open_at(&dir.path().join("subcheck.db")).unwrap();
    let langs = vec!["eng".to_string()];
    let scan = store
        .begin_scan(
            &store::RunHeader {
                started: Timestamp::now(),
                backend: "test".into(),
                command: vec![],
                prompt_version: 1,
                version: "0".into(),
                langs: langs.clone(),
                asr_backend: None,
            },
            std::slice::from_ref(&path),
        )
        .unwrap();
    let (size, mtime) = file_stamp(&path).unwrap();
    let path_str = path.to_string_lossy().into_owned();
    let attempt = store::Attempt {
        scan: scan.id,
        path: &path_str,
        size,
        mtime,
        tracks: &[],
        truncated: None,
        at: Timestamp::now(),
    };
    let saved = store
        .save(
            &attempt,
            vec![store::Made {
                with: store::CheckedWith::new("test", &langs, 1),
                lines: 3,
                findings: vec![retime_finding, timing_on_primary, typo_on_paired],
            }],
        )
        .unwrap();
    let at = Timestamp::now();
    store
        .decide(&[store::Decision {
            finding: saved.findings[0].id,
            state: store::State::Accepted,
            edited: None,
            layout: None,
            retime_skipped: Vec::new(),
            at,
        }])
        .unwrap();
    let run_without_timing = store.run_view(&scan).unwrap();
    let no_conflict = preview_layout(&run_without_timing, &saved.findings[2]).unwrap();
    assert_eq!(no_conflict.result_rows, ["Grape-", "fruit"]);

    // Accepting the conflicting Timing fix on primary track 0 must disable retime_maps
    // for paired subset track 2 during preview_layout, matching apply::plan.
    store
        .decide(&[store::Decision {
            finding: saved.findings[1].id,
            state: store::State::Accepted,
            edited: None,
            layout: None,
            retime_skipped: Vec::new(),
            at,
        }])
        .unwrap();
    let run_with_timing = store.run_view(&scan).unwrap();
    assert!(
        preview_layout(&run_with_timing, &saved.findings[2]).is_err(),
        "preview_layout must see primary track timing conflict"
    );
}
