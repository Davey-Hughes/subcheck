//! Subtitle track inspection and extraction shared by CLI and GUI.

use std::fs::{self, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use crate::apply::keep_owner_and_mode;
use crate::ebml::Reader;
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

/// Write `bytes`, a track extracted from `source`, to `output`, for the CLI and the GUIs alike.
///
/// Refused when `output` is `source` itself under any name, a symlink or a hard link to it
/// included: the two are compared by device and inode, not by path. Without that, an output box
/// left pointing at the MKV swaps the video for its subtitles.
///
/// Without `overwrite` an existing name is refused, a symlink that points nowhere included, and a
/// write that fails takes the file it began away with it. With `overwrite` the bytes go to a
/// temporary file beside the target that is then renamed over it, so a write that fails (a full
/// disk) leaves the old file whole. A symlinked `output` keeps its link: the file it points at is
/// the one replaced (a link that points nowhere is replaced itself). The new file takes the old
/// one's owner, group and permission bits as far as whoever runs this may give them, as apply's
/// does, but it is a new file: another hard link to the old one keeps the old contents.
///
/// An old file this user may not write to is refused, though a rename asks only for the folder:
/// read-only is how a file is kept from being replaced. The other way about, a file they may write
/// to in a folder that refuses the temporary file is written in place, and there a write that
/// fails does lose the old contents. Something that is not a regular file (a FIFO, `/dev/stdout`)
/// has nothing to replace and is written in place too.
pub fn write_output(
    source: &Reader,
    output: &Path,
    bytes: &[u8],
    overwrite: bool,
) -> io::Result<()> {
    write_output_with(source, output, overwrite, |f| f.write_all(bytes))
}

/// [`write_output`], with the writing itself handed in so that a test can make it fail part way.
fn write_output_with(
    source: &Reader,
    output: &Path,
    overwrite: bool,
    write: impl Fn(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let existing = fs::metadata(output).ok();
    if let Some(meta) = &existing {
        let src = source.metadata()?;
        if (meta.dev(), meta.ino()) == (src.dev(), src.ino()) {
            return Err(io::Error::other(
                "it is the MKV the track is read from, which is left alone",
            ));
        }
    }
    if !overwrite || existing.as_ref().is_some_and(|meta| !meta.is_file()) {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .create_new(!overwrite)
            .open(output)?;
        let written = write(&mut f);
        if written.is_err() && !overwrite {
            // `create_new` made this file, so taking it away loses nothing that was there before.
            drop(f);
            let _ = fs::remove_file(output);
        }
        return written;
    }
    // `rename` replaces a symlink rather than what it points at, so the link is followed here.
    let target = if existing.is_some() {
        let target = fs::canonicalize(output)?;
        // Opened only to be refused where writing to it would be: nothing is written through it.
        OpenOptions::new().write(true).open(&target)?;
        target
    } else {
        output.to_path_buf()
    };
    if replace_whole(&target, existing.as_ref(), &write)? {
        return Ok(());
    }
    // In place, then: the target itself may be written to. One that is not there is tried the same
    // way for its error, which names no temporary file.
    let mut f = OpenOptions::new()
        .write(true)
        .create(existing.is_none())
        .truncate(true)
        .open(&target)?;
    write(&mut f)
}

/// Write a temporary file beside `target` and rename it over `target`, with the owner and mode of
/// the `existing` file there. `false`, with `target` as it was, when the folder refuses the
/// temporary file or its rename. A write that fails is an error whatever its kind: the caller
/// answers `false` by emptying `target`, which a failed write must leave whole.
fn replace_whole(
    target: &Path,
    existing: Option<&fs::Metadata>,
    write: impl Fn(&mut dyn Write) -> io::Result<()>,
) -> io::Result<bool> {
    // No new file of ours there, no rename over someone else's (the sticky bit), or no folder.
    let refused = |e: &io::Error| {
        matches!(
            e.kind(),
            io::ErrorKind::PermissionDenied
                | io::ErrorKind::ReadOnlyFilesystem
                | io::ErrorKind::NotFound
        )
    };
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    // In the target's own directory, so the rename never crosses a filesystem. Asking for 0666
    // leaves the mode to the umask, as creating the output directly does.
    let made = tempfile::Builder::new()
        .prefix(".subcheck-extract-")
        .permissions(Permissions::from_mode(0o666))
        .tempfile_in(dir);
    let mut temp = match made {
        Ok(temp) => temp,
        Err(e) if refused(&e) => return Ok(false),
        Err(e) => return Err(e),
    };
    write(&mut temp)?;
    if let Some(meta) = existing {
        // Best effort: a filesystem with no modes to set (exFAT) must not fail the extraction.
        let made = temp.as_file().metadata()?;
        let _ = keep_owner_and_mode(temp.as_file(), &made, meta);
    }
    match temp.persist(target) {
        Ok(_) => Ok(true),
        Err(e) if refused(&e.error) => Ok(false),
        Err(e) => Err(e.error),
    }
}

/// Extract track `req.track_id` in memory and write it to `req.output` ([`write_output`]): never
/// over `req.file` itself, and over another existing file only when `req.overwrite` is set.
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
    write_output(&r, &req.output, &buf, req.overwrite)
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

    /// A source to hand `write_output`, and a directory of the test's own to write in.
    fn source_and_dir() -> (Reader, tempfile::TempDir) {
        let (r, _) = mkv::open(&fixture("srt.mkv")).unwrap();
        (r, tempfile::tempdir().unwrap())
    }

    /// The names in `dir`, sorted: what a write left behind.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Writes half of a line, then fails as a full disk would.
    fn half_then_full(f: &mut dyn Write) -> io::Result<()> {
        f.write_all(b"half a li")?;
        Err(io::Error::other("no space left"))
    }

    #[test]
    fn extract_track_never_writes_over_the_mkv_it_reads() {
        let (_dir, mkv_path) = copied("srt.mkv");
        let dir = mkv_path.parent().unwrap();
        let video = fs::read(&mkv_path).unwrap();
        let link = dir.join("link.srt");
        std::os::unix::fs::symlink(&mkv_path, &link).unwrap();
        let hard = dir.join("hard.srt");
        fs::hard_link(&mkv_path, &hard).unwrap();

        for output in [&mkv_path, &link, &hard] {
            for overwrite in [true, false] {
                let err = extract_track(&ExtractRequest {
                    file: mkv_path.clone(),
                    track_id: 0,
                    output: output.clone(),
                    overwrite,
                })
                .unwrap_err();
                // Not "File exists": that would send the CLI's reader to `--force`.
                assert!(
                    err.contains("the MKV the track is read from"),
                    "{}: {err}",
                    output.display()
                );
                assert_eq!(fs::read(&mkv_path).unwrap(), video, "{}", output.display());
            }
        }
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(names(dir), ["hard.srt", "link.srt", "srt.mkv"]);
    }

    #[test]
    fn a_failed_overwrite_leaves_the_old_file_whole() {
        let (r, dir) = source_and_dir();
        let out = dir.path().join("out.srt");
        fs::write(&out, b"the old lines").unwrap();

        let err = write_output_with(&r, &out, true, half_then_full).unwrap_err();
        assert_eq!(err.to_string(), "no space left");
        assert_eq!(fs::read(&out).unwrap(), b"the old lines");
        assert_eq!(names(dir.path()), ["out.srt"], "the temporary file stayed");
    }

    #[test]
    fn a_failed_first_write_leaves_no_file() {
        let (r, dir) = source_and_dir();
        let out = dir.path().join("out.srt");

        for overwrite in [false, true] {
            let err = write_output_with(&r, &out, overwrite, half_then_full).unwrap_err();
            assert_eq!(err.to_string(), "no space left");
            assert_eq!(names(dir.path()), [] as [&str; 0], "overwrite {overwrite}");
        }
    }

    #[test]
    fn overwrite_replaces_the_file_and_keeps_its_mode() {
        let (r, dir) = source_and_dir();
        let out = dir.path().join("out.srt");
        fs::write(&out, b"the old lines").unwrap();
        fs::set_permissions(&out, Permissions::from_mode(0o600)).unwrap();
        // Another name for the old file: it is replaced, not rewritten, so this keeps the old lines.
        let kept = dir.path().join("kept.srt");
        fs::hard_link(&out, &kept).unwrap();

        write_output(&r, &out, b"the new lines", true).unwrap();
        assert_eq!(fs::read(&out).unwrap(), b"the new lines");
        assert_eq!(fs::metadata(&out).unwrap().mode() & 0o7777, 0o600);
        assert_eq!(fs::read(&kept).unwrap(), b"the old lines");
        assert_eq!(names(dir.path()), ["kept.srt", "out.srt"]);

        // A name that is not there yet is made with the mode the umask gives any new file.
        let fresh = dir.path().join("fresh.srt");
        write_output(&r, &fresh, b"the new lines", true).unwrap();
        let plain = dir.path().join("plain.srt");
        fs::write(&plain, b"").unwrap();
        assert_eq!(
            fs::metadata(&fresh).unwrap().mode(),
            fs::metadata(&plain).unwrap().mode()
        );
    }

    /// An owner and group to give a file that are not the ones a new file gets: any at all as root,
    /// else a group of ours other than `meta`'s. `None` when there is none.
    fn others(meta: &fs::Metadata) -> Option<(u32, u32)> {
        if rustix::process::geteuid().is_root() {
            return Some((12_345, 23_456));
        }
        let groups = rustix::process::getgroups().unwrap();
        let group = groups.iter().find(|g| g.as_raw() != meta.gid())?;
        Some((meta.uid(), group.as_raw()))
    }

    #[test]
    fn overwrite_keeps_the_files_owner_and_group() {
        let (r, dir) = source_and_dir();
        let out = dir.path().join("out.srt");
        fs::write(&out, b"the old lines").unwrap();
        let Some((user, group)) = others(&fs::metadata(&out).unwrap()) else {
            eprintln!("skipped: no second group to give a file to");
            return;
        };
        std::os::unix::fs::chown(&out, Some(user), Some(group)).unwrap();
        fs::set_permissions(&out, Permissions::from_mode(0o640)).unwrap();

        write_output(&r, &out, b"the new lines", true).unwrap();
        let meta = fs::metadata(&out).unwrap();
        assert_eq!(fs::read(&out).unwrap(), b"the new lines");
        // A media server that reads the file through its group still can.
        assert_eq!((meta.uid(), meta.gid()), (user, group));
        assert_eq!(meta.mode() & 0o7777, 0o640);
    }

    #[test]
    fn overwrite_leaves_a_read_only_file_alone() {
        if rustix::process::geteuid().is_root() {
            eprintln!("skipped: root may write to a read-only file");
            return;
        }
        let (r, dir) = source_and_dir();
        let out = dir.path().join("out.srt");
        fs::write(&out, b"the old lines").unwrap();
        fs::set_permissions(&out, Permissions::from_mode(0o444)).unwrap();

        let err = write_output(&r, &out, b"the new lines", true).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&out).unwrap(), b"the old lines");
        assert_eq!(names(dir.path()), ["out.srt"]);
    }

    #[test]
    fn a_folder_that_takes_no_new_file_has_its_writable_one_written_in_place() {
        if rustix::process::geteuid().is_root() {
            eprintln!("skipped: root may write in any folder");
            return;
        }
        let (r, dir) = source_and_dir();
        let shut = dir.path().join("shut");
        fs::create_dir(&shut).unwrap();
        let out = shut.join("out.srt");
        fs::write(&out, b"the old lines, longer than the new").unwrap();
        fs::set_permissions(&shut, Permissions::from_mode(0o555)).unwrap();

        let written = write_output(&r, &out, b"the new lines", true);
        let missing = write_output(&r, &shut.join("fresh.srt"), b"the new lines", true);
        // Opened again before anything is asserted, or the folder could not be cleared away.
        fs::set_permissions(&shut, Permissions::from_mode(0o755)).unwrap();
        written.unwrap();
        assert_eq!(fs::read(&out).unwrap(), b"the new lines");
        // A name the folder has not got cannot be made, and the error is about that name.
        let err = missing.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(!err.to_string().contains(".subcheck-extract-"), "{err}");
        assert_eq!(names(&shut), ["out.srt"]);
    }

    #[test]
    fn a_write_refused_part_way_is_not_tried_again_over_the_old_file() {
        let (r, dir) = source_and_dir();
        let out = dir.path().join("out.srt");
        fs::write(&out, b"the old lines").unwrap();

        // The kinds a folder's own refusal has, from the writing instead.
        for kind in [
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::ReadOnlyFilesystem,
            io::ErrorKind::NotFound,
        ] {
            let err = write_output_with(&r, &out, true, |f| {
                f.write_all(b"half a li")?;
                Err(kind.into())
            })
            .unwrap_err();
            assert_eq!(err.kind(), kind);
            assert_eq!(fs::read(&out).unwrap(), b"the old lines", "{kind:?}");
            assert_eq!(names(dir.path()), ["out.srt"]);
        }
    }

    #[test]
    fn a_symlinked_output_keeps_its_link() {
        let (r, dir) = source_and_dir();
        let real = dir.path().join("real.srt");
        fs::write(&real, b"the old lines").unwrap();
        let link = dir.path().join("link.srt");
        std::os::unix::fs::symlink("real.srt", &link).unwrap();
        let nowhere = dir.path().join("nowhere.srt");
        std::os::unix::fs::symlink("gone.srt", &nowhere).unwrap();

        // Without overwrite a link is a name that exists, wherever it points.
        for output in [&link, &nowhere] {
            let err = write_output(&r, output, b"the new lines", false).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        }
        assert_eq!(fs::read(&real).unwrap(), b"the old lines");
        assert!(fs::symlink_metadata(&nowhere).unwrap().is_symlink());

        // With it, the file the link points at is replaced and the link stands.
        write_output(&r, &link, b"the new lines", true).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read(&real).unwrap(), b"the new lines");

        // A link that points nowhere has no file to replace, so it becomes the file.
        write_output(&r, &nowhere, b"the new lines", true).unwrap();
        assert!(fs::symlink_metadata(&nowhere).unwrap().is_file());
        assert_eq!(fs::read(&nowhere).unwrap(), b"the new lines");
        assert_eq!(
            names(dir.path()),
            ["link.srt", "nowhere.srt", "real.srt"],
            "gone.srt was made, or a temporary file stayed"
        );
    }

    #[test]
    fn a_fifo_is_written_to_rather_than_replaced() {
        use std::io::Read;
        use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};

        let (r, dir) = source_and_dir();
        let fifo = dir.path().join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        // Opened first and without blocking, so the write below finds a reader and cannot hang.
        let mut reader = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)
            .unwrap();

        write_output(&r, &fifo, b"the new lines", true).unwrap();
        assert!(fs::metadata(&fifo).unwrap().file_type().is_fifo());
        let mut got = String::new();
        reader.read_to_string(&mut got).unwrap();
        assert_eq!(got, "the new lines");
        assert_eq!(names(dir.path()), ["pipe"]);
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
