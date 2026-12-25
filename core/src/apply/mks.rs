//! Exact millisecond ASS packets in a standalone, single-track Matroska input.

use std::{collections::HashSet, fmt};

use super::{exact::MksReason, remux::SCALE, shift};
use crate::{
    blocks::{Block, COMPLETE_SUBTITLE_BLOCKS, COMPLETE_SUBTITLE_BYTES},
    mkv, subs,
};

pub(super) const PAYLOAD_LIMIT: &str = "ASS track exceeds the verification payload limit";

#[cfg(test)]
thread_local! {
    pub(super) static FULL_VALIDATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Invalid {
    pub block: Option<usize>,
    pub reason: MksReason,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(block) = self.block {
            write!(f, "ASS block {block}: ")?;
        }
        write!(f, "{}", self.reason)
    }
}

pub(super) fn validate(
    header: &[u8],
    blocks: &[Block],
    scale: u64,
    default_ns: Option<u64>,
) -> Result<(), Invalid> {
    checked_blocks(header, blocks, scale, default_ns, |_, _, _| {})
}

pub(super) fn encode(
    header: &[u8],
    blocks: &[Block],
    scale: u64,
    default_ns: Option<u64>,
) -> Result<Vec<u8>, String> {
    let mut ebml = Vec::new();
    uint(&mut ebml, 0x4286, 1); // EBMLVersion
    uint(&mut ebml, 0x42F7, 1); // EBMLReadVersion
    uint(&mut ebml, 0x42F2, 4); // EBMLMaxIDLength
    uint(&mut ebml, 0x42F3, 8); // EBMLMaxSizeLength
    element(&mut ebml, 0x4282, b"matroska"); // DocType
    uint(&mut ebml, 0x4287, 4); // DocTypeVersion
    uint(&mut ebml, 0x4285, 2); // DocTypeReadVersion
    let mut out = Vec::new();
    element(&mut out, mkv::EBML, &ebml);

    let mut info = Vec::new();
    uint(&mut info, mkv::TIMESTAMP_SCALE, SCALE);
    element(&mut info, 0x4D80, b"subcheck"); // MuxingApp
    element(&mut info, mkv::WRITING_APP, b"subcheck");
    let mut segment = Vec::new();
    element(&mut segment, mkv::INFO, &info);

    let mut track = Vec::new();
    uint(&mut track, mkv::TRACK_NUMBER, 1);
    uint(&mut track, mkv::TRACK_UID, 1);
    uint(&mut track, mkv::TRACK_TYPE, mkv::TRACK_TYPE_SUBTITLE);
    uint(&mut track, mkv::FLAG_LACING, 0);
    element(&mut track, mkv::CODEC_ID, b"S_TEXT/ASS");
    element(&mut track, mkv::CODEC_PRIVATE, header);
    let mut tracks = Vec::new();
    element(&mut tracks, mkv::TRACK_ENTRY, &track);
    element(&mut segment, mkv::TRACKS, &tracks);

    let mut cluster = Vec::new();
    let mut cluster_start = None;
    checked_blocks(
        header,
        blocks,
        scale,
        default_ns,
        |start, duration, block| {
            if cluster_start != Some(start) {
                if cluster_start.is_some() {
                    element(&mut segment, mkv::CLUSTER, &cluster);
                    cluster.clear();
                }
                uint(&mut cluster, mkv::TIMESTAMP, start);
                cluster_start = Some(start);
            }
            // Track 1 as a VINT, signed zero offset from this Cluster, no lacing.
            let mut frame = vec![0x81, 0, 0, 0];
            frame.extend_from_slice(&block.payload);
            let mut group = Vec::new();
            element(&mut group, mkv::BLOCK, &frame);
            uint(&mut group, mkv::BLOCK_DURATION, duration);
            element(&mut cluster, mkv::BLOCK_GROUP, &group);
        },
    )
    .map_err(|why| why.to_string())?;
    if cluster_start.is_some() {
        element(&mut segment, mkv::CLUSTER, &cluster);
    }
    element(&mut out, mkv::SEGMENT, &segment);
    Ok(out)
}

