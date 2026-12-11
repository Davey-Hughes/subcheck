//! Subtitle track inspection and extraction shared by CLI and GUI.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use crate::{mkv, subs};

/// Metadata for one text subtitle track in an MKV file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleTrackInfo {
    pub id: usize,
    pub format: String,
    pub extension: String,
    pub language: String,
    pub name: Option<String>,
    pub default_output_path: String,
}

/// Text subtitle tracks discovered in one MKV file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectTracksResult {
    pub path: String,
    pub truncated_warning: Option<String>,
    pub tracks: Vec<SubtitleTrackInfo>,
}

/// Request to extract one subtitle track from an MKV file to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractRequest {
    pub file: PathBuf,
    pub track_id: usize,
    pub output: PathBuf,
    pub overwrite: bool,
}

/// Result of extracting one subtitle track to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractResult {
    pub track_id: usize,
    pub events: usize,
    pub output: String,
    pub truncated_warning: Option<String>,
}

/// Choose track `id` when given, or the sole text subtitle track when omitted.
pub fn pick_track(tracks: &[mkv::Track], id: Option<usize>) -> anyhow::Result<&mkv::Track> {
    if let Some(id) = id {
        return tracks
            .iter()
            .find(|t| t.id == id)
            .with_context(|| format!("no track with ID {id}"));
    }
    let text: Vec<&mkv::Track> = tracks.iter().filter(|t| t.is_text_subtitle()).collect();
    match text.as_slice() {
        [only] => Ok(only),
        [] => bail!("no text subtitle tracks"),
        many => {
            let list: Vec<String> = many
                .iter()
                .map(|t| {
                    let mut line = format!("  {}: {} {}", t.id, t.codec, t.shown_language());
                    if let Some(name) = &t.name {
                        line.push(' ');
                        line.push_str(name);
                    }
                    line
                })
                .collect();
            bail!(
                "{} text subtitle tracks; pick one with --track:\n{}",
                many.len(),
                list.join("\n")
            )
        }
    }
}

/// Default output filename (`<stem>.track<ID>.<ext>`) for CLI CWD extraction.
pub fn default_filename(file: &Path, id: usize, kind: subs::Kind) -> String {
    let stem = file
        .file_stem()
        .unwrap_or(file.as_os_str())
        .to_string_lossy();
    format!("{stem}.track{id}.{}", kind.extension())
}

/// Default output path placed beside `file` (`<parent>/<stem>.track<ID>.<ext>`).
pub fn default_output_beside(file: &Path, id: usize, kind: subs::Kind) -> PathBuf {
    let name = default_filename(file, id, kind);
    match file.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => parent.join(name),
        None => PathBuf::from(name),
    }
}

fn format_name(kind: subs::Kind) -> &'static str {
    match kind {
        subs::Kind::Ass => "ASS",
        subs::Kind::Ssa => "SSA",
        subs::Kind::Srt => "SRT",
    }
}

/// Open `file`'s Matroska headers and list its text subtitle tracks.
pub fn inspect_subtitle_tracks(file: &Path) -> Result<InspectTracksResult, String> {
    let (_, layout) = mkv::open(file).map_err(|e| format!("reading {}: {e}", file.display()))?;
    let truncated_warning = layout.truncated.map(|t| t.warning(file));
    let tracks = layout
        .tracks
        .iter()
        .filter(|t| t.is_text_subtitle())
        .filter_map(|t| {
            let kind = subs::Kind::of(t)?;
            Some(SubtitleTrackInfo {
                id: t.id,
                format: format_name(kind).to_string(),
                extension: kind.extension().to_string(),
                language: t.shown_language().to_string(),
                name: t.name.clone(),
                default_output_path: default_output_beside(file, t.id, kind)
                    .to_string_lossy()
                    .into_owned(),
            })
        })
        .collect();
    Ok(InspectTracksResult {
        path: file.to_string_lossy().into_owned(),
        truncated_warning,
        tracks,
    })
}

