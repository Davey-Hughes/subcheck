//! Audio track selection, first-block origin inspection, 16 kHz mono decode, and WAV encoding.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::process::Command;

use crate::ebml::{self, Reader};
use crate::group;
use crate::iso639::alpha_2;
use crate::mkv::{self, Layout, TRACK_TYPE_AUDIO, Track};

pub const SAMPLE_RATE: u32 = 16_000;
pub const ORIGIN_PADDING_CAP_MS: i64 = 10_000;

/// Maximum byte span inside the first Cluster scanned when searching for the audio track's origin.
const FIRST_BLOCK_SCAN_CAP: u64 = 1 << 20;
const MAX_CLUSTER_ELEMENTS: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedAudio {
    pub track_id: usize,
    pub track_number: u64,
    pub audio_index: usize,
    pub name: String,
    pub language: String,
    pub iso639_1: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DecodedAudio {
    pub samples: Vec<f32>,
    pub offset_ms: i64,
}

fn normalize_lang_tag(tag: &str) -> Option<String> {
    let primary = tag.trim().split('-').next()?.trim();
    if primary.len() == 2 && primary.bytes().all(|b| b.is_ascii_alphabetic()) {
        Some(primary.to_ascii_lowercase())
    } else {
        alpha_2(primary).map(str::to_owned)
    }
}

/// Map a track's language tag to ISO 639-1 (`LanguageBCP47` overrides `Language` per Matroska).
pub fn track_iso639_1(track: &Track) -> Option<String> {
    let tag = track
        .language_bcp47
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&track.language);
    normalize_lang_tag(tag)
}

/// Whether two tracks share an identifiable ISO 639-1 language (`und` matches nothing).
pub fn same_language(a: &Track, b: &Track) -> bool {
    matches!(
        (track_iso639_1(a), track_iso639_1(b)),
        (Some(x), Some(y)) if x == y
    )
}

fn is_non_main_audio(track: &Track) -> bool {
    track.flags.commentary == Some(true)
        || track.flags.visual_impaired == Some(true)
        || track
            .name
            .as_deref()
            .is_some_and(|name| name.to_ascii_lowercase().contains("commentary"))
}

/// Whether a track's language tag says only that the language is not known (`und`).
fn is_undetermined(track: &Track) -> bool {
    let tag = track
        .language_bcp47
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&track.language);
    tag.trim()
        .split('-')
        .next()
        .is_some_and(|primary| primary.trim().eq_ignore_ascii_case("und"))
}

/// Select the audio track matching `sub_track`'s language, skipping commentary and audio descriptions and preferring default.
///
/// When none matches and the file's one audio track is tagged `und`, that track is selected: a
/// file with a single untagged track would otherwise never be retimed, and the word-match gate
/// turns the pairing down when the audio is in another language. Its `iso639_1` stays `None`, so
/// the backend is left to tell the language.
pub fn select_audio_track(tracks: &[Track], sub_track: &Track) -> Option<SelectedAudio> {
    let audio = || {
        tracks
            .iter()
            .filter(|t| t.kind == TRACK_TYPE_AUDIO)
            .enumerate()
    };
    audio()
        .filter(|(_, t)| same_language(t, sub_track) && !is_non_main_audio(t))
        .min_by_key(|(audio_index, t)| (!t.default, *audio_index))
        .or_else(|| {
            let mut all = audio();
            let only = all.next().filter(|_| all.next().is_none())?;
            (is_undetermined(only.1) && !is_non_main_audio(only.1)).then_some(only)
        })
        .map(|(audio_index, t)| SelectedAudio {
            track_id: t.id,
            track_number: t.number,
            audio_index,
            name: t.shown_name(),
            language: t.shown_language().to_string(),
            iso639_1: track_iso639_1(t),
        })
}

fn bytes_at<'a>(
    r: &Reader,
    head: &'a [u8],
    head_at: u64,
    at: u64,
    len: usize,
) -> Option<Cow<'a, [u8]>> {
    let skip = usize::try_from(at.checked_sub(head_at)?).ok()?;
    match skip.checked_add(len).and_then(|end| head.get(skip..end)) {
        Some(slice) => Some(Cow::Borrowed(slice)),
        None => r.peek(at, len).ok().map(Cow::Owned),
    }
}