fn checked_blocks(
    header: &[u8],
    blocks: &[Block],
    scale: u64,
    default_ns: Option<u64>,
    mut visit: impl FnMut(u64, u64, &Block),
) -> Result<(), Invalid> {
    #[cfg(test)]
    FULL_VALIDATIONS.set(FULL_VALIDATIONS.get() + 1);

    if header.len() > COMPLETE_SUBTITLE_BYTES {
        return Err(Invalid {
            block: None,
            reason: MksReason::Invalid("ASS header exceeds the verification byte limit"),
        });
    }
    if !intact_header(header) {
        return Err(Invalid {
            block: None,
            reason: MksReason::Invalid("invalid ASS header"),
        });
    }
    if scale == 0 {
        return Err(Invalid {
            block: None,
            reason: MksReason::Invalid("invalid zero timestamp scale"),
        });
    }
    if blocks.len() > COMPLETE_SUBTITLE_BLOCKS {
        return Err(Invalid {
            block: None,
            reason: MksReason::Invalid("ASS track exceeds the verification packet limit"),
        });
    }
    let mut remaining = COMPLETE_SUBTITLE_BYTES;
    let mut previous = 0;
    let mut seen = HashSet::new();
    for (i, block) in blocks.iter().enumerate() {
        let at_block = |reason| Invalid {
            block: Some(i + 1),
            reason,
        };
        let bad = |reason| at_block(MksReason::Invalid(reason));
        remaining = remaining
            .checked_sub(block.payload.len())
            .ok_or_else(|| bad(PAYLOAD_LIMIT))?;
        let (start, end) = shift::scope_bounds(block, scale, default_ns)
            .ok_or_else(|| bad("negative start or timestamp arithmetic overflow"))?;
        let end = end.ok_or_else(|| bad("missing duration"))?;
        let duration = end.abs_diff(start);
        let start = start.unsigned_abs();
        if !start.is_multiple_of(SCALE) {
            return Err(at_block(MksReason::FractionalStart(start)));
        }
        if !duration.is_multiple_of(SCALE) {
            return Err(at_block(MksReason::FractionalDuration {
                ns: duration,
                from_default: block.duration.is_none(),
            }));
        }
        if start < previous {
            return Err(bad("starts are out of order"));
        }
        let order = packet_order(&block.payload).ok_or_else(|| bad("malformed ASS packet"))?;
        if !seen.insert(order) {
            return Err(bad("duplicate ReadOrder"));
        }
        previous = start;
        visit(start / SCALE, duration / SCALE, block);
    }
    Ok(())
}

fn intact_header(header: &[u8]) -> bool {
    let Ok(header) = std::str::from_utf8(header) else {
        return false;
    };
    if header.contains('\0') {
        return false;
    }
    let mut script = false;
    let mut events = false;
    let mut in_events = false;
    let mut format = false;
    let mut style = false;
    let mut style_fields = None;
    for line in header.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.starts_with('[') {
            if !line.ends_with(']') {
                return false;
            }
            // An ASS style section without Format uses the standard 23 fields.
            style_fields = line.eq_ignore_ascii_case("[V4+ Styles]").then_some(23);
            in_events = line.eq_ignore_ascii_case("[Events]");
            if in_events {
                if events {
                    return false;
                }
                events = true;
            }
            script |= line.eq_ignore_ascii_case("[Script Info]");
        } else if let Some((key, value)) = line.split_once(':') {
            if let Some(count) = style_fields {
                let key = key.trim_end();
                let mut fields = value.split(',');
                if key.eq_ignore_ascii_case("Format") {
                    if fields.clone().any(|field| field.trim().is_empty()) {
                        return false;
                    }
                    style_fields = Some(fields.count());
                } else if key.eq_ignore_ascii_case("Style") {
                    if fields.clone().count() != count
                        || fields.any(|field| field.trim().is_empty())
                    {
                        return false;
                    }
                    style = true;
                }
            } else if in_events {
                if key.eq_ignore_ascii_case("Dialogue") {
                    return false;
                }
                if key.eq_ignore_ascii_case("Format") {
                    if format || !event_format(value) {
                        return false;
                    }
                    format = true;
                }
            }
        } else if in_events
            && line
                .split_ascii_whitespace()
                .next()
                .is_some_and(|key| key.eq_ignore_ascii_case("Format"))
        {
            return false;
        }
    }
    // The Matroska mapping already defines packet fields. Legacy headers may end at the styles.
    script && (format || style)
}

fn event_format(fields: &str) -> bool {
    // Matroska ASS packets have these fields in this order, with ReadOrder
    // in place of the script's Start and End timestamps.
    let fields: Vec<_> = fields.split(',').map(str::trim).collect();
    let expected = [
        "Layer", "Start", "End", "Style", "Name", "MarginL", "MarginR", "MarginV", "Effect", "Text",
    ];
    fields.len() == expected.len()
        && fields.iter().zip(expected).all(|(field, name)| {
            field.eq_ignore_ascii_case(name)
                || (name == "Name" && field.eq_ignore_ascii_case("Actor"))
        })
}

