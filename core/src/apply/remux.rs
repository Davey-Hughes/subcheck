//! The remux: the mkvmerge command that rebuilds a file with some subtitle tracks replaced, each in
//! its original place with its original properties, and running it.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::io;
#[cfg(not(target_family = "wasm"))]
use std::os::{
    fd::{AsRawFd, BorrowedFd},
    unix::process::CommandExt,
};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::Thread;
use std::time::Duration;

#[cfg(not(target_family = "wasm"))]
use rustix::io::{FdFlags, fcntl_setfd};
use serde::Deserialize;

use super::exact::Output;
use super::verify::{Language, Languages};
use crate::ebml;
use crate::group;
use crate::mkv::{self, Encoding, Layout, Track};

/// A track taken from a file of its own: its mkvmerge ID in the original, the patched file, its own
/// tags as mkvmerge's XML, if it has any (mkvmerge drops a left-out track's tags), and its format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replacement {
    pub id: usize,
    pub file: PathBuf,
    pub tags: Option<PathBuf>,
    pub output: Output,
}

/// mkvmerge's arguments for remuxing `original` (whose layout is `layout`) to `output`, with each
/// track of `replaced` taken from its file instead, in its language as mkvmerge read it
/// (`languages`, by UID; as the file has it for a track not there).
pub fn args(
    original: &Path,
    layout: &Layout,
    replaced: &[Replacement],
    languages: &Languages,
    output: &Path,
) -> Vec<OsString> {
    let mut out: Vec<OsString> = vec![
        "--quiet".into(),
        "-o".into(),
        output.into(),
        "--timestamp-scale".into(),
        SCALE.to_string().into(),
    ];
    if replaced.iter().any(|r| r.output == Output::Mks) {
        // mkvmerge otherwise trims whitespace even from ASS packets in a Matroska input.
        out.extend([
            "--engage".into(),
            "keep_whitespaces_in_text_subtitles".into(),
        ]);
    }
    if let Some(uid) = &layout.segment_uid {
        out.push("--segment-uid".into());
        out.push(hex(uid).into());
    }
    let copied: Vec<&Track> = layout
        .tracks
        .iter()
        .filter(|t| !replaced.iter().any(|r| r.id == t.id))
        .collect();
    // Putting copied audio into laces can replace irregular frame times with a regular cadence.
    // The switch is global, so only use it when every copied track already forbids lacing.
    if copied.iter().any(|t| t.kind == mkv::TRACK_TYPE_AUDIO)
        && copied.iter().all(|t| !t.lacing_allowed)
    {
        out.push("--disable-lacing".into());
    }
    let ids: Vec<String> = replaced.iter().map(|r| r.id.to_string()).collect();
    out.push("--subtitle-tracks".into());
    out.push(format!("!{}", ids.join(",")).into());
    for track in copied {
        if let Some(method) = copied_compression(&track.encodings) {
            out.push("--compression".into());
            out.push(format!("{}:{method}", track.id).into());
        }
    }
    out.push(original.into());
    for r in replaced {
        let track = &layout.tracks[r.id];
        for (option, value) in track_options(track, languages.get(&track.uid)) {
            out.push(option.into());
            out.push(format!("0:{value}").into());
        }
        match r.output {
            Output::Text(early) => {
                out.extend(["--sub-charset".into(), "0:UTF-8".into()]);
                if early.ms != 0 {
                    out.extend(["--sync".into(), format!("0:{}", early.ms).into()]);
                }
            }
            Output::Mks => out.extend(
                [
                    "--subtitle-tracks",
                    "0",
                    "--no-audio",
                    "--no-video",
                    "--no-buttons",
                    "--no-attachments",
                    "--no-chapters",
                    "--no-global-tags",
                    "--no-track-tags",
                    "--regenerate-track-uids",
                ]
                .map(OsString::from),
            ),
        }
        if let Some(tags) = &r.tags {
            out.push("--tags".into());
            let mut value = OsString::from("0:");
            value.push(tags);
            out.push(value);
        }
        out.push((&r.file).into());
    }
    let order: Vec<String> = layout
        .tracks
        .iter()
        .map(|t| match replaced.iter().position(|r| r.id == t.id) {
            Some(i) => format!("{}:0", i + 1),
            None => format!("0:{}", t.id),
        })
        .collect();
    out.push("--track-order".into());
    out.push(order.join(",").into());
    out
}

/// Override mkvmerge's codec defaults only when its options can express the original encoding.
pub(super) fn copied_compression(encodings: &[mkv::ContentEncoding]) -> Option<&'static str> {
    match encodings {
        [] => Some("none"),
        [
            mkv::ContentEncoding {
                order: 0,
                scope: mkv::SCOPE_FRAMES,
                encoding: Encoding::Zlib,
            },
        ] => Some("zlib"),
        _ => None,
    }
}

/// Bytes as lowercase hex, the way mkvmerge takes a segment UID.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The remux's TimestampScale, which [`args`] sets: mkvmerge's default (every mkvmerge version
/// checked remuxes a file at 100 µs to 1 ms without it), so that the plan can count on it. The
/// check reads the remux's own.
pub const SCALE: u64 = 1_000_000;