fn block_track_and_rel(
    r: &Reader,
    head: &[u8],
    head_at: u64,
    data_start: u64,
    end: u64,
) -> Option<(u64, i16)> {
    let want = usize::try_from(end.saturating_sub(data_start))
        .unwrap_or(usize::MAX)
        .min(12);
    let buf = bytes_at(r, head, head_at, data_start, want)?;
    let (track, n, _) = ebml::read_vint(&buf)?;
    let &[hi, lo] = buf.get(n..n + 2)? else {
        return None;
    };
    Some((track, i16::from_be_bytes([hi, lo])))
}

fn origin_ms_if_above_cap(cluster_ts: Option<i64>, rel: i16, timestamp_scale: u64) -> i64 {
    let Some(ts) = cluster_ts else {
        return 0;
    };
    let Some(block_ts) = ts.checked_add(i64::from(rel)) else {
        return 0;
    };
    let ns = i128::from(block_ts) * i128::from(timestamp_scale);
    let Ok(ts_ms) = i64::try_from(ns / 1_000_000) else {
        return 0;
    };
    if ts_ms > ORIGIN_PADDING_CAP_MS {
        ts_ms
    } else {
        0
    }
}

/// Inspect the first Cluster for `track_number`'s first block timestamp; returns it if above [`ORIGIN_PADDING_CAP_MS`].
pub fn first_audio_origin_ms(r: &Reader, layout: &Layout, track_number: u64) -> i64 {
    let Some(cluster_at) = layout.first_cluster else {
        return 0;
    };
    let Ok(cluster) = r.header_at(cluster_at) else {
        return 0;
    };
    if cluster.id != mkv::CLUSTER {
        return 0;
    }
    let cluster_end = cluster
        .end()
        .unwrap_or(layout.segment_end)
        .min(layout.segment_end);
    let scan_end = cluster_end.min(cluster.data_start.saturating_add(FIRST_BLOCK_SCAN_CAP));
    let mut cluster_ts: Option<i64> = None;
    let mut pos = cluster.data_start;

    for _ in 0..MAX_CLUSTER_ELEMENTS {
        if pos >= scan_end {
            break;
        }
        let Ok(head) = r.peek(pos, 32) else {
            return 0;
        };
        let Ok(c) = ebml::parse_header(&head, pos) else {
            return 0;
        };
        let Some(c_end) = c.end() else {
            return 0;
        };
        if c_end > cluster_end {
            break;
        }
        match c.id {
            mkv::TIMESTAMP => {
                if let Ok(len) = usize::try_from(c_end - c.data_start)
                    && len <= 8
                    && let Some(v) = bytes_at(r, &head, pos, c.data_start, len)
                {
                    cluster_ts = i64::try_from(ebml::uint(&v)).ok();
                }
            }
            mkv::SIMPLE_BLOCK => {
                if let Some((track, rel)) = block_track_and_rel(r, &head, pos, c.data_start, c_end)
                    && track == track_number
                {
                    return origin_ms_if_above_cap(cluster_ts, rel, layout.timestamp_scale);
                }
            }
            mkv::BLOCK_GROUP => {
                let mut gpos = c.data_start;
                while gpos < c_end {
                    let Some(ghead) = bytes_at(r, &head, pos, gpos, ebml::MAX_HEADER) else {
                        break;
                    };
                    let Ok(gh) = ebml::parse_header(&ghead, gpos) else {
                        break;
                    };
                    let Some(g_end) = gh.end() else {
                        break;
                    };
                    if g_end > c_end {
                        break;
                    }
                    if gh.id == mkv::BLOCK
                        && let Some((track, rel)) =
                            block_track_and_rel(r, &head, pos, gh.data_start, g_end)
                        && track == track_number
                    {
                        return origin_ms_if_above_cap(cluster_ts, rel, layout.timestamp_scale);
                    }
                    gpos = g_end;
                }
            }
            _ => {}
        }
        pos = c_end;
    }
    0
}