pub(super) fn packet_order(payload: &[u8]) -> Option<i64> {
    let text = std::str::from_utf8(payload).ok()?;
    if text.contains(['\0', '\r', '\n']) {
        return None;
    }
    let fields: Vec<_> = text.splitn(9, ',').collect();
    let [_, layer, style, _, left, right, vertical, _, _] = fields.as_slice() else {
        return None;
    };
    if layer.trim().parse::<i32>().is_err()
        || style.trim().is_empty()
        || [left, right, vertical]
            .iter()
            .any(|margin| !margin.trim().is_empty() && margin.trim().parse::<u32>().is_err())
    {
        return None;
    }
    subs::read_order(payload)
}

fn uint(out: &mut Vec<u8>, id: u32, value: u64) {
    let bytes = value.to_be_bytes();
    let leading = (value.leading_zeros() as usize / 8).min(bytes.len() - 1);
    element(out, id, &bytes[leading..]);
}

fn element(out: &mut Vec<u8>, id: u32, body: &[u8]) {
    let leading = id.leading_zeros() as usize / 8;
    out.extend_from_slice(&id.to_be_bytes()[leading..]);
    let size = body.len() as u64;
    // All value bits set means unknown length. Reserve that value at each width.
    let bits = u64::BITS - (size + 1).leading_zeros();
    let width = bits.div_ceil(7) as usize;
    assert!(width <= 8, "EBML element exceeds maximum size");
    let vint = (1 << (width * 7)) | size;
    out.extend_from_slice(&vint.to_be_bytes()[8 - width..]);
    out.extend_from_slice(body);
}

#[cfg(test)]
mod tests {
    use super::{encode, validate};
    use crate::apply::remux::SCALE;
    use crate::apply::{Source, chosen, exact};
    use crate::{blocks, blocks::Block, mkv, test_support};
    use std::collections::{BTreeMap, BTreeSet};
    use std::{fs, path::Path, process::Command};

    const HEADER: &[u8] = b"[Script Info]\r\nTitle: Invented test\r\nScriptType: v4.00+\r\n\r\n\
        [V4+ Styles]\r\n\
        Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\r\n\
        Style: Default,Arial,20,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1\r\n\r\n\
        [Events]\r\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\r\n";

    fn block(timestamp: i64, duration: Option<u64>, payload: &str) -> Block {
        Block {
            track: 7,
            position: 0,
            timestamp,
            duration,
            payload: payload.as_bytes().to_vec(),
        }
    }