/// A replaced track's properties, as mkvmerge options for its file's track 0; its language as
/// mkvmerge read it (`read_as`), which mkvmerge takes where it may refuse the file's own (`xyz`).
fn track_options(t: &Track, read_as: Option<&Language>) -> Vec<(&'static str, String)> {
    let yes = |b: bool| if b { "yes" } else { "no" }.to_string();
    let language = match read_as {
        Some(Language::Bcp47(tag) | Language::Iso639_2(tag)) => tag.clone(),
        None => t.shown_language().to_string(),
    };
    let mut out = vec![("--language", language)];
    if let Some(name) = &t.name {
        out.push(("--track-name", name.clone()));
    }
    out.push(("--default-track-flag", yes(t.default)));
    out.push(("--forced-display-flag", yes(t.forced)));
    let f = &t.flags;
    for (option, flag) in [
        ("--track-enabled-flag", f.enabled),
        ("--hearing-impaired-flag", f.hearing_impaired),
        ("--visual-impaired-flag", f.visual_impaired),
        ("--text-descriptions-flag", f.text_descriptions),
        ("--original-flag", f.original),
        ("--commentary-flag", f.commentary),
    ] {
        if let Some(b) = flag {
            out.push((option, yes(b)));
        }
    }
    let zlib = t
        .encodings
        .iter()
        .any(|e| e.encoding == Encoding::Zlib && e.scope & mkv::SCOPE_FRAMES != 0);
    out.push(("--compression", if zlib { "zlib" } else { "none" }.into()));
    out
}

/// The simple tags mkvmerge writes for every track's statistics: left out of what is carried over,
/// since it writes new ones.
pub const STATISTICS: &[&str] = &[
    "BPS",
    "DURATION",
    "NUMBER_OF_FRAMES",
    "NUMBER_OF_BYTES",
    "_STATISTICS_WRITING_APP",
    "_STATISTICS_WRITING_DATE_UTC",
    "_STATISTICS_TAGS",
];

/// The tags of the track with UID `uid` in the Tags element `data` (at `base`), as mkvmerge's tags
/// XML for `--tags` (`None` when there are none, mkvmerge's statistics left out), and what may not
/// carry over exactly. They are carried as text, and nothing checks them afterwards: a value that
/// is not plain UTF-8 text, or a tag that also targets something else, is noted instead.
pub fn track_tags_xml(
    data: &[u8],
    base: u64,
    uid: u64,
) -> ebml::Result<(Option<String>, BTreeSet<&'static str>)> {
    let mut tags = String::new();
    let mut notes = BTreeSet::new();
    for (id, at, tag) in ebml::children(data, base)? {
        if id != mkv::TAG {
            continue;
        }
        let kids = ebml::children(tag, at)?;
        let mut targets = String::new();
        let (mut ours, mut others) = (false, false);
        // Noted only if something of this tag is carried.
        let mut odd = BTreeSet::new();
        for (cid, cat, v) in &kids {
            if *cid != mkv::TARGETS {
                continue;
            }
            for (tid, _, tv) in ebml::children(v, *cat)? {
                match tid {
                    mkv::TAG_TRACK_UID if ebml::uint(tv) == uid => ours = true,
                    mkv::TARGET_TYPE_VALUE => {
                        let _ = write!(
                            targets,
                            "<TargetTypeValue>{}</TargetTypeValue>",
                            ebml::uint(tv)
                        );
                    }
                    mkv::TARGET_TYPE => {
                        let _ = write!(targets, "<TargetType>{}</TargetType>", text(tv, &mut odd));
                    }
                    mkv::CRC32 | mkv::VOID => {}
                    // Another track, an edition, a chapter or an attachment.
                    _ => others = true,
                }
            }
        }
        if !ours {
            continue;
        }
        if others {
            odd.insert("a tag also targets something else");
        }
        let mut simples = String::new();
        for (cid, cat, v) in &kids {
            if *cid == mkv::SIMPLE_TAG {
                simples += &simple_xml(v, *cat, true, &mut odd)?;
            }
        }
        if !simples.is_empty() {
            let _ = writeln!(tags, "<Tag><Targets>{targets}</Targets>{simples}</Tag>");
            notes.extend(odd);
        }
    }
    let xml =
        (!tags.is_empty()).then(|| format!("<?xml version=\"1.0\"?>\n<Tags>\n{tags}</Tags>\n"));
    Ok((xml, notes))
}

/// One SimpleTag as XML; at the `top` level, nothing for one of mkvmerge's statistics. What may
/// not carry exactly goes to `notes` only when it is written.
fn simple_xml(
    data: &[u8],
    base: u64,
    top: bool,
    notes: &mut BTreeSet<&'static str>,
) -> ebml::Result<String> {
    let mut name = String::new();
    let mut rest = String::new();
    let mut odd = BTreeSet::new();
    for (id, at, v) in ebml::children(data, base)? {
        match id {
            mkv::TAG_NAME => name = text(v, &mut odd),
            mkv::TAG_STRING => {
                let _ = write!(rest, "<String>{}</String>", text(v, &mut odd));
            }
            mkv::TAG_BINARY => {
                let _ = write!(rest, "<Binary format=\"hex\">{}</Binary>", hex(v));
            }
            mkv::TAG_LANGUAGE => {
                let _ = write!(rest, "<TagLanguage>{}</TagLanguage>", text(v, &mut odd));
            }
            mkv::TAG_LANGUAGE_BCP47 => {
                let _ = write!(
                    rest,
                    "<TagLanguageIETF>{}</TagLanguageIETF>",
                    text(v, &mut odd)
                );
            }
            mkv::TAG_DEFAULT => {
                let _ = write!(rest, "<DefaultLanguage>{}</DefaultLanguage>", ebml::uint(v));
            }
            mkv::SIMPLE_TAG => rest += &simple_xml(v, at, false, &mut odd)?,
            mkv::CRC32 | mkv::VOID => {}
            _ => {
                odd.insert("a tag has an element mkvmerge's XML cannot hold");
            }
        }
    }
    if top && STATISTICS.contains(&name.as_str()) {
        return Ok(String::new());
    }
    notes.extend(odd);
    Ok(format!("<Simple><Name>{name}</Name>{rest}</Simple>"))
}