fn starting(ffmpeg: &OsStr, e: &io::Error) -> String {
    let name = ffmpeg.to_string_lossy();
    if e.kind() == io::ErrorKind::NotFound {
        format!("{name} not found: install ffmpeg, or name it with --ffmpeg")
    } else {
        format!("starting {name}: {e}")
    }
}

/// Decode `0:a:<audio_index>` to 16 kHz mono float samples anchored at `origin_ms`.
pub fn decode_16k_mono(
    ffmpeg: &OsStr,
    file: &Path,
    audio_index: usize,
    origin_ms: i64,
) -> Result<DecodedAudio, String> {
    decode_16k_mono_in(ffmpeg, file, audio_index, origin_ms, None)
        .map(|opt| opt.expect("uncancelled 16k mono decode"))
}

/// Cancellable variant of [`decode_16k_mono`], returning `Ok(None)` when `scope` cancels.
pub fn decode_16k_mono_in(
    ffmpeg: &OsStr,
    file: &Path,
    audio_index: usize,
    origin_ms: i64,
    scope: Option<&group::CancelScope>,
) -> Result<Option<DecodedAudio>, String> {
    let first_pts = origin_ms.saturating_mul(i64::from(SAMPLE_RATE) / 1_000);
    let filter = format!(
        "aresample={SAMPLE_RATE}:async=1:min_hard_comp=0.001:first_pts={first_pts},aformat=sample_fmts=flt:channel_layouts=mono"
    );
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-nostdin", "-v", "error", "-copyts", "-i"])
        .arg(file)
        .arg("-map")
        .arg(format!("0:a:{audio_index}"))
        .arg("-af")
        .arg(&filter)
        .args(["-f", "f32le", "-"]);
    let out = match scope {
        Some(scope) => group::output_in(&mut cmd, scope),
        None => group::output(&mut cmd).map(Some),
    }
    .map_err(|e| match e {
        group::Failed::Start(e) => starting(ffmpeg, &e),
        group::Failed::Wait(e) => format!("waiting for ffmpeg: {e}"),
    })?;
    let Some(out) = out else {
        return Ok(None);
    };
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        let last = said.lines().rev().map(str::trim).find(|l| !l.is_empty());
        return Err(format!(
            "ffmpeg failed ({}): {}",
            out.status,
            last.unwrap_or("it said nothing")
        ));
    }
    Ok(Some(DecodedAudio {
        samples: samples_from_f32le(out.stdout, CONVERT_STEP_BYTES),
        offset_ms: origin_ms,
    }))
}

/// How many bytes of ffmpeg's output are converted between two shrinks of their buffer.
const CONVERT_STEP_BYTES: usize = 32 << 20;

/// Turn ffmpeg's little-endian `f32` bytes into samples, giving the bytes back as they are used.
/// A film's track is some 230 MB an hour in either form, and converting it in one pass would hold
/// both for as long as the pass takes. The samples start as zeroes, which cost no memory until
/// they are written, and are filled from the end so that the bytes already read can be cut off the
/// end of their buffer, `step_bytes` at a time. Bytes past the last whole sample are dropped.
fn samples_from_f32le(mut bytes: Vec<u8>, step_bytes: usize) -> Vec<f32> {
    let mut left = bytes.len() / 4;
    let mut samples = vec![0.0_f32; left];
    while left > 0 {
        let from = left.saturating_sub((step_bytes / 4).max(1));
        let tail = bytes[from * 4..left * 4].as_chunks::<4>().0;
        for (sample, b) in samples[from..left].iter_mut().zip(tail) {
            *sample = f32::from_le_bytes(*b);
        }
        bytes.truncate(from * 4);
        bytes.shrink_to_fit();
        left = from;
    }
    samples
}