    #[test]
    fn exact_source_refuses_duplicate_durations_without_changing_text_selection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.mkv");
        for (duration, expected) in [(41, None), (40, Some(exact::Early { ms: 2 }))] {
            let cue = block(252, Some(duration), "2,0,Default,,0,0,0,,MarkerXXX");
            let mut bytes = encode(HEADER, &[cue], SCALE, None).unwrap();
            fs::write(&path, &bytes).unwrap();
            let (reader, layout) = mkv::open(&path).unwrap();
            let packets = blocks::read_tracks(&reader, &layout, &[1], true).unwrap();
            let at = usize::try_from(packets[0].blocks[0].position).unwrap();
            // Shorten the Block to turn its final three payload bytes into a second BlockDuration.
            assert_eq!(bytes[at + 2], 0xA1);
            bytes[at + 3] -= 3;
            let second_duration = bytes.len() - 6;
            assert_eq!(&bytes[second_duration..second_duration + 3], b"XXX");
            bytes[second_duration..second_duration + 3].copy_from_slice(&[0x9B, 0x81, 12]);
            fs::write(&path, bytes).unwrap();
            let ids = [0].into();
            let (source, headers) = Source::open(&path, None, &ids, &BTreeSet::new()).unwrap();
            let chosen = chosen(&source.layout, &source.refused, headers, &ids).unwrap();
            let views = source.views(&chosen);
            assert_eq!(views[0].blocks[0].duration, Some(duration));
            if let Some(early) = expected {
                assert_eq!(views[0].writable, Ok(exact::Output::Text(early)));
            } else {
                assert!(
                    views[0]
                        .writable
                        .and_then(|output| exact::prove_output(&views[0], output))
                        .unwrap_err()
                        .to_string()
                        .contains("cannot prove the original ASS packets")
                );
                assert!(
                    blocks::read_exact_ass(&source.r, &source.layout, 1)
                        .unwrap_err()
                        .to_string()
                        .contains("multiple durations")
                );
            }
        }
    }

    #[test]
    fn exact_output_rejects_a_plan_above_the_verifier_packet_limit() {
        let packets: Vec<_> = (0..20_001)
            .map(|i| block(252, Some(41), &format!("{i},0,Default,,0,0,0,,Marker")))
            .collect();
        assert!(validate(HEADER, &packets[..20_000], SCALE, None).is_ok());
        assert!(validate(HEADER, &packets, SCALE, None).is_err());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("limit.mks");
        fs::write(
            &path,
            encode(HEADER, &packets[..20_000], SCALE, None).unwrap(),
        )
        .unwrap();
        let (r, layout) = mkv::open(&path).unwrap();
        assert_eq!(
            blocks::read_exact_ass(&r, &layout, 1).unwrap().blocks.len(),
            20_000
        );
    }

    #[test]
    fn exact_verification_does_not_share_packet_budgets_between_replacements() {
        use crate::apply::verify::{self, File, Planned};
        if !test_support::have_mkvmerge() {
            return;
        }
        let packets: Vec<_> = (0..10_001)
            .map(|i| block(252, Some(41), &format!("{i},0,Default,,0,0,0,,Marker")))
            .collect();
        assert!(
            verify::guarded_packet_sizes([packets.as_slice(); 2].into_iter())
                .unwrap_err()
                .to_string()
                .contains("subtitle blocks")
        );
        let dir = tempfile::tempdir().unwrap();
        let single = dir.path().join("single.mks");
        let both = dir.path().join("both.mkv");
        fs::write(&single, encode(HEADER, &packets, SCALE, None).unwrap()).unwrap();
        let command = Command::new("mkvmerge")
            .args(["--timestamp-scale", "1000000", "-o"])
            .arg(&both)
            .arg(&single)
            .arg("--regenerate-track-uids")
            .arg(&single)
            .output()
            .unwrap();
        assert!(
            command.status.success(),
            "{}",
            String::from_utf8_lossy(&command.stdout)
        );
        let (r, layout) = mkv::open(&both).unwrap();
        let file = File {
            r: &r,
            layout: &layout,
        };
        let diffs = verify::compare_with_scopes(
            file,
            file,
            &Planned {
                fixed: &[(0, packets.as_slice()), (1, packets.as_slice())].into(),
                exact: &[0, 1].into(),
                scopes: &BTreeMap::new(),
            },
            &BTreeMap::new(),
            &verify::Languages::new(),
            false,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(diffs, [] as [String; 0]);
    }

    fn assert_track(path: &Path, header: &[u8], expected: &[(i64, u64, &str)]) {
        let (reader, layout) = mkv::open(path).unwrap();
        assert_eq!(layout.timestamp_scale, SCALE);
        let [track] = layout.tracks.as_slice() else {
            panic!("expected exactly one track");
        };
        assert_eq!(track.id, 0);
        assert_eq!(track.kind, mkv::TRACK_TYPE_SUBTITLE);
        assert_eq!(track.codec, "S_TEXT/ASS");
        assert_eq!(blocks::decode_codec_private(track, true).unwrap(), header);
        let tracks = blocks::read_complete_subtitles(&reader, &layout, &[track.number]).unwrap();
        let actual: Vec<_> = tracks[0]
            .blocks
            .iter()
            .map(|b| (b.timestamp, b.duration.unwrap(), b.payload.as_slice()))
            .collect();
        let expected: Vec<_> = expected
            .iter()
            .map(|&(start, duration, payload)| (start, duration, payload.as_bytes()))
            .collect();
        assert_eq!(actual, expected, "{}", path.display());
    }

    #[test]
    fn round_trips_exact_ass() {
        let marker = "2,0,Default,,0,0,0,,Marker, by the gate";
        let first = format!("31,0,Default,,0,0,0,,{}", "Invented words. ".repeat(20));
        let second = "18,0,Default,,0,0,0,,Second cue — café";
        let zero = "52,0,Default,,0,0,0,,Zero-length cue";
        let input = [
            block(504, Some(80), marker),
            block(920, Some(400), &first),
            block(920, None, second),
            block(68_000, Some(0), zero),
        ];
        let expected = [
            (252, 40, marker),
            (460, 200, &first),
            (460, 200, second),
            (34_000, 0, zero),
        ];
        let dir = tempfile::tempdir().unwrap();
        let replacement = dir.path().join("replacement.mks");
        validate(HEADER, &input, 500_000, Some(200_000_000)).unwrap();
        let bytes = encode(HEADER, &input, 500_000, Some(200_000_000)).unwrap();
        fs::write(&replacement, bytes).unwrap();
        assert_track(&replacement, HEADER, &expected);

        if test_support::have_mkvmerge() {
            let output = dir.path().join("remuxed.mks");
            let result = Command::new("mkvmerge")
                // mkvmerge otherwise trims the space at the end of the first simultaneous cue.
                .args([
                    "--engage",
                    "keep_whitespaces_in_text_subtitles",
                    "--timestamp-scale",
                    "1000000",
                    "-o",
                ])
                .arg(&output)
                .arg(&replacement)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr),
            );
            assert_track(&output, HEADER, &expected);
        }
    }

    #[test]
    fn legacy_ass_header_without_events_round_trips_through_mkvmerge() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("legacy.mks");
        let output = dir.path().join("remuxed.mks");
        let end = HEADER.windows(8).position(|w| w == b"[Events]").unwrap();
        let header = &HEADER[..end];
        let cue = "2,0,Default,,0,0,0,,Marker";
        let packets = [block(252, Some(41), cue)];
        fs::write(&input, encode(header, &packets, SCALE, None).unwrap()).unwrap();
        assert_track(&input, header, &[(252, 41, cue)]);
        if test_support::have_mkvmerge() {
            let result = Command::new("mkvmerge")
                .args(["--timestamp-scale", "1000000", "-o"])
                .arg(&output)
                .arg(&input)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
            assert_track(&output, header, &[(252, 41, cue)]);
        }
        for events in [
            b"[Events]\nFormat: Layer, Start\n".as_slice(),
            b"[Events]\nFormat Layer, Start\n",
        ] {
            assert!(validate(&[header, events].concat(), &packets, SCALE, None).is_err());
        }
    }

    #[test]
    fn rejects_unsafe_ass() {
        let cue = "2,0,Default,,0,0,0,,Marker";
        let good = block(252, Some(40), cue);
        let rejects = |case, header: &[u8], blocks: &[Block], scale, default| {
            assert!(validate(header, blocks, scale, default).is_err(), "{case}");
            assert!(encode(header, blocks, scale, default).is_err(), "{case}");
        };
        for (case, start, duration, scale, default) in [
            ("fractional start", 505, Some(80), 500_000, None),
            ("fractional duration", 504, Some(81), 500_000, None),
            ("missing duration", 252, None, SCALE, None),
            ("fractional default", 252, None, SCALE, Some(40_000_001)),
            ("overflowing start", i64::MAX, Some(0), SCALE, None),
            ("overflowing duration", 252, Some(u64::MAX), SCALE, None),
            ("overflowing end", 9_223_372_036_854, Some(1), SCALE, None),
            ("negative start", -1, Some(40), SCALE, None),
            ("zero scale", 252, Some(40), 0, None),
        ] {
            rejects(case, HEADER, &[block(start, duration, cue)], scale, default);
        }
        for (case, payload) in [
            ("missing fields", "2,0,Default,Short"),
            ("bad ReadOrder", "x,0,Default,,0,0,0,,Marker"),
            ("embedded NUL", "2,0,Default,,0,0,0,,Marker\0suffix"),
        ] {
            rejects(case, HEADER, &[block(252, Some(40), payload)], SCALE, None);
        }
        let mut invalid_text = good.clone();
        invalid_text.payload.push(0xff);
        rejects(
            "invalid UTF-8 payload",
            HEADER,
            &[invalid_text],
            SCALE,
            None,
        );
        let mut invalid_header = HEADER.to_vec();
        invalid_header.push(0xff);
        for (case, header) in [
            ("invalid UTF-8 header", invalid_header.as_slice()),
            ("non-ASS header", b"Invented plain text"),
            (
                "missing Event Format",
                b"[Script Info]\nScriptType: v4.00+\n[Events]\n",
            ),
            (
                "truncated Event Format",
                b"[Script Info]\n[Events]\nFormat: Layer, Start, End\n",
            ),
            (
                "truncated style with a declared format",
                b"[Script Info]\n[V4+ Styles]\nFormat: Name, Fontname\nStyle: Broken\n\
                  [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
            ),
            (
                "truncated style without a declared format",
                b"[Script Info]\n[V4+ Styles]\nStyle: Broken\n\
                  [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
            ),
        ] {
            rejects(case, header, std::slice::from_ref(&good), SCALE, None);
        }
        rejects(
            "unordered starts",
            HEADER,
            &[
                good.clone(),
                block(240, Some(40), "3,0,Default,,0,0,0,,Other"),
            ],
            SCALE,
            None,
        );
        rejects(
            "duplicate ReadOrders",
            HEADER,
            &[good, block(460, Some(40), "02,0,Default,,0,0,0,,Other")],
            SCALE,
            None,
        );
    }
}