/// A string element's value for XML, escaped: up to its first NUL, as Matroska reads a string.
/// Text that XML would not give back as it is (not UTF-8, a CR) is noted.
fn text(v: &[u8], notes: &mut BTreeSet<&'static str>) -> String {
    let v = &v[..v.iter().position(|&b| b == 0).unwrap_or(v.len())];
    match std::str::from_utf8(v) {
        Ok(s) if !s.contains('\r') => xml(s),
        _ => {
            notes.insert("a tag value is not plain UTF-8 text");
            xml(&String::from_utf8_lossy(v))
        }
    }
}

/// Text for XML.
fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Run `program` (mkvmerge) with `args`. Its own process group, registered with [`group`], so a
/// signal that ends subcheck ends it too. Ok with mkvmerge's warnings (exit 1), if any; an error
/// with what it said otherwise.
pub fn run(program: &OsStr, args: &[OsString]) -> Result<Option<String>, String> {
    warnings(&output(program, args)?)
}

/// An mkvmerge's version, as `--version` gives it: major and minor (`v82.0`, `v74.0.0`, `v9.8.0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32);

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.0, self.1)
    }
}

/// The oldest mkvmerge that takes what [`args`] gives it for any remux: 65.0.0 gave
/// `--default-track-flag` and `--forced-display-flag` those names and added
/// `--track-enabled-flag` (MKVToolNix's NEWS.md). An older one fails every file on an option it
/// takes for a file name.
pub const OLDEST: Version = Version(65, 0);

/// The oldest that takes a track written as `.mks` ([`Output::Mks`]): `--regenerate-track-uids`
/// came with 84.0 (and the `keep_whitespaces_in_text_subtitles` hack with 74.0.0).
pub const OLDEST_FOR_MKS: Version = Version(84, 0);

/// `program`'s version, which must be there to run: `None` for one that says it in no way known
/// (a wrapper, say), which is then tried as it is.
pub fn version(program: &OsStr) -> Result<Option<Version>, String> {
    let out = output(program, &["--version".into()])?;
    warnings(&out)?;
    Ok(read_version(&String::from_utf8_lossy(&out.stdout)))
}

/// The version in `mkvmerge --version`'s output: `mkvmerge v82.0 ('I'm The President') 64-bit`.
fn read_version(said: &str) -> Option<Version> {
    let mut numbers = said
        .strip_prefix("mkvmerge v")?
        .split(|c: char| !c.is_ascii_digit())
        .map(str::parse);
    Some(Version(numbers.next()?.ok()?, numbers.next()?.ok()?))
}

/// Why `version` of mkvmerge cannot make a remux, one with a `.mks` replacement if `mks`. `Ok`
/// for a version that is not known.
pub fn too_old(version: Option<Version>, mks: bool) -> Result<(), String> {
    let Some(version) = version else {
        return Ok(());
    };
    if version < OLDEST {
        return Err(format!(
            "mkvmerge {version} is too old: apply needs {OLDEST} or later (for \
             --default-track-flag)"
        ));
    }
    if mks && version < OLDEST_FOR_MKS {
        return Err(format!(
            "mkvmerge {version} is too old for this file: a track written as .mks needs \
             {OLDEST_FOR_MKS} or later (for --regenerate-track-uids)"
        ));
    }
    Ok(())
}

/// How [`run_until`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ran {
    /// To its end: mkvmerge's warnings (exit 1), if any, as [`run`] gives them.
    Done(Option<String>),
    /// Killed, since `cancel` became true: what it had written of its output is still there.
    Cancelled,
}

/// How often [`watched`] looks at `cancel` while mkvmerge runs.
const WATCH: Duration = Duration::from_millis(50);

/// Ends the thread that watches for a cancel ([`watched`]) when it is dropped.
struct Watched<'a> {
    ended: &'a AtomicBool,
    watching: &'a Thread,
}

impl Drop for Watched<'_> {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::Release);
        self.watching.unpark();
    }
}

/// Run `work` with a [`group::CancelScope`] that is cancelled when `cancel` becomes true: a flag
/// someone else sets, where a scope kills only when it is told to, so a thread watches the flag
/// for as long as `work` runs.
fn watched<T>(
    cancel: &AtomicBool,
    work: impl FnOnce(&group::CancelScope) -> T,
) -> Result<T, String> {
    let scope = group::CancelScope::new();
    let ended = AtomicBool::new(false);
    std::thread::scope(|s| {
        let watching = std::thread::Builder::new()
            .name("apply-cancel".into())
            .spawn_scoped(s, || {
                while !ended.load(Ordering::Acquire) {
                    if cancel.load(Ordering::Acquire) {
                        scope.cancel();
                        return;
                    }
                    std::thread::park_timeout(WATCH);
                }
            })
            .map_err(|e| format!("starting the thread that watches for a cancel: {e}"))?;
        // Dropped by a panic in `work` too: the panic waits here for the thread, which would
        // otherwise wait for a cancel that may never come.
        let _watched = Watched {
            ended: &ended,
            watching: watching.thread(),
        };
        Ok(work(&scope))
    })
}