/// Write 16 kHz mono float samples to `out` as a 44-byte RIFF/WAVE header + clamped 16-bit PCM.
pub fn write_wav_16k_mono_to(out: &mut impl io::Write, samples: &[f32]) -> io::Result<()> {
    let data_bytes = u32::try_from(samples.len().saturating_mul(2)).unwrap_or(u32::MAX - 36);
    let riff_size = 36u32.saturating_add(data_bytes);
    let byte_rate = SAMPLE_RATE * 2;
    out.write_all(b"RIFF")?;
    out.write_all(&riff_size.to_le_bytes())?;
    out.write_all(b"WAVE")?;
    out.write_all(b"fmt ")?;
    out.write_all(&16u32.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?;
    out.write_all(&SAMPLE_RATE.to_le_bytes())?;
    out.write_all(&byte_rate.to_le_bytes())?;
    out.write_all(&2u16.to_le_bytes())?;
    out.write_all(&16u16.to_le_bytes())?;
    out.write_all(b"data")?;
    out.write_all(&data_bytes.to_le_bytes())?;
    for &s in samples {
        let clamped = if s.is_nan() { 0.0 } else { s.clamp(-1.0, 1.0) };
        // `clamped` is in [-1.0, 1.0], so scaling by i16::MAX fits in i16.
        #[allow(clippy::cast_possible_truncation)]
        let pcm = (clamped * f32::from(i16::MAX)).round() as i16;
        out.write_all(&pcm.to_le_bytes())?;
    }
    Ok(())
}

/// The bytes [`write_wav_16k_mono_to`] writes, in memory.
pub fn encode_wav_16k_mono(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(44 + samples.len().saturating_mul(2));
    write_wav_16k_mono_to(&mut out, samples).expect("writing to a Vec does not fail");
    out
}

/// Write [`encode_wav_16k_mono`]'s bytes to `path` as they are made: the WAV of a film's track is
/// hundreds of megabytes, and the samples it is made from are in memory already.
pub fn write_wav_16k_mono(path: &Path, samples: &[f32]) -> io::Result<()> {
    let mut file = io::BufWriter::new(std::fs::File::create(path)?);
    write_wav_16k_mono_to(&mut file, samples)?;
    io::Write::flush(&mut file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mkv::{Flags, TRACK_TYPE_AUDIO, TRACK_TYPE_SUBTITLE, TRACK_TYPE_VIDEO};

    fn base_track(id: usize, number: u64, kind: u64, language: &str) -> Track {
        Track {
            id,
            number,
            uid: number * 100,
            kind,
            codec: String::new(),
            name: None,
            language: language.to_owned(),
            language_element: true,
            language_bcp47: None,
            default: false,
            forced: false,
            lacing_allowed: false,
            default_duration: None,
            exact_timing: mkv::ExactTiming::default(),
            codec_private: Vec::new(),
            encodings: Vec::new(),
            flags: Flags::default(),
            video: None,
            audio: None,
        }
    }

    fn audio_track(
        id: usize,
        number: u64,
        language: &str,
        name: Option<&str>,
        default: bool,
    ) -> Track {
        let mut t = base_track(id, number, TRACK_TYPE_AUDIO, language);
        t.name = name.map(str::to_owned);
        t.default = default;
        t
    }

    fn tagged_track(language: &str, bcp47: Option<&str>) -> Track {
        let mut t = base_track(0, 1, TRACK_TYPE_AUDIO, language);
        t.language_bcp47 = bcp47.map(str::to_owned);
        t
    }

    #[test]
    fn track_iso639_1_maps_bcp47_and_iso639_2() {
        assert_eq!(
            track_iso639_1(&tagged_track("eng", None)).as_deref(),
            Some("en")
        );
        assert_eq!(
            track_iso639_1(&tagged_track("und", Some("en-US"))).as_deref(),
            Some("en")
        );
        assert_eq!(
            track_iso639_1(&tagged_track("fre", None)).as_deref(),
            Some("fr")
        );
        assert_eq!(
            track_iso639_1(&tagged_track("fra", None)).as_deref(),
            Some("fr")
        );
        assert_eq!(
            track_iso639_1(&tagged_track("jpn", None)).as_deref(),
            Some("ja")
        );
        assert_eq!(track_iso639_1(&tagged_track("und", None)), None);
        // LanguageBCP47 overrides Language per Matroska rules.
        assert_eq!(
            track_iso639_1(&tagged_track("eng", Some("ja"))).as_deref(),
            Some("ja")
        );
        assert_eq!(track_iso639_1(&tagged_track("eng", Some("und"))), None);
    }

    #[test]
    fn same_language_matches_iso639_2_and_bcp47() {
        assert!(same_language(
            &tagged_track("eng", None),
            &tagged_track("und", Some("en-US"))
        ));
        assert!(same_language(
            &tagged_track("fra", None),
            &tagged_track("fre", None)
        ));
        assert!(!same_language(
            &tagged_track("und", None),
            &tagged_track("und", None)
        ));
        assert!(!same_language(
            &tagged_track("und", None),
            &tagged_track("eng", None)
        ));
        assert!(!same_language(
            &tagged_track("eng", None),
            &tagged_track("jpn", None)
        ));
    }

    #[test]
    fn select_audio_track_skips_commentary_and_prefers_default() {
        let sub = base_track(10, 11, TRACK_TYPE_SUBTITLE, "eng");
        let mut commentary_flag = audio_track(2, 3, "eng", None, false);
        commentary_flag.flags.commentary = Some(true);

        let tracks_with_default = vec![
            base_track(0, 1, TRACK_TYPE_VIDEO, "und"),
            audio_track(1, 2, "jpn", None, true),
            commentary_flag,
            audio_track(3, 4, "eng", Some("Director Commentary"), false),
            audio_track(4, 5, "eng", Some("Main"), false),
            audio_track(5, 6, "eng", Some("Stereo"), true),
        ];
        let selected = select_audio_track(&tracks_with_default, &sub).unwrap();
        assert_eq!(selected.audio_index, 4);
        assert_eq!(selected.track_id, 5);
        assert_eq!(selected.track_number, 6);
        assert_eq!(selected.name, "Stereo");
        assert_eq!(selected.language, "eng");
        assert_eq!(selected.iso639_1.as_deref(), Some("en"));

        let without_default = tracks_with_default[..5].to_vec();
        let selected = select_audio_track(&without_default, &sub).unwrap();
        assert_eq!(selected.audio_index, 3);
        assert_eq!(selected.track_id, 4);

        let only_commentary = tracks_with_default[..4].to_vec();
        assert_eq!(select_audio_track(&only_commentary, &sub), None);

        let spa_sub = base_track(10, 11, TRACK_TYPE_SUBTITLE, "spa");
        assert_eq!(select_audio_track(&tracks_with_default, &spa_sub), None);
    }

    #[test]
    fn select_audio_track_skips_visual_impaired_audio_description() {
        let sub = base_track(10, 11, TRACK_TYPE_SUBTITLE, "eng");
        let mut ad_default = audio_track(0, 1, "eng", Some("Audio Description"), true);
        ad_default.flags.visual_impaired = Some(true);
        let main = audio_track(1, 2, "eng", Some("Main"), false);

        let selected = select_audio_track(&[ad_default.clone(), main], &sub).unwrap();
        assert_eq!(selected.audio_index, 1);
        assert_eq!(selected.track_id, 1);
        assert_eq!(selected.name, "Main");

        assert_eq!(select_audio_track(&[ad_default], &sub), None);
    }

    #[test]
    fn select_audio_track_falls_back_to_a_files_only_audio_track_when_it_is_und() {
        let eng_sub = base_track(10, 11, TRACK_TYPE_SUBTITLE, "eng");
        let video = base_track(0, 1, TRACK_TYPE_VIDEO, "und");
        let und = audio_track(1, 2, "und", None, true);

        let selected = select_audio_track(&[video.clone(), und.clone()], &eng_sub).unwrap();
        assert_eq!(selected.audio_index, 0);
        assert_eq!(selected.track_id, 1);
        assert_eq!(selected.track_number, 2);
        assert_eq!(selected.language, "und");
        assert_eq!(selected.iso639_1, None);

        // LanguageBCP47 decides, as it does for a match, whatever case it is written in.
        let mut tagged_und = audio_track(1, 2, "eng", None, false);
        tagged_und.language_bcp47 = Some("UND".to_owned());
        let fre_sub = base_track(10, 11, TRACK_TYPE_SUBTITLE, "fre");
        assert!(select_audio_track(&[tagged_und], &fre_sub).is_some());
        let mut tagged_ja = und.clone();
        tagged_ja.language_bcp47 = Some("ja".to_owned());
        assert_eq!(select_audio_track(&[tagged_ja], &eng_sub), None);

        // A language match still wins, and a second audio track leaves nothing to assume.
        let eng = audio_track(2, 3, "eng", Some("Main"), false);
        let matched = select_audio_track(&[und.clone(), eng], &eng_sub).unwrap();
        assert_eq!(matched.name, "Main");
        let jpn = audio_track(2, 3, "jpn", None, false);
        assert_eq!(
            select_audio_track(&[und.clone(), jpn.clone()], &eng_sub),
            None
        );
        let second_und = audio_track(2, 3, "und", None, false);
        assert_eq!(
            select_audio_track(&[und.clone(), second_und], &eng_sub),
            None
        );

        // A lone track in a known other language, or a commentary, is not the film's dialogue.
        assert_eq!(select_audio_track(&[video.clone(), jpn], &eng_sub), None);
        let mut commentary = und;
        commentary.flags.commentary = Some(true);
        assert_eq!(select_audio_track(&[video, commentary], &eng_sub), None);
    }

    #[test]
    fn encode_wav_16k_mono_writes_valid_riff_pcm16_header_and_samples() {
        let samples = [-1.5, -1.0, 0.0, 0.5, 1.0, 2.0, f32::NAN, f32::INFINITY];
        let wav = encode_wav_16k_mono(&samples);
        assert_eq!(wav.len(), 44 + samples.len() * 2);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(wav[4..8].try_into().unwrap()),
            36 + u32::try_from(samples.len() * 2).unwrap()
        );
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(wav[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(wav[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(wav[28..32].try_into().unwrap()), 32_000);
        assert_eq!(u16::from_le_bytes(wav[32..34].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(
            u32::from_le_bytes(wav[40..44].try_into().unwrap()),
            u32::try_from(samples.len() * 2).unwrap()
        );

        let pcm: Vec<i16> = wav[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b))
            .collect();
        assert_eq!(pcm[0], -32767);
        assert_eq!(pcm[1], -32767);
        assert_eq!(pcm[2], 0);
        assert!((pcm[3] - 16384).abs() <= 1, "got {}", pcm[3]);
        assert_eq!(pcm[4], 32767);
        assert_eq!(pcm[5], 32767);
        assert_eq!(pcm[6], 0);
        assert_eq!(pcm[7], 32767);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.wav");
        write_wav_16k_mono(&path, &samples).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), wav);
    }

    #[test]
    fn samples_from_f32le_converts_in_steps_and_drops_a_partial_sample() {
        assert_eq!(samples_from_f32le(Vec::new(), 16), Vec::<f32>::new());
        assert_eq!(samples_from_f32le(vec![1, 2, 3], 16), Vec::<f32>::new());

        // Ten samples and half of an eleventh, converted whole, three at a time (the last step a
        // short one), and one at a time when the step is smaller than a sample.
        let values: Vec<f32> = (0..10u8).map(|i| f32::from(i) - 4.5).collect();
        let mut bytes = Vec::new();
        for v in &values {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes.extend_from_slice(&[7, 7]);
        for step_bytes in [CONVERT_STEP_BYTES, 12, 3] {
            assert_eq!(
                samples_from_f32le(bytes.clone(), step_bytes),
                values,
                "{step_bytes}"
            );
        }
    }

    #[test]
    fn decode_16k_mono_preserves_27ms_stream_offset_on_audio_fixture() {
        let err = decode_16k_mono(
            OsStr::new("/nonexistent/ffmpeg"),
            Path::new("unused.mkv"),
            0,
            0,
        )
        .unwrap_err();
        assert!(err.contains("--ffmpeg"), "{err}");

        if !crate::test_support::have_ffmpeg() {
            return;
        }
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audio.mkv");
        let (r, layout) = crate::mkv::open(&fixture).unwrap();
        let audio_tracks: Vec<_> = layout
            .tracks
            .iter()
            .filter(|t| t.kind == TRACK_TYPE_AUDIO)
            .collect();
        assert!(audio_tracks.len() >= 2);
        let o0 = first_audio_origin_ms(&r, &layout, audio_tracks[0].number);
        let o1 = first_audio_origin_ms(&r, &layout, audio_tracks[1].number);
        assert_eq!(o0, 0);
        assert_eq!(o1, 0);

        let s0 = decode_16k_mono(OsStr::new("ffmpeg"), &fixture, 0, o0).unwrap();
        let s1 = decode_16k_mono(OsStr::new("ffmpeg"), &fixture, 1, o1).unwrap();
        assert_eq!(s0.offset_ms, 0);
        assert_eq!(s1.offset_ms, 0);
        assert_eq!(s1.samples.len() - s0.samples.len(), 432);
    }

    /// Encode one EBML element whose payload fits in a 1-byte vint size (< 127 bytes).
    fn el(id: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.push(0x80 | u8::try_from(data.len()).unwrap());
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn first_audio_origin_ms_returns_offset_above_cap_and_zero_below() {
        let make_mkv = |cluster_ts: u64, rel_ts: i16, use_block_group: bool| {
            let mut block_body = vec![0x82]; // track number 2
            block_body.extend_from_slice(&rel_ts.to_be_bytes());
            block_body.push(0x00); // flags
            block_body.extend_from_slice(&[0xAA, 0xBB]);
            let block_el = if use_block_group {
                el(&[0xA0], &el(&[0xA1], &block_body))
            } else {
                el(&[0xA3], &block_body)
            };
            let mut cluster_data = el(&[0xE7], &cluster_ts.to_be_bytes());
            let other_body = vec![0x81, 0x00, 0x00, 0x00, 0x01];
            cluster_data.extend_from_slice(&el(&[0xA3], &other_body));
            cluster_data.extend_from_slice(&block_el);
            let cluster = el(&[0x1F, 0x43, 0xB6, 0x75], &cluster_data);
            let info = el(
                &[0x15, 0x49, 0xA9, 0x66],
                &el(&[0x2A, 0xD7, 0xB1], &1_000_000u32.to_be_bytes()),
            );
            let seg_data = [info, cluster].concat();
            let seg = el(&[0x18, 0x53, 0x80, 0x67], &seg_data);
            let ebml = el(&[0x1A, 0x45, 0xDF, 0xA3], &[]);
            [ebml, seg].concat()
        };

        let dir = tempfile::tempdir().unwrap();
        let high_path = dir.path().join("high.mkv");
        std::fs::write(&high_path, make_mkv(15_000, 50, false)).unwrap();
        let (r, layout) = crate::mkv::open(&high_path).unwrap();
        assert_eq!(first_audio_origin_ms(&r, &layout, 2), 15_050);
        assert_eq!(first_audio_origin_ms(&r, &layout, 9), 0);

        let group_path = dir.path().join("group.mkv");
        std::fs::write(&group_path, make_mkv(12_000, -100, true)).unwrap();
        let (r, layout) = crate::mkv::open(&group_path).unwrap();
        assert_eq!(first_audio_origin_ms(&r, &layout, 2), 11_900);

        let low_path = dir.path().join("low.mkv");
        std::fs::write(&low_path, make_mkv(10_000, 0, false)).unwrap();
        let (r, layout) = crate::mkv::open(&low_path).unwrap();
        assert_eq!(first_audio_origin_ms(&r, &layout, 2), 0);

        let edge_path = dir.path().join("edge.mkv");
        std::fs::write(&edge_path, make_mkv(10_001, 0, false)).unwrap();
        let (r, layout) = crate::mkv::open(&edge_path).unwrap();
        assert_eq!(first_audio_origin_ms(&r, &layout, 2), 10_001);
    }
}