/// Extract track `req.track_id` in memory and write it to `req.output` without silent overwrite.
pub fn extract_track(req: &ExtractRequest) -> Result<ExtractResult, String> {
    let (r, layout) =
        mkv::open(&req.file).map_err(|e| format!("reading {}: {e}", req.file.display()))?;
    let truncated_warning = layout.truncated.map(|t| t.warning(&req.file));
    let track = pick_track(&layout.tracks, Some(req.track_id)).map_err(|e| format!("{e:#}"))?;
    // Built in memory, then written in one go: a failed extraction leaves no partial file behind.
    let mut buf = Vec::new();
    let done = subs::extract(&r, &layout, track, false, &mut buf).map_err(|e| {
        format!(
            "extracting track {} of {}: {e}",
            track.id,
            req.file.display()
        )
    })?;
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .create_new(!req.overwrite)
        .open(&req.output)
        .map_err(|e| format!("creating {}: {e}", req.output.display()))?;
    f.write_all(&buf)
        .map_err(|e| format!("writing {}: {e}", req.output.display()))?;
    Ok(ExtractResult {
        track_id: track.id,
        events: done.events,
        output: req.output.to_string_lossy().into_owned(),
        truncated_warning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{copied, cut, fixture};

    #[test]
    fn inspect_subtitle_tracks_lists_formats_languages_names_and_default_paths() {
        let multi = fixture("multi.mkv");
        let res = inspect_subtitle_tracks(&multi).unwrap();
        assert_eq!(res.path, multi.to_string_lossy());
        assert_eq!(res.truncated_warning, None);
        assert_eq!(res.tracks.len(), 3);

        let parent = multi.parent().unwrap();
        assert_eq!(
            res.tracks[0],
            SubtitleTrackInfo {
                id: 1,
                format: "ASS".into(),
                extension: "ass".into(),
                language: "en".into(),
                name: Some("English Full".into()),
                default_output_path: parent
                    .join("multi.track1.ass")
                    .to_string_lossy()
                    .into_owned(),
            }
        );
        assert_eq!(
            res.tracks[1],
            SubtitleTrackInfo {
                id: 2,
                format: "ASS".into(),
                extension: "ass".into(),
                language: "en".into(),
                name: Some("English Signs".into()),
                default_output_path: parent
                    .join("multi.track2.ass")
                    .to_string_lossy()
                    .into_owned(),
            }
        );
        assert_eq!(
            res.tracks[2],
            SubtitleTrackInfo {
                id: 3,
                format: "SRT".into(),
                extension: "srt".into(),
                language: "ja".into(),
                name: None,
                default_output_path: parent
                    .join("multi.track3.srt")
                    .to_string_lossy()
                    .into_owned(),
            }
        );

        let ssa = inspect_subtitle_tracks(&fixture("ssa.mkv")).unwrap();
        assert_eq!(ssa.tracks.len(), 1);
        assert_eq!(ssa.tracks[0].format, "SSA");
        assert_eq!(ssa.tracks[0].extension, "ssa");

        // audio.mkv has only audio tracks: zero text subtitle tracks.
        let no_subs = inspect_subtitle_tracks(&fixture("audio.mkv")).unwrap();
        assert_eq!(no_subs.tracks, [] as [SubtitleTrackInfo; 0]);

        // Missing file returns Err.
        let missing = inspect_subtitle_tracks(&fixture("does-not-exist.mkv"));
        assert!(missing.is_err());
    }

    #[test]
    fn inspect_subtitle_tracks_reports_truncated_warning() {
        let (_dir, path) = copied("ass-plain.mkv");
        let full = std::fs::metadata(&path).unwrap().len();
        cut(&path, full - 1);
        let res = inspect_subtitle_tracks(&path).unwrap();
        assert!(
            res.truncated_warning
                .as_deref()
                .is_some_and(|w| w.contains("truncated"))
        );
        assert_eq!(res.tracks.len(), 1);
    }

    #[test]
    fn extract_track_writes_exact_bytes_and_enforces_overwrite_guard() {
        let dir = tempfile::tempdir().unwrap();

        let ass_out = dir.path().join("out.ass");
        let ass_res = extract_track(&ExtractRequest {
            file: fixture("ass-plain.mkv"),
            track_id: 0,
            output: ass_out.clone(),
            overwrite: false,
        })
        .unwrap();
        assert!(ass_res.events > 0);
        assert_eq!(ass_res.track_id, 0);
        assert_eq!(ass_res.output, ass_out.to_string_lossy());
        assert_eq!(
            std::fs::read(&ass_out).unwrap(),
            std::fs::read(fixture("expected/ass-plain.track0.ass")).unwrap()
        );

        let srt_out = dir.path().join("out.srt");
        let srt_res = extract_track(&ExtractRequest {
            file: fixture("srt.mkv"),
            track_id: 0,
            output: srt_out.clone(),
            overwrite: false,
        })
        .unwrap();
        assert!(srt_res.events > 0);
        assert_eq!(
            std::fs::read(&srt_out).unwrap(),
            std::fs::read(fixture("expected/srt.track0.srt")).unwrap()
        );

        // Overwrite guard when file already exists.
        std::fs::write(&srt_out, b"keep me").unwrap();
        let blocked = extract_track(&ExtractRequest {
            file: fixture("srt.mkv"),
            track_id: 0,
            output: srt_out.clone(),
            overwrite: false,
        });
        assert!(blocked.is_err());
        assert_eq!(std::fs::read(&srt_out).unwrap(), b"keep me");

        // Succeeds when overwrite == true.
        let allowed = extract_track(&ExtractRequest {
            file: fixture("srt.mkv"),
            track_id: 0,
            output: srt_out.clone(),
            overwrite: true,
        });
        assert!(allowed.is_ok());
        assert_eq!(
            std::fs::read(&srt_out).unwrap(),
            std::fs::read(fixture("expected/srt.track0.srt")).unwrap()
        );

        // Nonexistent track ID fails.
        let bad_id = extract_track(&ExtractRequest {
            file: fixture("multi.mkv"),
            track_id: 99,
            output: dir.path().join("bad.ass"),
            overwrite: false,
        });
        assert!(bad_id.is_err());

        // Non-text track (video track 0 in multi.mkv) fails.
        let video_track = extract_track(&ExtractRequest {
            file: fixture("multi.mkv"),
            track_id: 0,
            output: dir.path().join("video.ass"),
            overwrite: false,
        });
        assert!(video_track.is_err());
    }

    #[test]
    fn default_output_helpers_preserve_cli_and_beside_paths() {
        let p = Path::new("/media/Show/Episode 01.mkv");
        assert_eq!(
            default_filename(p, 2, subs::Kind::Ass),
            "Episode 01.track2.ass"
        );
        assert_eq!(
            default_output_beside(p, 2, subs::Kind::Ass),
            PathBuf::from("/media/Show/Episode 01.track2.ass")
        );
        assert_eq!(
            default_output_beside(Path::new("Episode 01.mkv"), 1, subs::Kind::Srt),
            PathBuf::from("Episode 01.track1.srt")
        );
    }

    #[test]
    fn pick_track_selects_explicit_or_single_and_rejects_ambiguous_or_none() {
        let (_, multi) = mkv::open(&fixture("multi.mkv")).unwrap();
        assert_eq!(pick_track(&multi.tracks, Some(2)).unwrap().id, 2);
        assert!(pick_track(&multi.tracks, Some(99)).is_err());
        assert!(pick_track(&multi.tracks, None).is_err());

        let (_, single) = mkv::open(&fixture("ass-plain.mkv")).unwrap();
        assert_eq!(pick_track(&single.tracks, None).unwrap().id, 0);

        let (_, audio) = mkv::open(&fixture("audio.mkv")).unwrap();
        assert!(pick_track(&audio.tracks, None).is_err());
    }
}