/// Run `program` (mkvmerge) with `args` as [`run`] does, and kill its group when `cancel` becomes
/// true ([`watched`]). mkvmerge keeps `lock` open until it ends, so a lock on that file lasts as
/// long as it writes, whatever became of subcheck.
#[cfg(not(target_family = "wasm"))]
pub fn run_until(
    program: &OsStr,
    args: &[OsString],
    lock: Option<BorrowedFd<'_>>,
    cancel: &AtomicBool,
) -> Result<Ran, String> {
    // Asked here too: the thread could let one cancelled already start before it looks.
    if cancel.load(Ordering::Acquire) {
        return Ok(Ran::Cancelled);
    }
    let mut mkvmerge = Command::new(program);
    mkvmerge.args(args);
    if let Some(lock) = lock.map(|fd| fd.as_raw_fd()) {
        // In the child, which has a descriptor table of its own: cleared in subcheck, every other
        // command started meanwhile would keep the lock too.
        // SAFETY: fcntl is async-signal-safe, and `lock` is borrowed, so open, past the spawn.
        unsafe {
            mkvmerge.pre_exec(move || {
                fcntl_setfd(BorrowedFd::borrow_raw(lock), FdFlags::empty()).map_err(Into::into)
            });
        }
    }
    let out = watched(cancel, |scope| group::output_in(&mut mkvmerge, scope))?;
    match out.map_err(|e| failed(program, e))? {
        Some(out) => warnings(&out).map(Ran::Done),
        None => Ok(Ran::Cancelled),
    }
}

/// What mkvmerge said as it ended: its warnings (exit 1), if any, or as an error.
fn warnings(out: &std::process::Output) -> Result<Option<String>, String> {
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .trim()
    .to_string();
    match out.status.code() {
        Some(0) => Ok(None),
        Some(1) => Ok(Some(said)),
        _ => Err(format!("mkvmerge failed ({}): {said}", out.status)),
    }
}

/// `program` (mkvmerge) run to its end with `args`, as [`run`] runs it.
fn output(program: &OsStr, args: &[OsString]) -> Result<std::process::Output, String> {
    group::output(Command::new(program).args(args)).map_err(|e| failed(program, e))
}

/// Why `program` (mkvmerge) gave no output.
fn failed(program: &OsStr, e: group::Failed) -> String {
    let name = program.to_string_lossy();
    match e {
        group::Failed::Start(e) if e.kind() == io::ErrorKind::NotFound => {
            format!("{name} not found: install mkvtoolnix")
        }
        group::Failed::Start(e) => format!("starting {name}: {e}"),
        group::Failed::Wait(e) => format!("waiting for mkvmerge: {e}"),
    }
}

/// The languages of `file`'s tracks as `program` (mkvmerge) reads them (`-J`), by track UID: as it
/// writes them in a remux, where it rewrites Language and the BCP 47 tag its own way.
pub fn languages(program: &OsStr, file: &Path) -> Result<Languages, String> {
    let out = output(program, &["-J".into(), file.into()])?;
    // mkvmerge says what failed in its JSON; something else in its place, on stderr.
    read_languages(&out.stdout).map_err(|unread| match unread {
        Unread::Said(errors) => errors,
        Unread::NotJson(e) => {
            let said = String::from_utf8_lossy(&out.stderr);
            if out.status.success() || said.trim().is_empty() {
                e
            } else {
                format!("mkvmerge -J failed ({}): {}", out.status, said.trim())
            }
        }
    })
}

/// Why mkvmerge's `-J` output gave no languages: the errors it reports, or no JSON to read.
#[derive(Debug, PartialEq, Eq)]
enum Unread {
    Said(String),
    NotJson(String),
}

/// mkvmerge's `-J` output read for each track's language, by UID: the BCP 47 tag, or for a track
/// with none, Language. A track it gives neither, no UID or another track's UID is left out.
fn read_languages(json: &[u8]) -> Result<Languages, Unread> {
    #[derive(Deserialize)]
    struct Identified {
        #[serde(default)]
        errors: Vec<String>,
        #[serde(default)]
        tracks: Vec<Identity>,
    }
    #[derive(Deserialize)]
    struct Identity {
        properties: Properties,
    }
    #[derive(Deserialize)]
    struct Properties {
        uid: Option<u64>,
        language: Option<String>,
        language_ietf: Option<String>,
    }
    let read: Identified = serde_json::from_slice(json)
        .map_err(|e| Unread::NotJson(format!("reading mkvmerge -J's output: {e}")))?;
    if !read.errors.is_empty() {
        let errors: Vec<&str> = read.errors.iter().map(|e| e.trim()).collect();
        return Err(Unread::Said(format!("mkvmerge -J: {}", errors.join("; "))));
    }
    let mut languages = Languages::new();
    let mut shared = BTreeSet::new();
    for t in read.tracks {
        let p = t.properties;
        let Some(uid) = p.uid else { continue };
        let tag = p.language_ietf.map(Language::Bcp47);
        if let Some(language) = tag.or(p.language.map(Language::Iso639_2))
            && languages.insert(uid, language).is_some()
        {
            shared.insert(uid);
        }
    }
    // Two tracks of one UID (which Matroska forbids): which is which cannot be told.
    languages.retain(|uid, _| !shared.contains(uid));
    Ok(languages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply::exact::Early;
    use crate::test_support::script;

    #[test]
    fn mkvmerge_s_reading_is_taken_by_track_uid_tag_first() {
        let json = br#"{"errors": [], "tracks": [
            {"id": 0, "properties": {"uid": 7, "language": "fre"}},
            {"id": 1, "properties": {"uid": 13632464868840902250, "language": "heb",
                "language_ietf": "he"}},
            {"id": 2, "properties": {"uid": 9}}
        ]}"#;
        let read = read_languages(json).unwrap();
        assert_eq!(
            read,
            Languages::from([
                (7, Language::Iso639_2("fre".into())),
                (13_632_464_868_840_902_250, Language::Bcp47("he".into())),
            ])
        );
        let failed = br#"{"errors": ["The file 'x' could not be opened for reading.\n"]}"#;
        assert_eq!(
            read_languages(failed),
            Err(Unread::Said(
                "mkvmerge -J: The file 'x' could not be opened for reading.".into()
            ))
        );
        // Two tracks of one UID: neither is told.
        let shared = br#"{"tracks": [
            {"properties": {"uid": 5, "language": "jpn"}},
            {"properties": {"uid": 5, "language": "eng"}},
            {"properties": {"uid": 6, "language": "fre"}}
        ]}"#;
        assert_eq!(
            read_languages(shared),
            Ok(Languages::from([(6, Language::Iso639_2("fre".into()))]))
        );
    }

    fn fixture() -> (PathBuf, Layout) {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/apply.mkv"
        ));
        let (_, layout) = mkv::open(&path).unwrap();
        (path, layout)
    }

    #[test]
    fn replaced_tracks_keep_their_place_and_properties() {
        let (path, layout) = fixture();
        // Track 3's file is 7 ms early, which `--sync` puts back.
        let replaced = [
            Replacement {
                id: 3,
                file: PathBuf::from("/t/3.ass"),
                tags: Some(PathBuf::from("/t/3.tags.xml")),
                output: Output::Text(Early { ms: 7 }),
            },
            Replacement {
                id: 4,
                file: PathBuf::from("/t/4.srt"),
                tags: None,
                output: Output::Text(Early::NONE),
            },
        ];
        let a: Vec<String> = args(
            &path,
            &layout,
            &replaced,
            &Languages::new(),
            Path::new("/o/.x.mkv.subcheck"),
        )
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        let uid = hex(layout.segment_uid.as_ref().unwrap());
        let expected = [
            "--quiet",
            "-o",
            "/o/.x.mkv.subcheck",
            "--timestamp-scale",
            "1000000",
            "--segment-uid",
            &uid,
            "--subtitle-tracks",
            "!3,4",
            "--compression",
            "0:none",
            "--compression",
            "1:none",
            "--compression",
            "2:none",
            path.to_str().unwrap(),
            "--language",
            "0:en",
            "--track-name",
            "0:English Signs/Songs",
            "--default-track-flag",
            "0:no",
            "--forced-display-flag",
            "0:yes",
            "--compression",
            "0:zlib",
            "--sub-charset",
            "0:UTF-8",
            "--sync",
            "0:7",
            "--tags",
            "0:/t/3.tags.xml",
            "/t/3.ass",
            "--language",
            "0:en",
            "--track-name",
            "0:English SDH",
            "--default-track-flag",
            "0:no",
            "--forced-display-flag",
            "0:no",
            "--hearing-impaired-flag",
            "0:yes",
            "--compression",
            "0:none",
            "--sub-charset",
            "0:UTF-8",
            "/t/4.srt",
            "--track-order",
            "0:0,0:1,0:2,1:0,2:0",
        ];
        assert_eq!(a, expected);
    }

    #[test]
    fn mixed_replacements_keep_whitespace_and_limit_the_matroska_input() {
        let (path, layout) = fixture();
        let replaced = [
            Replacement {
                id: 3,
                file: "/t/3.mks".into(),
                tags: Some("/t/3.tags.xml".into()),
                output: Output::Mks,
            },
            Replacement {
                id: 4,
                file: "/t/4.ass".into(),
                tags: None,
                output: Output::Text(Early { ms: 7 }),
            },
        ];
        let args = args(
            &path,
            &layout,
            &replaced,
            &Languages::new(),
            Path::new("out.mkv"),
        );
        assert_eq!(
            args.iter()
                .filter(|a| *a == "keep_whitespaces_in_text_subtitles")
                .count(),
            1
        );
        let args: Vec<_> = args.iter().map(|a| a.to_str().unwrap()).collect();
        let (_, inputs) = args.split_at(
            args.iter()
                .position(|a| *a == path.to_str().unwrap())
                .unwrap()
                + 1,
        );
        let (mks, text) =
            inputs.split_at(inputs.iter().position(|a| *a == "/t/3.mks").unwrap() + 1);
        for option in [
            "--no-video",
            "--no-audio",
            "--no-buttons",
            "--no-chapters",
            "--no-attachments",
            "--no-global-tags",
            "--no-track-tags",
            "--regenerate-track-uids",
        ] {
            assert!(mks.contains(&option), "{option}: {mks:?}");
        }
        for pair in [
            ["--subtitle-tracks", "0"],
            ["--tags", "0:/t/3.tags.xml"],
            ["--compression", "0:zlib"],
            ["--forced-display-flag", "0:yes"],
        ] {
            assert!(mks.windows(2).any(|w| w == pair), "{pair:?}: {mks:?}");
        }
        assert!(!mks.contains(&"--sync") && !mks.contains(&"--sub-charset"));
        assert!(text.windows(2).any(|w| w == ["--sync", "0:7"]));
        assert!(text.windows(2).any(|w| w == ["--sub-charset", "0:UTF-8"]));
    }

    #[test]
    fn copied_tracks_keep_representable_compression() {
        use crate::mkv::{ContentEncoding, SCOPE_CODEC_PRIVATE, SCOPE_FRAMES};

        let (path, mut layout) = fixture();
        let zlib = ContentEncoding {
            order: 0,
            scope: SCOPE_FRAMES,
            encoding: Encoding::Zlib,
        };
        for (encodings, expected) in [
            (vec![], Some("1:none")),
            (vec![zlib.clone()], Some("1:zlib")),
            (
                vec![ContentEncoding {
                    encoding: Encoding::HeaderStrip(vec![1, 2]),
                    ..zlib.clone()
                }],
                None,
            ),
            (
                vec![ContentEncoding {
                    scope: SCOPE_CODEC_PRIVATE,
                    ..zlib.clone()
                }],
                None,
            ),
            (
                vec![ContentEncoding {
                    scope: SCOPE_FRAMES | SCOPE_CODEC_PRIVATE,
                    ..zlib.clone()
                }],
                None,
            ),
            (
                vec![ContentEncoding {
                    order: 1,
                    ..zlib.clone()
                }],
                None,
            ),
            (
                vec![
                    ContentEncoding {
                        order: 1,
                        ..zlib.clone()
                    },
                    zlib.clone(),
                ],
                None,
            ),
            (
                vec![ContentEncoding {
                    encoding: Encoding::Unsupported("encryption".into()),
                    ..zlib
                }],
                None,
            ),
        ] {
            layout.tracks[1].encodings = encodings;
            let a = args(&path, &layout, &[], &Languages::new(), Path::new("out.mkv"));
            let compression: Vec<_> = a
                .split(|arg| arg == path.as_os_str())
                .next()
                .unwrap()
                .windows(2)
                .filter(|pair| pair[0] == "--compression")
                .filter_map(|pair| pair[1].to_str().filter(|v| v.starts_with("1:")))
                .collect();
            assert_eq!(
                compression,
                expected.as_slice(),
                "{:?}",
                layout.tracks[1].encodings
            );
        }
    }

    #[test]
    fn lacing_is_disabled_only_when_all_copied_tracks_forbid_it() {
        let (path, mut layout) = fixture();
        let replaced = [Replacement {
            id: 4,
            file: PathBuf::from("/t/4.srt"),
            tags: None,
            output: Output::Text(Early::NONE),
        }];
        let disable_lacing = |layout: &Layout, replaced: &[Replacement]| {
            args(
                &path,
                layout,
                replaced,
                &Languages::new(),
                Path::new("out.mkv"),
            )
            .iter()
            .any(|a| a == "--disable-lacing")
        };

        for track in &mut layout.tracks {
            track.lacing_allowed = false;
        }
        assert!(disable_lacing(&layout, &replaced));

        layout.tracks[1].lacing_allowed = true;
        assert!(!disable_lacing(&layout, &replaced), "audio allows lacing");
        layout.tracks[1].lacing_allowed = false;
        layout.tracks[2].lacing_allowed = true;
        assert!(
            !disable_lacing(&layout, &replaced),
            "a copied subtitle allows lacing"
        );
        layout.tracks[2].lacing_allowed = false;
        layout.tracks[4].lacing_allowed = true;
        assert!(
            disable_lacing(&layout, &replaced),
            "only the replaced subtitle allows lacing"
        );

        layout.tracks.truncate(1);
        assert!(!disable_lacing(&layout, &[]), "no copied audio");
    }

    /// One element whose size fits a 1-byte vint.
    fn el(id: &[u8], data: &[u8]) -> Vec<u8> {
        let mut v = id.to_vec();
        v.push(0x80 | u8::try_from(data.len()).unwrap());
        v.extend_from_slice(data);
        v
    }

    #[test]
    fn a_tracks_own_tags_become_xml_without_the_statistics() {
        let simple = |name: &[u8], value: &[u8]| {
            el(
                &[0x67, 0xC8],
                &[el(&[0x45, 0xA3], name), el(&[0x44, 0x87], value)].concat(),
            )
        };
        let tag = |targets: &[u8], simples: &[u8]| {
            el(
                &[0x73, 0x73],
                &[el(&[0x63, 0xC0], targets), simples.to_vec()].concat(),
            )
        };
        let track = |uid: u8| el(&[0x63, 0xC5], &[uid]);
        let data = [
            tag(
                &track(7),
                &[simple(b"Source", b"A & <B>"), simple(b"BPS", b"9")].concat(),
            ),
            tag(&track(8), &simple(b"Source", b"other track")),
            tag(&track(9), &simple(b"BPS", b"9")),
        ]
        .concat();
        let (xml, notes) = track_tags_xml(&data, 0, 7).unwrap();
        assert_eq!(
            xml.unwrap(),
            "<?xml version=\"1.0\"?>\n<Tags>\n<Tag><Targets></Targets><Simple><Name>Source</Name>\
             <String>A &amp; &lt;B&gt;</String></Simple></Tag>\n</Tags>\n"
        );
        assert!(notes.is_empty());
        assert_eq!(
            track_tags_xml(&data, 0, 9).unwrap().0,
            None,
            "statistics only"
        );
        assert_eq!(track_tags_xml(&data, 0, 1).unwrap().0, None, "no tags");
    }

    #[test]
    fn what_may_not_carry_exactly_is_noted() {
        let simple = |value: &[u8]| {
            el(
                &[0x67, 0xC8],
                &[el(&[0x45, 0xA3], b"COMMENT"), el(&[0x44, 0x87], value)].concat(),
            )
        };
        let tag = |targets: &[u8], value: &[u8]| {
            el(
                &[0x73, 0x73],
                &[el(&[0x63, 0xC0], targets), simple(value)].concat(),
            )
        };
        let both = [el(&[0x63, 0xC5], &[7]), el(&[0x63, 0xC5], &[8])].concat();
        let latin1 = [b"Caf".as_slice(), &[0xE9]].concat();
        let notes = |data: &[u8]| track_tags_xml(data, 0, 7).unwrap().1;
        assert_eq!(
            notes(&tag(&both, b"two tracks")),
            ["a tag also targets something else"].into()
        );
        assert_eq!(
            notes(&tag(&el(&[0x63, 0xC5], &[7]), &latin1)),
            ["a tag value is not plain UTF-8 text"].into()
        );
        assert_eq!(
            notes(&tag(&el(&[0x63, 0xC5], &[7]), b"one\r\ntwo")),
            ["a tag value is not plain UTF-8 text"].into()
        );
        // NUL padding ends a Matroska string: nothing odd about it, and not carried.
        let padded = tag(&el(&[0x63, 0xC5], &[7]), b"BD\0\0");
        assert_eq!(notes(&padded), [].into());
        let xml = track_tags_xml(&padded, 0, 7).unwrap().0.unwrap();
        assert!(xml.contains("<String>BD</String>"), "{xml}");
        // Nothing of a statistics-only tag is carried, so nothing in it is noted.
        let statistics = el(
            &[0x73, 0x73],
            &[
                el(&[0x63, 0xC0], &both),
                el(
                    &[0x67, 0xC8],
                    &[el(&[0x45, 0xA3], b"BPS"), el(&[0x44, 0x87], &latin1)].concat(),
                ),
            ]
            .concat(),
        );
        assert_eq!(notes(&statistics), [].into());
    }

    #[test]
    fn mkvmerge_warnings_pass_and_errors_fail() {
        let dir = tempfile::tempdir().unwrap();
        let ok = script(dir.path(), "ok", "exit 0\n");
        assert_eq!(run(ok.as_os_str(), &[]), Ok(None));
        let warns = script(dir.path(), "warns", "echo 'Warning: odd'\nexit 1\n");
        assert_eq!(run(warns.as_os_str(), &[]), Ok(Some("Warning: odd".into())));
        let fails = script(dir.path(), "fails", "echo 'Error: bad' >&2\nexit 2\n");
        let err = run(fails.as_os_str(), &[]).unwrap_err();
        assert!(
            err.starts_with("mkvmerge failed (exit status: 2): Error: bad"),
            "{err}"
        );
        let err = run(dir.path().join("none").as_os_str(), &[]).unwrap_err();
        assert!(err.ends_with("not found: install mkvtoolnix"), "{err}");
    }

    #[test]
    fn mkvmerge_s_version_is_read_from_what_it_says() {
        let read = |said| read_version(said);
        assert_eq!(
            read("mkvmerge v82.0 ('I'm The President') 64-bit\n"),
            Some(Version(82, 0))
        );
        assert_eq!(
            read("mkvmerge v74.0.0 ('You Oughta Know') 64-bit"),
            Some(Version(74, 0))
        );
        assert_eq!(
            read("mkvmerge v9.8.0 ('Kuglblids') 64bit"),
            Some(Version(9, 8))
        );
        assert_eq!(read("mkvmerge v103.0"), Some(Version(103, 0)));
        for unknown in ["", "mkvmerge", "mkvmerge v", "mkvmerge v82", "merge v82.0"] {
            assert_eq!(read(unknown), None, "{unknown:?}");
        }
        assert!(Version(9, 8) < Version(65, 0) && Version(84, 0) < Version(103, 0));

        let dir = tempfile::tempdir().unwrap();
        let old = script(
            dir.path(),
            "old",
            "echo \"mkvmerge v52.0.0 ('Secret For The Mad') 64-bit\"\n",
        );
        assert_eq!(version(old.as_os_str()), Ok(Some(Version(52, 0))));
        let silent = script(dir.path(), "silent", "exit 0\n");
        assert_eq!(version(silent.as_os_str()), Ok(None));
        let err = version(dir.path().join("none").as_os_str()).unwrap_err();
        assert!(err.ends_with("not found: install mkvtoolnix"), "{err}");
        let broken = script(dir.path(), "broken", "echo 'Error: bad' >&2\nexit 2\n");
        let err = version(broken.as_os_str()).unwrap_err();
        assert!(err.starts_with("mkvmerge failed (exit status: 2)"), "{err}");
    }

    #[test]
    fn an_mkvmerge_older_than_its_options_is_refused_by_version() {
        assert_eq!(too_old(None, true), Ok(()));
        assert_eq!(too_old(Some(Version(103, 0)), true), Ok(()));
        assert_eq!(too_old(Some(OLDEST_FOR_MKS), true), Ok(()));
        assert_eq!(too_old(Some(OLDEST), false), Ok(()));
        assert_eq!(too_old(Some(Version(82, 0)), false), Ok(()));
        assert_eq!(
            too_old(Some(Version(82, 0)), true).unwrap_err(),
            "mkvmerge 82.0 is too old for this file: a track written as .mks needs 84.0 or \
             later (for --regenerate-track-uids)"
        );
        for mks in [false, true] {
            assert_eq!(
                too_old(Some(Version(52, 0)), mks).unwrap_err(),
                "mkvmerge 52.0 is too old: apply needs 65.0 or later (for --default-track-flag)"
            );
        }
    }

    #[test]
    fn a_cancel_kills_mkvmerge_and_without_one_it_ends_as_run_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let warns = script(dir.path(), "warns", "echo 'Warning: odd'\nexit 1\n");
        assert_eq!(
            run_until(warns.as_os_str(), &[], None, &cancel),
            Ok(Ran::Done(Some("Warning: odd".into())))
        );
        let fails = script(dir.path(), "fails", "echo 'Error: bad' >&2\nexit 2\n");
        let err = run_until(fails.as_os_str(), &[], None, &cancel).unwrap_err();
        assert!(err.starts_with("mkvmerge failed (exit status: 2)"), "{err}");
        let err = run_until(dir.path().join("none").as_os_str(), &[], None, &cancel).unwrap_err();
        assert!(err.ends_with("not found: install mkvtoolnix"), "{err}");

        // A remux that would take a minute, cancelled once it has started.
        let started = dir.path().join("started");
        let slow = script(dir.path(), "slow", "echo > \"$1\"\nexec sleep 60\n");
        let began = std::time::Instant::now();
        let ran = std::thread::scope(|s| {
            s.spawn(|| {
                while !started.exists() && began.elapsed() < Duration::from_secs(20) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                cancel.store(true, Ordering::Release);
            });
            run_until(slow.as_os_str(), &[started.clone().into()], None, &cancel)
        });
        assert_eq!(ran, Ok(Ran::Cancelled));
        assert!(started.exists(), "cancelled before it started");
        assert!(began.elapsed() < Duration::from_secs(30), "ran to its end");

        // And one cancelled already starts nothing.
        std::fs::remove_file(&started).unwrap();
        assert_eq!(
            run_until(slow.as_os_str(), &[started.clone().into()], None, &cancel),
            Ok(Ran::Cancelled)
        );
        assert!(!started.exists());
    }

    #[test]
    fn a_panic_while_a_cancel_is_watched_for_is_passed_on() {
        let (said, end) = std::sync::mpsc::channel();
        // On a thread of its own, which a watch that never ends would hold for good.
        std::thread::spawn(move || {
            let cancel = AtomicBool::new(false);
            let ran = std::panic::catch_unwind(|| watched(&cancel, |_| panic!("no thread")));
            let _ = said.send(ran.is_err());
        });
        assert_eq!(end.recv_timeout(Duration::from_secs(20)), Ok(true));
    }

    #[test]
    fn an_mkvmerge_that_outlives_its_apply_keeps_the_lock() {
        use std::os::fd::AsFd;

        use rustix::fs::{FlockOperation, flock};

        let dir = tempfile::tempdir().unwrap();
        let (path, pid) = (dir.path().join("lock"), dir.path().join("pid"));
        let cancel = AtomicBool::new(false);
        // One that goes on after the script is waited for, as mkvmerge does after `kill -9`.
        let outlives = script(
            dir.path(),
            "outlives",
            "sleep 60 >/dev/null 2>&1 &\necho $! > \"$1\"\n",
        );
        let take = || {
            let file = std::fs::File::create(&path).unwrap();
            flock(&file, FlockOperation::NonBlockingLockExclusive).map(|()| file)
        };
        // Tried for a while: a child another test forked can have a copy for a moment.
        let take_soon = || {
            (0..100).find_map(|_| {
                let taken = take().ok();
                if taken.is_none() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                taken
            })
        };
        for given in [true, false] {
            let lock = take_soon().expect("no one has it");
            let fd = given.then(|| lock.as_fd());
            run_until(outlives.as_os_str(), &[pid.clone().into()], fd, &cancel).unwrap();
            drop(lock);
            if given {
                // Not for a moment only, as a copy in another test's child would keep it.
                std::thread::sleep(Duration::from_millis(200));
                assert!(take().is_err(), "the lock went with the apply");
            } else {
                assert!(take_soon().is_some(), "a lock not given is kept");
            }
            let left = std::fs::read_to_string(&pid).unwrap();
            let left = rustix::process::Pid::from_raw(left.trim().parse().unwrap()).unwrap();
            rustix::process::kill_process(left, rustix::process::Signal::KILL).unwrap();
        }
        assert!(take_soon().is_some(), "the lock ends with mkvmerge");
    }
}
