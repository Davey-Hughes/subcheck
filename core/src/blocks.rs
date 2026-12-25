//! Every block of the chosen tracks: through the Cues when they cover a track, by walking the
//! Clusters when they do not.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read;

use crate::ebml::{self, Error, Header, Reader, Result};
use crate::mkv::{self, ContentEncoding, Cue, Encoding, Layout, Track};

/// The largest block taken at its word. Subtitle blocks are bytes to kilobytes; a bigger size is a
/// corrupt one, and reading it would pull the rest of a multi-GB file into memory first.
const MAX_BLOCK: u64 = 16 << 20;

/// How far past a requested offset a read extends. Subtitle blocks are small and their cues are
/// sorted by position, so neighbours in one Cluster usually come out of a single read.
const WINDOW: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub track: u64,
    /// Absolute offset of the SimpleBlock or BlockGroup element: file order.
    pub position: u64,
    /// The Cluster's timestamp plus the block's own, in TimestampScale units.
    pub timestamp: i64,
    /// BlockDuration in TimestampScale units, when the block has one.
    pub duration: Option<u64>,
    /// The frame, with its content encodings undone.
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadPath {
    Cues,
    Walk,
    /// Nothing read: the track's NUMBER_OF_FRAMES statistic is 0.
    Empty,
}

#[derive(Debug, Clone)]
pub struct TrackBlocks {
    pub track: u64,
    pub path: ReadPath,
    /// File order.
    pub blocks: Vec<Block>,
}

/// The blocks of the tracks numbered `numbers` (TrackNumber, not mkvmerge ID). `force_walk`
/// ignores the Cues, to check the fast path against the slow one. A track with more blocks, or
/// more block data as stored or as decoded, than `TRACK_BLOCKS` and `TRACK_BYTES` allow is an
/// error: it is no text subtitle track, whatever its header says.
pub fn read_tracks(
    r: &Reader,
    layout: &Layout,
    numbers: &[u64],
    force_walk: bool,
) -> Result<Vec<TrackBlocks>> {
    read_stored(r, layout, numbers, force_walk)?
        .into_iter()
        .map(|(track, stored)| decoded(track, stored))
        .collect()
}

/// [`read_tracks`] up to the decoding: each track with its blocks' payloads as the file stores
/// them, content encodings and all.
fn read_stored<'l>(
    r: &Reader,
    layout: &'l Layout,
    numbers: &[u64],
    force_walk: bool,
) -> Result<Vec<(&'l Track, TrackBlocks)>> {
    let mut found: BTreeMap<u64, (ReadPath, Vec<Block>)> = BTreeMap::new();
    let mut walk = HashSet::new();
    for &n in numbers {
        let track = find_track(layout, n)?;
        if force_walk {
            walk.insert(n);
        } else if layout.frame_counts.get(&track.uid) == Some(&0) {
            // The statistics say the track has no blocks. It has no Cues either, so without this
            // the walk would read a whole file to confirm it.
            found.insert(n, (ReadPath::Empty, Vec::new()));
        } else if let Some(blocks) = via_cues(r, layout, track)? {
            found.insert(n, (ReadPath::Cues, blocks));
        } else {
            walk.insert(n);
        }
    }
    if !walk.is_empty() {
        let mut walked = walk_clusters(r, layout, &walk, None)?;
        for &n in &walk {
            found.insert(n, (ReadPath::Walk, walked.remove(&n).unwrap_or_default()));
        }
    }
    let mut out = Vec::new();
    for &n in numbers {
        let Some((path, blocks)) = found.remove(&n) else {
            continue;
        };
        let stored = TrackBlocks {
            track: n,
            path,
            blocks,
        };
        out.push((find_track(layout, n)?, stored));
    }
    Ok(out)
}

/// A track's blocks as [`read_stored`] gives them, with `track`'s content encodings undone.
fn decoded(track: &Track, mut stored: TrackBlocks) -> Result<TrackBlocks> {
    // Held again as decoded: zlib can make a track many times what was read of it.
    let mut held = Held::default();
    for b in &mut stored.blocks {
        b.payload = decode(
            std::mem::take(&mut b.payload),
            &track.encodings,
            mkv::SCOPE_FRAMES,
        )?;
        held.take(stored.track, &b.payload)?;
    }
    Ok(stored)
}

/// The most block data, and the most blocks, [`read_tracks`] keeps of one track. A text subtitle
/// track is kilobytes to a few MiB, and a heavily typeset ASS one tens of MiB in a few hundred
/// thousand events. Past these the blocks are some other track's (a subtitle TrackNumber that the
/// video's blocks carry, say), and reading on would pull a multi-GB file into memory.
const TRACK_BYTES: usize = 256 << 20;
const TRACK_BLOCKS: usize = 2_000_000;

#[cfg(test)]
thread_local! {
    static TRACK_LIMITS: std::cell::Cell<(usize, usize)> =
        const { std::cell::Cell::new((TRACK_BYTES, TRACK_BLOCKS)) };
}

/// `f` run with [`read_tracks`] held to `bytes` and `blocks` a track.
#[cfg(test)]
fn with_track_limits<T>(bytes: usize, blocks: usize, f: impl FnOnce() -> T) -> T {
    TRACK_LIMITS.with(|value| {
        struct Restore<'a>(&'a std::cell::Cell<(usize, usize)>, (usize, usize));
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.0.set(self.1);
            }
        }
        let _restore = Restore(value, value.replace((bytes, blocks)));
        f()
    })
}

/// How much of one track a read has kept so far.
#[derive(Debug, Default)]
struct Held {
    bytes: usize,
    blocks: usize,
}

impl Held {
    /// Count one more block of track number `track`: an error once the track is past a limit.
    fn take(&mut self, track: u64, payload: &[u8]) -> Result<()> {
        #[cfg(test)]
        let (bytes, blocks) = TRACK_LIMITS.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let (bytes, blocks) = (TRACK_BYTES, TRACK_BLOCKS);
        self.blocks += 1;
        self.bytes = self.bytes.saturating_add(payload.len());
        let what = if self.blocks > blocks {
            format!("{blocks} blocks")
        } else if self.bytes > bytes {
            format!("{} MiB of block data", bytes >> 20)
        } else {
            return Ok(());
        };
        Err(Error::Unsupported(format!(
            "track number {track} has more than {what}"
        )))
    }
}

/// The blocks a walk has kept, by track number, and how much that is of each track.
#[derive(Debug, Default)]
struct Kept {
    blocks: HashMap<u64, Vec<Block>>,
    held: HashMap<u64, Held>,
}

impl Kept {
    fn push(&mut self, block: Block) -> Result<()> {
        self.held
            .entry(block.track)
            .or_default()
            .take(block.track, &block.payload)?;
        self.blocks.entry(block.track).or_default().push(block);
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct CompleteTrack {
    pub(crate) track: u64,
    pub(crate) blocks: Vec<Block>,
    /// A BlockGroup supplies replacement codec initialization data.
    pub(crate) has_codec_state: bool,
    /// A Block or SimpleBlock carries the Invisible flag.
    pub(crate) has_invisible: bool,
    pub(crate) ambiguous_timestamp_scale: bool,
}

/// Chronological proofs need every block, even when Cues or statistics claim to cover the track.
pub(crate) fn read_complete_subtitles(
    r: &Reader,
    layout: &Layout,
    numbers: &[u64],
) -> Result<Vec<CompleteTrack>> {
    read_complete(r, layout, numbers, GUARDED_WALK)
}

/// Exact ASS uses the strict parser with a separate packet budget for each replacement.
pub(crate) fn read_exact_ass(r: &Reader, layout: &Layout, number: u64) -> Result<CompleteTrack> {
    // The strict walk reads disjoint headers and skips unrelated payloads. Each element has
    // at least two header bytes, so the file itself bounds traversal independently of its media.
    let size = r.file_size();
    let walk = WalkBudget {
        read: size,
        elements: size / 2,
    };
    read_complete(r, layout, &[number], walk)
        .map(|mut tracks| tracks.pop().expect("the requested track was proved"))
}

fn read_complete(
    r: &Reader,
    layout: &Layout,
    numbers: &[u64],
    walk: WalkBudget,
) -> Result<Vec<CompleteTrack>> {
    let (tracks, refused) = complete_subtitles(r, layout, numbers, walk)?;
    match refused.into_values().next() {
        Some(error) => Err(error),
        None => Ok(tracks),
    }
}

/// Apply can leave an unprovable track alone. A failed traversal supplies no proof for any track.
pub(crate) fn read_complete_subtitles_independently(
    r: &Reader,
    layout: &Layout,
    numbers: &[u64],
) -> Result<Vec<CompleteTrack>> {
    complete_subtitles(r, layout, numbers, GUARDED_WALK).map(|(tracks, _)| tracks)
}

const GUARDED_WALK: WalkBudget = WalkBudget {
    read: 64 << 20,
    elements: 1_000_000,
};

fn complete_subtitles(
    r: &Reader,
    layout: &Layout,
    numbers: &[u64],
    walk: WalkBudget,
) -> Result<(Vec<CompleteTrack>, BTreeMap<u64, Error>)> {
    if layout.truncated.is_some() || layout.segment_end > r.file_size() {
        return ebml::parse_err(layout.segment_end, "incomplete Segment");
    }
    let mut encodings = HashMap::new();
    let mut refused = BTreeMap::new();
    for &number in numbers {
        let track = find_track(layout, number)?;
        if !track.is_text_subtitle() || number == 0 {
            return Err(Error::Unsupported(format!(
                "track {number} is not a valid text subtitle track"
            )));
        }
        if layout.tracks.iter().filter(|t| t.number == number).count() != 1 {
            return Err(Error::Unsupported(format!(
                "ambiguous track number {number}"
            )));
        }
        if let Err(error) = complete_encoding(track) {
            refused.insert(number, error);
        } else {
            encodings.insert(number, track.encodings.as_slice());
        }
    }
    let mut complete = Complete {
        encodings,
        refused,
        codec_state: HashSet::new(),
        invisible: HashSet::new(),
        ambiguous_timestamp_scale: layout.ambiguous_timestamp_scale,
        walk,
        payload: COMPLETE_SUBTITLE_BYTES,
        decode_work: 64 << 20,
        blocks: COMPLETE_SUBTITLE_BLOCKS,
    };
    let tracks = numbers.iter().copied().collect();
    let mut all = walk_clusters(r, layout, &tracks, Some(&mut complete))?;
    let mut seen = HashSet::new();
    let tracks = numbers
        .iter()
        .copied()
        .filter(|n| !complete.refused.contains_key(n) && seen.insert(*n))
        .map(|track| CompleteTrack {
            track,
            blocks: all.remove(&track).unwrap_or_default(),
            has_codec_state: complete.codec_state.contains(&track),
            has_invisible: complete.invisible.contains(&track),
            ambiguous_timestamp_scale: complete.ambiguous_timestamp_scale,
        })
        .collect();
    Ok((tracks, complete.refused))
}

fn complete_encoding(track: &Track) -> Result<()> {
    let mut orders = HashSet::new();
    for enc in &track.encodings {
        if enc.scope == 0
            || enc.scope & !(mkv::SCOPE_FRAMES | mkv::SCOPE_CODEC_PRIVATE) != 0
            || !orders.insert(enc.order)
        {
            return Err(Error::Unsupported(format!(
                "ambiguous content encoding on track {}",
                track.number
            )));
        }
        if let Encoding::Unsupported(why) = &enc.encoding
            && enc.scope & mkv::SCOPE_FRAMES != 0
        {
            return Err(Error::Unsupported(why.clone()));
        }
    }
    Ok(())
}

/// The blocks of each track numbered `numbers`, in one pass so a file whose tracks have no Cues is
/// walked once, not once per track. Each track is decoded for itself, so one that cannot be (its
/// encoding unsupported, say) is an error of its own and the pass is kept for the others. If the
/// pass itself fails (a corrupt block of one track, say), they are read one at a time so the
/// failure costs only that track. One result per number, in order.
pub fn read_each(r: &Reader, layout: &Layout, numbers: &[u64]) -> Vec<Result<TrackBlocks>> {
    // read_stored gives a number asked for twice one entry: read each once, hand it out per ask.
    let mut distinct = numbers.to_vec();
    distinct.sort_unstable();
    distinct.dedup();
    match read_stored(r, layout, &distinct, false) {
        Ok(all) => numbers
            .iter()
            .map(|&n| {
                let (track, stored) = all
                    .iter()
                    .find(|(_, t)| t.track == n)
                    .expect("read_stored returns one entry per track asked for");
                decoded(track, stored.clone())
            })
            .collect(),
        Err(_) => numbers
            .iter()
            .map(|&n| {
                read_tracks(r, layout, &[n], false).map(|mut one| {
                    one.pop()
                        .expect("read_tracks returns one entry per track asked for")
                })
            })
            .collect(),
    }
}

fn find_track(layout: &Layout, number: u64) -> Result<&Track> {
    layout
        .tracks
        .iter()
        .find(|t| t.number == number)
        .ok_or_else(|| Error::Unsupported(format!("no track number {number}")))
}

/// Undo the content encodings that apply to `scope` ([`mkv::SCOPE_FRAMES`] or
/// [`mkv::SCOPE_CODEC_PRIVATE`]), highest order first. A zlib payload that inflates past
/// `MAX_INFLATED` is refused.
pub fn decode(data: Vec<u8>, encodings: &[ContentEncoding], scope: u64) -> Result<Vec<u8>> {
    decode_bounded(data, encodings, scope, None)
}

/// The most one zlib payload is inflated to where the caller sets no tighter budget. Deflate
/// packs a run of one byte about a thousandfold, so a crafted 16 MiB block would otherwise ask for
/// 16 GB. A subtitle block is bytes to kilobytes inflated, and a bitmap one a few MiB.
const MAX_INFLATED: usize = 64 << 20;

pub(crate) const COMPLETE_SUBTITLE_BYTES: usize = 4 << 20;
pub(crate) const COMPLETE_SUBTITLE_BLOCKS: usize = 20_000;

#[cfg(test)]
pub(crate) fn with_codec_private_limit<T>(limit: usize, f: impl FnOnce() -> T) -> T {
    CODEC_PRIVATE_LIMIT.with(|value| {
        struct Restore<'a>(&'a std::cell::Cell<usize>, usize);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.0.set(self.1);
            }
        }
        let _restore = Restore(value, value.replace(limit));
        f()
    })
}

#[cfg(test)]
thread_local! {
    static CODEC_PRIVATE_LIMIT: std::cell::Cell<usize> =
        const { std::cell::Cell::new(COMPLETE_SUBTITLE_BYTES) };
}

pub(crate) fn decode_codec_private(track: &Track, guarded: bool) -> Result<Vec<u8>> {
    #[cfg(test)]
    let limit = CODEC_PRIVATE_LIMIT.with(std::cell::Cell::get);
    #[cfg(not(test))]
    let limit = COMPLETE_SUBTITLE_BYTES;
    if guarded && track.codec_private.len() > limit {
        return Err(complete_limit("codec private bytes"));
    }
    decode_bounded(
        track.codec_private.clone(),
        &track.encodings,
        mkv::SCOPE_CODEC_PRIVATE,
        guarded.then_some(limit),
    )
}

fn decode_bounded(
    data: Vec<u8>,
    encodings: &[ContentEncoding],
    scope: u64,
    limit: Option<usize>,
) -> Result<Vec<u8>> {
    let mut data = data;
    for enc in encodings.iter().filter(|e| e.scope & scope != 0) {
        data = match &enc.encoding {
            Encoding::Zlib => {
                if let Some(limit) = limit {
                    complete_zlib(&data, limit)?
                } else {
                    // One byte past the limit is enough to know the payload does not fit.
                    let mut out = Vec::new();
                    flate2::read::ZlibDecoder::new(&data[..])
                        .take(MAX_INFLATED as u64 + 1)
                        .read_to_end(&mut out)?;
                    if out.len() > MAX_INFLATED {
                        return Err(Error::Unsupported(format!(
                            "zlib payload inflates past {} MiB",
                            MAX_INFLATED >> 20
                        )));
                    }
                    out
                }
            }
            Encoding::HeaderStrip(prefix) => {
                if limit.is_some_and(|n| prefix.len().saturating_add(data.len()) > n) {
                    return Err(complete_limit("decoded subtitle bytes"));
                }
                [prefix.as_slice(), &data].concat()
            }
            Encoding::Unsupported(what) => return Err(Error::Unsupported(what.clone())),
        };
    }
    if limit.is_some_and(|n| data.len() > n) {
        return Err(complete_limit("decoded subtitle bytes"));
    }
    Ok(data)
}

fn complete_zlib(mut data: &[u8], limit: usize) -> Result<Vec<u8>> {
    use flate2::{Decompress, FlushDecompress, Status};
    let invalid = || Error::Unsupported("invalid zlib subtitle payload".into());
    let mut decoder = Decompress::new(true);
    let mut out = Vec::new();
    let mut buf = [0; 8192];
    loop {
        let (read, written) = (decoder.total_in(), decoder.total_out());
        let space = buf.len().min(limit - out.len() + 1);
        let status = decoder
            .decompress(data, &mut buf[..space], FlushDecompress::None)
            .map_err(|_| invalid())?;
        let used = usize::try_from(decoder.total_in() - read).expect("within the input slice");
        let produced = usize::try_from(decoder.total_out() - written).expect("within the buffer");
        if produced > limit - out.len() {
            return Err(complete_limit("decoded subtitle bytes"));
        }
        out.extend_from_slice(&buf[..produced]);
        data = &data[used..];
        if status == Status::StreamEnd && data.is_empty() {
            return Ok(out);
        }
        if status == Status::StreamEnd || used == 0 && produced == 0 {
            return Err(invalid());
        }
    }
}

/// The track's blocks, read through the Cues; `None` when the Cues cannot be trusted for it.
fn via_cues(r: &Reader, layout: &Layout, track: &Track) -> Result<Option<Vec<Block>>> {
    let mut cues: Vec<&Cue> = layout
        .cues
        .iter()
        .filter(|c| c.track == track.number)
        .collect();
    if cues.is_empty() || cues.iter().any(|c| c.relative.is_none()) {
        return Ok(None);
    }
    cues.sort_by_key(|c| (c.cluster, c.relative));
    cues.dedup_by_key(|c| (c.cluster, c.relative));
    if let Some(&frames) = layout.frame_counts.get(&track.uid)
        && (cues.len() as u64) < frames
    {
        return Ok(None);
    }
    // Where each cue leads: its Cluster, and its block at Cluster start + header (at most 12 bytes)
    // + relative position. One that leads outside the Segment is corrupt, and the Cues with it;
    // inside, nothing read from them can run past the end of the number.
    let mut placed = Vec::with_capacity(cues.len());
    for cue in cues {
        let relative = cue.relative.unwrap_or_default();
        let at = layout.cluster_at(cue);
        let block = at.and_then(|at| at.checked_add(relative));
        match (at, block) {
            (Some(at), Some(block)) if block < layout.segment_end => {
                placed.push((cue, at, relative, block));
            }
            _ => return Ok(None),
        }
    }
    // Every Cluster head and block the loop will read; starting the block's at Cluster start +
    // relative covers its header.
    r.prefetch(
        placed
            .iter()
            .flat_map(|&(_, at, _, block)| [(at, 64), (block, WINDOW as u64 + 12)]),
    );
    let mut window = Window::default();
    let mut clusters: HashMap<u64, (u64, i64)> = HashMap::new();
    let mut blocks = Vec::with_capacity(placed.len());
    let mut held = Held::default();
    for (cue, at, relative, _) in placed {
        let (data_start, cluster_ts) = if let Some(&c) = clusters.get(&at) {
            c
        } else {
            let Some(c) = cluster_timestamp(r, &mut window, at)? else {
                return Ok(None);
            };
            clusters.insert(at, c);
            c
        };
        // At or past the Segment's end once the Cluster's header is counted: corrupt too.
        let position = data_start + relative;
        if position >= layout.segment_end {
            return Ok(None);
        }
        // A cue that leads to something other than a well-formed block is a Cues problem, not a
        // file problem: the walk may still read the file. Only an I/O error is final.
        let parsed = match window
            .element(r, position)
            .and_then(|element| parse_block_element(&element, position))
        {
            Ok(parsed) => parsed,
            Err(Error::Io(e)) => return Err(Error::Io(e)),
            Err(_) => return Ok(None),
        };
        // A time past the end of i64 is no time the cue could give.
        let Some(timestamp) = cluster_ts.checked_add(i64::from(parsed.relative)) else {
            return Ok(None);
        };
        if parsed.track != track.number || u64::try_from(timestamp).ok() != Some(cue.time) {
            return Ok(None);
        }
        // Past a limit here, the walk would pass it too: an error, not a reason to walk.
        held.take(parsed.track, &parsed.payload)?;
        blocks.push(Block {
            track: parsed.track,
            position,
            timestamp,
            duration: parsed.duration,
            payload: parsed.payload,
        });
    }
    blocks.sort_by_key(|b| b.position);
    Ok(Some(blocks))
}

/// The data start and Timestamp of the Cluster at `at`, or `None` when there is no Cluster there
/// or its Timestamp is not among its first elements (CRC-32 and Void may come first).
fn cluster_timestamp(r: &Reader, window: &mut Window, at: u64) -> Result<Option<(u64, i64)>> {
    let head = window.get(r, at, 64)?.to_vec();
    let Ok(h) = ebml::parse_header(&head, at) else {
        return Ok(None);
    };
    if h.id != mkv::CLUSTER {
        return Ok(None);
    }
    let mut pos = h.data_start;
    loop {
        let Some(rest) = head.get(usize::try_from(pos - at).unwrap_or(usize::MAX)..) else {
            return Ok(None);
        };
        let Ok(c) = ebml::parse_header(rest, pos) else {
            return Ok(None);
        };
        let Some(end) = c.end() else {
            return Ok(None);
        };
        match c.id {
            mkv::TIMESTAMP => {
                let from = usize::try_from(c.data_start - at).unwrap_or(usize::MAX);
                let to = usize::try_from(end - at).unwrap_or(usize::MAX);
                let Some(v) = head.get(from..to) else {
                    return Ok(None);
                };
                // A time no i64 holds is no Cluster the cues can be trusted to lead to.
                let Ok(ts) = i64::try_from(ebml::uint(v)) else {
                    return Ok(None);
                };
                return Ok(Some((h.data_start, ts)));
            }
            0xBF | 0xEC => pos = end, // CRC-32, Void
            _ => return Ok(None),
        }
    }
}

/// The bytes most recently read, so cues pointing into them cost no further read.
#[derive(Default)]
struct Window {
    start: u64,
    buf: Vec<u8>,
}

impl Window {
    /// Up to `want` bytes at `offset` (fewer only where the file ends).
    fn get(&mut self, r: &Reader, offset: u64, want: usize) -> Result<&[u8]> {
        let cached_end = self.start + self.buf.len() as u64;
        let inside = offset >= self.start && offset + want as u64 <= cached_end;
        if !inside {
            self.buf = r.peek(offset, want.max(WINDOW))?;
            self.start = offset;
        }
        let from = usize::try_from(offset - self.start).unwrap_or(usize::MAX);
        let to = from.saturating_add(want).min(self.buf.len());
        Ok(&self.buf[from..to])
    }

    /// The whole element at `offset`, header included.
    fn element(&mut self, r: &Reader, offset: u64) -> Result<Vec<u8>> {
        let h = ebml::parse_header(self.get(r, offset, 12)?, offset)?;
        let Some(size) = h.size else {
            return ebml::parse_err(offset, "unknown-size block");
        };
        if size > MAX_BLOCK {
            return ebml::parse_err(offset, format!("block of {size} bytes is too large"));
        }
        let total = usize::try_from(h.data_start - offset + size).unwrap_or(usize::MAX);
        let buf = self.get(r, offset, total)?;
        if buf.len() < total {
            return ebml::parse_err(offset, "block runs past the end of the file");
        }
        Ok(buf.to_vec())
    }
}

#[derive(Debug)]
struct Parsed {
    track: u64,
    relative: i16,
    duration: Option<u64>,
    payload: Vec<u8>,
}

/// A SimpleBlock or BlockGroup, from `buf` holding the whole element as read at `offset`.
fn parse_block_element(buf: &[u8], offset: u64) -> Result<Parsed> {
    let h = ebml::parse_header(buf, offset)?;
    let Some(size) = h.size else {
        return ebml::parse_err(offset, "unknown-size block");
    };
    let start = usize::try_from(h.data_start - offset).unwrap_or(usize::MAX);
    let end = usize::try_from(size)
        .ok()
        .and_then(|s| start.checked_add(s));
    let Some(data) = end.and_then(|end| buf.get(start..end)) else {
        return ebml::parse_err(offset, "block truncated");
    };
    match h.id {
        mkv::SIMPLE_BLOCK => parse_block(data, h.data_start, None),
        mkv::BLOCK_GROUP => {
            let mut block = None;
            let mut duration = None;
            for (id, at, child) in ebml::children(data, h.data_start)? {
                match id {
                    mkv::BLOCK => block = Some((at, child)),
                    mkv::BLOCK_DURATION => duration = Some(ebml::uint(child)),
                    _ => {}
                }
            }
            let Some((at, block)) = block else {
                return ebml::parse_err(offset, "BlockGroup without a Block");
            };
            parse_block(block, at, duration)
        }
        other => ebml::parse_err(
            offset,
            format!("expected a block, found element {other:#X}"),
        ),
    }
}

/// A Block or SimpleBlock body: track number, 16-bit relative timestamp, flags, frame.
fn parse_block(data: &[u8], at: u64, duration: Option<u64>) -> Result<Parsed> {
    let (track, relative, start, _) = parse_block_header(data, at)?;
    Ok(Parsed {
        track,
        relative,
        duration,
        payload: data[start..].to_vec(),
    })
}

fn parse_block_header(data: &[u8], at: u64) -> Result<(u64, i16, usize, u8)> {
    let Some((track, n, _)) = ebml::read_vint(data) else {
        return ebml::parse_err(at, "bad block track number");
    };
    let Some(&[hi, lo, flags]) = data.get(n..n + 3) else {
        return ebml::parse_err(at, "block too short");
    };
    if flags & 0x06 != 0 {
        return Err(Error::Unsupported(format!(
            "laced subtitle block at byte {at}"
        )));
    }
    Ok((track, i16::from_be_bytes([hi, lo]), n + 3, flags))
}

struct WalkBudget {
    read: u64,
    elements: u64,
}

struct Complete<'a> {
    encodings: HashMap<u64, &'a [ContentEncoding]>,
    refused: BTreeMap<u64, Error>,
    codec_state: HashSet<u64>,
    invisible: HashSet<u64>,
    ambiguous_timestamp_scale: bool,
    walk: WalkBudget,
    payload: usize,
    decode_work: usize,
    blocks: usize,
}

enum CompleteBlock {
    Found(Parsed),
    Skipped,
    Refused(u64),
}

fn complete_limit(what: &str) -> Error {
    Error::Unsupported(format!(
        "complete subtitle read exceeded its limit for {what}"
    ))
}

impl Complete<'_> {
    fn read(&mut self, r: &Reader, at: u64, n: usize) -> Result<Vec<u8>> {
        self.walk.read = self
            .walk
            .read
            .checked_sub(n as u64)
            .ok_or_else(|| complete_limit("bytes read"))?;
        r.read_exact(at, n)
    }

    fn header(&mut self, r: &Reader, at: u64, end: u64) -> Result<Header> {
        self.walk.elements = self
            .walk
            .elements
            .checked_sub(1)
            .ok_or_else(|| complete_limit("elements"))?;
        // Read only the ID and size; peeking past the header would pull in other tracks' frames.
        if end - at < 2 {
            return ebml::parse_err(at, "incomplete element header");
        }
        let mut bytes = self.read(r, at, 2)?;
        let id = bytes[0].leading_zeros() as usize + 1;
        if id > 4 || (id + 1) as u64 > end - at {
            return ebml::parse_err(at, "bad element ID");
        }
        if id > 1 {
            bytes.extend(self.read(r, at + 2, id - 1)?);
        }
        let size = bytes[id].leading_zeros() as usize + 1;
        if size > 8 || (id + size) as u64 > end - at {
            return ebml::parse_err(at, "bad element size");
        }
        if size > 1 {
            bytes.extend(self.read(r, at + (id + 1) as u64, size - 1)?);
        }
        ebml::parse_header(&bytes, at)
    }

    fn block(&mut self, r: &Reader, h: &Header) -> Result<CompleteBlock> {
        let (body, duration, has_codec_state) = if h.id == mkv::BLOCK_GROUP {
            self.block_group(r, h)?
        } else {
            (*h, None, false)
        };
        let end = body.end().expect("bounded by its parent");
        if end == body.data_start {
            return ebml::parse_err(body.data_start, "empty block");
        }
        let mut bytes = self.read(r, body.data_start, 1)?;
        let n = bytes[0].leading_zeros() as usize + 1;
        if n > 8 || n as u64 > end - body.data_start {
            return ebml::parse_err(body.data_start, "bad block header");
        }
        if n > 1 {
            bytes.extend(self.read(r, body.data_start + 1, n - 1)?);
        }
        let Some((track, _, _)) = ebml::read_vint(&bytes).filter(|&(t, _, _)| t > 0) else {
            return ebml::parse_err(body.data_start, "bad block track number");
        };
        let Some(&encodings) = self.encodings.get(&track) else {
            return Ok(if self.refused.contains_key(&track) {
                CompleteBlock::Refused(track)
            } else {
                CompleteBlock::Skipped
            });
        };
        if has_codec_state {
            self.codec_state.insert(track);
        }
        if (n + 3) as u64 > end - body.data_start {
            return Ok(self.refuse(
                track,
                Error::Parse {
                    offset: body.data_start,
                    msg: "block too short".into(),
                },
            ));
        }
        bytes.extend(self.read(r, body.data_start + n as u64, 3)?);
        let (_, relative, prefix, flags) = match parse_block_header(&bytes, body.data_start) {
            Ok(header) => header,
            Err(error) => return Ok(self.refuse(track, error)),
        };
        if flags & 0x08 != 0 {
            self.invisible.insert(track);
        }
        let at = body.data_start + prefix as u64;
        let size = usize::try_from(end - at).unwrap_or(usize::MAX);
        self.blocks = self
            .blocks
            .checked_sub(1)
            .ok_or_else(|| complete_limit("subtitle blocks"))?;
        let compressed = encodings
            .iter()
            .any(|e| e.scope & mkv::SCOPE_FRAMES != 0 && matches!(e.encoding, Encoding::Zlib));
        let input_limit = if compressed {
            usize::try_from(MAX_BLOCK).expect("bounded block size")
        } else {
            self.payload
        };
        if size > input_limit {
            return Ok(self.refuse(track, complete_limit("subtitle bytes")));
        }
        let input = self.read(r, at, size)?;
        let cap = self.payload.min(self.decode_work);
        let payload = decode_bounded(input, encodings, mkv::SCOPE_FRAMES, Some(cap));
        // Failed decodes can have expanded up to the cap. Bound that extra work as well as
        // the total successfully decoded payload, even for tracks we later drop.
        self.decode_work -= payload.as_ref().map_or(cap, Vec::len);
        let payload = match payload {
            Ok(payload) => payload,
            Err(_) if cap < self.payload => return Err(complete_limit("subtitle decode work")),
            Err(error) => return Ok(self.refuse(track, error)),
        };
        self.payload -= payload.len();
        Ok(CompleteBlock::Found(Parsed {
            track,
            relative,
            duration,
            payload,
        }))
    }

    fn block_group(&mut self, r: &Reader, group: &Header) -> Result<(Header, Option<u64>, bool)> {
        let mut body = None;
        let mut duration = None;
        let mut has_codec_state = false;
        let end = group.end().expect("bounded by the Cluster");
        let mut pos = group.data_start;
        while pos < end {
            let child = self.header(r, pos, end)?;
            let next = bounded_end(&child, end)?;
            match child.id {
                mkv::BLOCK => {
                    if body.replace(child).is_some() {
                        return ebml::parse_err(pos, "multiple Blocks in a BlockGroup");
                    }
                }
                mkv::BLOCK_DURATION => {
                    let d = self.uint(r, &child)?;
                    if duration.replace(d).is_some() {
                        return ebml::parse_err(pos, "multiple durations in a BlockGroup");
                    }
                }
                mkv::CODEC_STATE => has_codec_state = true,
                _ => {}
            }
            pos = next;
        }
        let Some(body) = body else {
            return ebml::parse_err(group.offset, "BlockGroup without a Block");
        };
        Ok((body, duration, has_codec_state))
    }

    fn refuse(&mut self, track: u64, error: Error) -> CompleteBlock {
        self.encodings.remove(&track);
        self.refused.insert(track, error);
        CompleteBlock::Refused(track)
    }

    fn uint(&mut self, r: &Reader, h: &Header) -> Result<u64> {
        let size = h
            .size
            .filter(|n| (1..=8).contains(n))
            .ok_or_else(|| Error::Parse {
                offset: h.offset,
                msg: "invalid unsigned integer size".into(),
            })?;
        Ok(ebml::uint(&self.read(
            r,
            h.data_start,
            usize::try_from(size).expect("at most 8 bytes"),
        )?))
    }
}

fn bounded_end(h: &Header, parent_end: u64) -> Result<u64> {
    match h.end() {
        Some(end) if end <= parent_end => Ok(end),
        Some(_) => ebml::parse_err(h.offset, "element runs past the end of its parent"),
        None => ebml::parse_err(h.offset, "unknown-size element"),
    }
}

/// Every block of `tracks`, found by walking the Clusters element by element. Reads only element
/// headers and the first bytes of each block, except for the blocks it keeps.
fn walk_clusters(
    r: &Reader,
    layout: &Layout,
    tracks: &HashSet<u64>,
    mut complete: Option<&mut Complete>,
) -> Result<HashMap<u64, Vec<Block>>> {
    let mut out = Kept::default();
    let first = if complete.is_some() {
        Some(layout.segment_data)
    } else {
        layout.first_cluster
    };
    let Some(mut pos) = first else {
        return Ok(out.blocks);
    };
    while pos < layout.segment_end {
        let header = match &mut complete {
            Some(proof) => proof.header(r, pos, layout.segment_end),
            None => r.header_at(pos),
        };
        let h = match header {
            Ok(h) => h,
            // The cut in a file cut short fell inside this header: the walk is over.
            Err(Error::Parse { .. }) if cut_in_header(r, layout, pos) => break,
            Err(e) => return Err(e),
        };
        let Some(end) = h.end() else {
            return Err(Error::Unsupported(format!(
                "unknown-size element {:#X} at byte {pos}",
                h.id
            )));
        };
        if let Some(proof) = &mut complete {
            bounded_end(&h, layout.segment_end)?;
            if h.id == mkv::INFO && layout.info_data != Some(h.data_start) {
                // A late Info not reached by the index may give a different scale.
                proof.ambiguous_timestamp_scale = true;
            }
        }
        if h.id == mkv::CLUSTER {
            // The Cluster the cut falls in is read up to the cut.
            let cut = layout.truncated.is_some() && end > layout.segment_end;
            walk_cluster(
                r,
                &h,
                end.min(layout.segment_end),
                cut,
                tracks,
                &mut out,
                complete.as_deref_mut(),
            )?;
        }
        pos = end;
    }
    Ok(out.blocks)
}

/// Whether a file cut short ends within an element header's length of `pos`.
fn cut_in_header(r: &Reader, layout: &Layout, pos: u64) -> bool {
    layout.truncated.is_some() && r.file_size().saturating_sub(pos) < ebml::MAX_HEADER as u64
}

/// One Cluster, whose data runs from `cluster.data_start` to `end`. `cut`: the file ends at `end`,
/// inside this Cluster, so an element that runs past it is where the walk stops, not an error.
fn walk_cluster(
    r: &Reader,
    cluster: &Header,
    end: u64,
    cut: bool,
    tracks: &HashSet<u64>,
    out: &mut Kept,
    mut complete: Option<&mut Complete>,
) -> Result<()> {
    let mut cluster_ts = None;
    let mut pos = cluster.data_start;
    while pos < end {
        let mut head = Vec::new();
        let header = if let Some(proof) = &mut complete {
            proof.header(r, pos, end)
        } else {
            head = r.peek(pos, 32)?;
            ebml::parse_header(&head, pos)
        };
        let c = match header {
            Ok(c) => c,
            Err(Error::Parse { .. }) if cut && end - pos < ebml::MAX_HEADER as u64 => break,
            Err(e) => return Err(e),
        };
        let Some(c_end) = c.end() else {
            return ebml::parse_err(pos, "unknown-size element inside a Cluster");
        };
        if cut && c_end > end {
            break;
        }
        if complete.is_some() {
            bounded_end(&c, end)?;
        }
        match c.id {
            mkv::TIMESTAMP => {
                let ts = if let Some(proof) = &mut complete {
                    if cluster_ts.is_some() {
                        return ebml::parse_err(pos, "multiple Cluster timestamps");
                    }
                    proof.uint(r, &c)?
                } else {
                    // An unsigned integer is at most 8 bytes. A longer one is a corrupt size, and
                    // reading it would pull up to the rest of a multi-GB file into memory.
                    let len = c_end - c.data_start;
                    if len > 8 {
                        return ebml::parse_err(pos, format!("Cluster Timestamp of {len} bytes"));
                    }
                    let v = bytes_at(r, &head, pos, c.data_start, len)?;
                    ebml::uint(&v)
                };
                // One no i64 holds is an error for a block that needs it, and only then.
                cluster_ts = Some((pos, i64::try_from(ts).ok()));
            }
            mkv::SIMPLE_BLOCK | mkv::BLOCK_GROUP => {
                let parsed = if let Some(proof) = &mut complete {
                    match proof.block(r, &c)? {
                        CompleteBlock::Found(parsed) => Some(parsed),
                        skipped => {
                            if let CompleteBlock::Refused(track) = skipped {
                                // Even a refused track is part of the requested structural walk.
                                cluster_time(cluster_ts, pos)?;
                                out.blocks.remove(&track);
                            }
                            pos = c_end;
                            continue;
                        }
                    }
                } else {
                    if !tracks.contains(&block_track(r, &c, &head)?) {
                        pos = c_end;
                        continue;
                    }
                    None
                };
                let ts = cluster_time(cluster_ts, pos)?;
                let parsed = if let Some(parsed) = parsed {
                    parsed
                } else {
                    if c_end > end {
                        return ebml::parse_err(pos, "block runs past the end of its Cluster");
                    }
                    if c_end - pos > MAX_BLOCK {
                        return ebml::parse_err(
                            pos,
                            format!("block of {} bytes is too large", c_end - pos),
                        );
                    }
                    let len = usize::try_from(c_end - pos).unwrap_or(usize::MAX);
                    parse_block_element(&r.read_exact(pos, len)?, pos)?
                };
                let Some(timestamp) = ts.checked_add(i64::from(parsed.relative)) else {
                    return ebml::parse_err(pos, "block timestamp out of range");
                };
                out.push(Block {
                    track: parsed.track,
                    position: pos,
                    timestamp,
                    duration: parsed.duration,
                    payload: parsed.payload,
                })?;
            }
            _ => {}
        }
        pos = c_end;
    }
    Ok(())
}

fn cluster_time(timestamp: Option<(u64, Option<i64>)>, block_at: u64) -> Result<i64> {
    match timestamp {
        Some((_, Some(ts))) => Ok(ts),
        Some((at, None)) => ebml::parse_err(at, "Cluster timestamp out of range"),
        None => ebml::parse_err(block_at, "block before its Cluster's Timestamp"),
    }
}

/// The track number of the SimpleBlock or BlockGroup `h`, whose first bytes are `head`.
fn block_track(r: &Reader, h: &Header, head: &[u8]) -> Result<u64> {
    let body_at = if h.id == mkv::SIMPLE_BLOCK {
        h.data_start
    } else {
        // A BlockGroup's Block is normally its first child; look further only when it is not.
        let end = h.end().unwrap_or(h.data_start);
        let mut pos = h.data_start;
        loop {
            if pos >= end {
                return ebml::parse_err(h.offset, "BlockGroup without a Block");
            }
            let child = ebml::parse_header(&bytes_at(r, head, h.offset, pos, 12)?, pos)?;
            if child.id == mkv::BLOCK {
                break child.data_start;
            }
            let Some(child_end) = child.end() else {
                return ebml::parse_err(pos, "unknown-size element inside a BlockGroup");
            };
            pos = child_end;
        }
    };
    let body = bytes_at(r, head, h.offset, body_at, 8)?;
    match ebml::read_vint(&body) {
        Some((track, _, _)) => Ok(track),
        None => ebml::parse_err(body_at, "bad block track number"),
    }
}

/// `n` bytes at `at` (fewer where the file ends): from `head`, read at `head_at`, when it holds
/// them, else from the file.
fn bytes_at<'a>(
    r: &Reader,
    head: &'a [u8],
    head_at: u64,
    at: u64,
    n: u64,
) -> Result<Cow<'a, [u8]>> {
    let n = usize::try_from(n).unwrap_or(usize::MAX);
    let skip = usize::try_from(at.saturating_sub(head_at)).unwrap_or(usize::MAX);
    match head.get(skip..skip.saturating_add(n)) {
        Some(s) if at >= head_at => Ok(Cow::Borrowed(s)),
        _ => Ok(Cow::Owned(r.peek(at, n)?)),
    }
}

/// The largest Cluster read whole by [`each_cluster`]: real ones are far smaller.
const MAX_CLUSTER: u64 = 512 << 20;

/// Each Cluster from the element at `pos` on, read whole, in file order: `f` gets its data's
/// offset and bytes, and says whether to go on.
fn each_cluster(
    r: &Reader,
    layout: &Layout,
    mut pos: u64,
    mut f: impl FnMut(u64, &[u8]) -> Result<bool>,
) -> Result<()> {
    while pos < layout.segment_end {
        let h = r.header_at(pos)?;
        let Some(end) = h.end() else {
            return Err(Error::Unsupported(format!(
                "unknown-size element {:#X} at byte {pos}",
                h.id
            )));
        };
        if h.id == mkv::CLUSTER {
            let size = end - h.data_start;
            if size > MAX_CLUSTER || end > r.file_size() {
                return ebml::parse_err(pos, format!("Cluster of {size} bytes"));
            }
            let data = r.read_exact(h.data_start, usize::try_from(size).unwrap_or(usize::MAX))?;
            if !f(h.data_start, &data)? {
                return Ok(());
            }
        }
        pos = end;
    }
    Ok(())
}

/// A block's body (a Block's or SimpleBlock's data), as a Cluster holds it.
struct Body<'a> {
    /// Its offset, for errors.
    at: u64,
    data: &'a [u8],
    /// The BlockGroup's BlockDuration, in TimestampScale units, if it has one.
    duration: Option<u64>,
}

/// The block a Cluster child holds, given as `(id, offset, data)` the way [`ebml::children`]
/// gives it; `None` for any other child, and for a BlockGroup without a Block.
fn block_body(id: u32, at: u64, child: &[u8]) -> Result<Option<Body<'_>>> {
    Ok(match id {
        mkv::SIMPLE_BLOCK => Some(Body {
            at,
            data: child,
            duration: None,
        }),
        mkv::BLOCK_GROUP => {
            let kids = ebml::children(child, at)?;
            let duration = kids
                .iter()
                .find(|(cid, _, _)| *cid == mkv::BLOCK_DURATION)
                .map(|(_, _, v)| ebml::uint(v));
            kids.into_iter()
                .find(|(cid, _, _)| *cid == mkv::BLOCK)
                .map(|(_, at, data)| Body { at, data, duration })
        }
        _ => None,
    })
}

/// Every frame of every track, in file order, as `(track number, frame)`: lacing and content
/// encodings undone. Reads the whole file, a Cluster at a time: for checking a remux frame by frame.
pub fn each_frame(r: &Reader, layout: &Layout, mut f: impl FnMut(u64, &[u8])) -> Result<()> {
    each_frame_while(r, layout, |track, frame| {
        f(track, frame);
        true
    })
}

/// As [`each_frame`], for as long as `f` says to go on: a check that was cancelled stops reading
/// the file there.
pub fn each_frame_while(
    r: &Reader,
    layout: &Layout,
    mut f: impl FnMut(u64, &[u8]) -> bool,
) -> Result<()> {
    let encodings: HashMap<u64, &[ContentEncoding]> = layout
        .tracks
        .iter()
        .map(|t| (t.number, t.encodings.as_slice()))
        .collect();
    let Some(first) = layout.first_cluster else {
        return Ok(());
    };
    each_cluster(r, layout, first, |data_start, data| {
        for (id, at, child) in ebml::children(data, data_start)? {
            let Some(body) = block_body(id, at, child)? else {
                continue;
            };
            let (track, frames) = frames(body.data, body.at)?;
            let enc = encodings.get(&track).copied().unwrap_or_default();
            for frame in frames {
                if !f(track, &decode(frame.to_vec(), enc, mkv::SCOPE_FRAMES)?) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    })
}

/// A frame's time and what it holds, for telling whether a remux kept each frame where it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timed {
    /// `None` for a frame laced behind its block's first with no duration to time it by.
    pub time_ns: Option<i128>,
    /// Of the frame, its content encodings undone.
    pub hash: u64,
}

/// The frames of the tracks numbered `tracks` whose times fall in `from_ns..to_ns`, by track
/// number, in file order. Reads the Clusters from the last Cue at or before `from_ns` that leads to
/// a Cluster starting no later (the first Cluster, without one) to the first that starts past
/// `to_ns`. A frame laced behind a block's first is timed by the track's DefaultDuration, or the
/// block's duration split evenly over its frames; with neither, it has no time, and is given if its
/// block's falls in the span.
pub fn frames_between(
    r: &Reader,
    layout: &Layout,
    from_ns: i128,
    to_ns: i128,
    tracks: &[u64],
) -> Result<HashMap<u64, Vec<Timed>>> {
    let scale = i128::from(layout.timestamp_scale);
    let wanted: HashMap<u64, &Track> = layout
        .tracks
        .iter()
        .filter(|t| tracks.contains(&t.number))
        .map(|t| (t.number, t))
        .collect();
    let mut out: HashMap<u64, Vec<Timed>> = HashMap::new();
    // The last cue at or before `from_ns` that leads to a Cluster starting no later. One that leads
    // past the Segment, to anything but a Cluster, or to a later Cluster is corrupt: reading from
    // there would miss the span's first frames.
    let mut cued: Vec<(u64, u64)> = layout
        .cues
        .iter()
        .filter(|c| i128::from(c.time) * scale <= from_ns)
        .filter_map(|c| Some((c.time, layout.cluster_at(c)?)))
        .collect();
    cued.sort_unstable();
    // Cues to one Cluster ask about it again: from the window's bytes, unless a cue to another
    // Cluster came between (another few bytes read).
    let mut window = Window::default();
    let mut start = layout.first_cluster;
    for (_, at) in cued.into_iter().rev() {
        if let Some((_, ts)) = cluster_timestamp(r, &mut window, at)?
            && i128::from(ts) * scale <= from_ns
        {
            start = Some(at);
            break;
        }
    }
    let Some(start) = start else {
        return Ok(out);
    };
    each_cluster(r, layout, start, |data_start, data| {
        let mut cluster_ts = None;
        for (id, at, child) in ebml::children(data, data_start)? {
            if id == mkv::TIMESTAMP {
                // One no i64 holds is no time, as walking: an error for a wanted block, and only
                // then. Nor does it say the Cluster starts past the span.
                let ts = i64::try_from(ebml::uint(child))
                    .ok()
                    .map(|ts| i128::from(ts) * scale);
                if ts.is_some_and(|ts| ts > to_ns) {
                    return Ok(false);
                }
                cluster_ts = Some((at, ts));
                continue;
            }
            let Some(Body {
                at,
                data: body,
                duration,
            }) = block_body(id, at, child)?
            else {
                continue;
            };
            // The track first: a block of a track not asked for is passed over, its lacing and
            // its Cluster's time unread, as walking.
            let Some((track, n, _)) = ebml::read_vint(body) else {
                return ebml::parse_err(at, "bad block track number");
            };
            let Some(t) = wanted.get(&track) else {
                continue;
            };
            let Some((ts_at, ts)) = cluster_ts else {
                return ebml::parse_err(at, "block before its Cluster's Timestamp");
            };
            let Some(ts) = ts else {
                return ebml::parse_err(ts_at, "Cluster timestamp out of range");
            };
            // After the track number, the block's 16-bit time relative to its Cluster's.
            let Some(&[hi, lo]) = body.get(n..n + 2) else {
                return ebml::parse_err(at, "block too short");
            };
            let (_, frames) = frames(body, at)?;
            let block_ns = ts + i128::from(i16::from_be_bytes([hi, lo])) * scale;
            let duration = duration.map(|d| i128::from(d) * scale);
            let times = lace_times(block_ns, frames.len(), t.default_duration, duration);
            for (frame, time_ns) in frames.into_iter().zip(times) {
                let when = time_ns.unwrap_or(block_ns);
                if when < from_ns || when >= to_ns {
                    continue;
                }
                let mut hasher = DefaultHasher::new();
                decode(frame.to_vec(), &t.encodings, mkv::SCOPE_FRAMES)?.hash(&mut hasher);
                out.entry(track).or_default().push(Timed {
                    time_ns,
                    hash: hasher.finish(),
                });
            }
        }
        Ok(true)
    })?;
    Ok(out)
}

/// The times of the `count` frames laced in a block at `block_ns`: one a frame duration after the
/// other, by the track's DefaultDuration or else the block's duration (ns) split evenly. Without
/// either, only the first frame's time is known. mkvmerge laces Vorbis eight to a block that way.
fn lace_times(
    block_ns: i128,
    count: usize,
    default_duration: Option<u64>,
    block_duration: Option<i128>,
) -> Vec<Option<i128>> {
    let n = i128::try_from(count).unwrap_or(i128::MAX).max(1);
    let step = default_duration
        .map(i128::from)
        .or(block_duration.map(|d| d / n));
    (0..n)
        .map(|i| match (i, step) {
            (0, _) => Some(block_ns),
            (_, Some(step)) => Some(block_ns + step * i),
            (_, None) => None,
        })
        .collect()
}

/// A Block or SimpleBlock body's track number and frames, its lacing (Xiph, EBML or fixed-size)
/// undone. `at` is the body's offset, for errors.
fn frames(body: &[u8], at: u64) -> Result<(u64, Vec<&[u8]>)> {
    let Some((track, n, _)) = ebml::read_vint(body) else {
        return ebml::parse_err(at, "bad block track number");
    };
    let Some((&flags, data)) = body.get(n + 2..).and_then(<[u8]>::split_first) else {
        return ebml::parse_err(at, "block too short");
    };
    let lacing = (flags >> 1) & 3;
    if lacing == 0 {
        return Ok((track, vec![data]));
    }
    let bad = || ebml::parse_err(at, "bad lacing");
    let Some((&last, mut rest)) = data.split_first() else {
        return bad();
    };
    let count = usize::from(last) + 1;
    let mut sizes: Vec<usize> = Vec::with_capacity(count);
    match lacing {
        // Xiph: each size but the last as a run of 255s and a final byte below 255.
        1 => {
            for _ in 1..count {
                let mut size = 0;
                loop {
                    let Some((&b, r)) = rest.split_first() else {
                        return bad();
                    };
                    rest = r;
                    size += usize::from(b);
                    if b != 255 {
                        break;
                    }
                }
                sizes.push(size);
            }
        }
        // Fixed: every frame the same size.
        2 => {
            if rest.len() % count != 0 {
                return bad();
            }
            sizes = vec![rest.len() / count; count - 1];
        }
        // EBML: the first size, then each next one as a signed difference from the one before.
        _ => {
            let Some((first, len, _)) = ebml::read_vint(rest) else {
                return bad();
            };
            rest = &rest[len..];
            // A size is held to what is left as it is read: a vint gives one up to 2^56, and
            // differences add up, so sizes taken at their word could overflow the sums below.
            let fits = |size: u64, rest: &[u8]| {
                usize::try_from(size)
                    .ok()
                    .filter(|&size| size <= rest.len())
            };
            let Some(first) = fits(first, rest) else {
                return bad();
            };
            sizes.push(first);
            for _ in 2..count {
                let Some((raw, len, _)) = ebml::read_vint(rest) else {
                    return bad();
                };
                rest = &rest[len..];
                let bias = (1i128 << (7 * len - 1)) - 1;
                let prev = *sizes.last().unwrap_or(&0) as i128;
                let size = u64::try_from(prev + i128::from(raw) - bias).ok();
                let Some(size) = size.and_then(|size| fits(size, rest)) else {
                    return bad();
                };
                sizes.push(size);
            }
        }
    }
    let Some(laced) = sizes.iter().try_fold(0usize, |sum, &s| sum.checked_add(s)) else {
        return bad();
    };
    if laced > rest.len() {
        return bad();
    }
    sizes.push(rest.len() - laced);
    let mut out = Vec::with_capacity(count);
    for size in sizes {
        let (frame, r) = rest.split_at(size);
        out.push(frame);
        rest = r;
    }
    Ok((track, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::FileExt;

    /// A block body for track 1: timestamp 0, `flags`, then `data`.
    fn body(flags: u8, data: &[u8]) -> Vec<u8> {
        [&[0x81, 0, 0, flags][..], data].concat()
    }

    #[test]
    fn lacing_is_undone_in_all_three_kinds() {
        // Frames "ab", "c", "def" (fixed-size lacing: "ab", "cd", "ef").
        let xiph = body(0x02, &[2, 2, 1, b'a', b'b', b'c', b'd', b'e', b'f']);
        let fixed = body(0x04, &[2, b'a', b'b', b'c', b'd', b'e', b'f']);
        // EBML: first size 2 (0x82), then 1 - 2 = -1 as a 1-byte signed vint: 0x80 | (0x3F - 1).
        let ebml = body(
            0x06,
            &[2, 0x82, 0x80 | 0x3E, b'a', b'b', b'c', b'd', b'e', b'f'],
        );
        let none = body(0x80, b"abc");
        let got = |b: &[u8]| frames(b, 0).unwrap().1.concat_with_bars();
        assert_eq!(got(&xiph), "ab|c|def");
        assert_eq!(got(&fixed), "ab|cd|ef");
        assert_eq!(got(&ebml), "ab|c|def");
        assert_eq!(got(&none), "abc");
        assert!(
            frames(&body(0x02, &[2, 9, 9]), 0).is_err(),
            "sizes past the end"
        );
        assert!(
            frames(&body(0x04, &[1, b'a', b'b', b'c']), 0).is_err(),
            "3 bytes in 2"
        );
    }

    #[test]
    fn ebml_lacing_whose_sizes_overflow_is_bad_lacing_not_a_panic() {
        // 256 frames: a first size of 2^56 - 1, then 254 differences of +2^55 each. The sizes
        // climb to 2^63, and their sum is past what a usize holds.
        let most = [0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
        let data = [&[255][..], &most.repeat(255)].concat();
        let err = frames(&body(0x06, &data), 7).unwrap_err();
        assert_eq!(err.to_string(), "parse error at byte 7: bad lacing");
        // A first size alone past the block, and a difference that takes the size below zero.
        assert!(frames(&body(0x06, &[1, 0x84, b'a', b'b', b'c']), 0).is_err());
        assert!(frames(&body(0x06, &[2, 0x81, 0x80, b'a', b'b', b'c']), 0).is_err());
        // Sizes that fill the block exactly leave an empty last frame.
        let full = body(0x06, &[2, 0x82, 0x80 | 0x3E, b'a', b'b', b'c']);
        assert_eq!(frames(&full, 0).unwrap().1.concat_with_bars(), "ab|c|");
    }

    trait Bars {
        fn concat_with_bars(&self) -> String;
    }

    impl Bars for Vec<&[u8]> {
        fn concat_with_bars(&self) -> String {
            self.iter()
                .map(|f| String::from_utf8_lossy(f).into_owned())
                .collect::<Vec<_>>()
                .join("|")
        }
    }

    #[test]
    fn every_frame_of_a_file_comes_out_once() {
        let (r, layout) = mkv::open(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/apply.mkv"
        )))
        .unwrap();
        let mut count: HashMap<u64, u64> = HashMap::new();
        each_frame(&r, &layout, |track, _| {
            *count.entry(track).or_default() += 1;
        })
        .unwrap();
        for t in &layout.tracks {
            assert_eq!(
                count.get(&t.number),
                layout.frame_counts.get(&t.uid),
                "track {}",
                t.id
            );
        }
    }

    #[test]
    fn laced_frames_are_timed_one_frame_duration_apart() {
        // MP3 frames of 24 ms, as mkvmerge laces them (eight to a block; three here).
        assert_eq!(
            lace_times(1_000, 3, Some(24_000_000), Some(1)),
            [Some(1_000), Some(24_001_000), Some(48_001_000)]
        );
        // No DefaultDuration: the block's duration split evenly.
        assert_eq!(
            lace_times(0, 4, None, Some(100)),
            [Some(0), Some(25), Some(50), Some(75)]
        );
        // Neither: only the first frame has a time.
        assert_eq!(lace_times(7, 3, None, None), [Some(7), None, None]);
        assert_eq!(lace_times(7, 1, None, None), [Some(7)]);
    }

    #[test]
    fn frames_between_gives_each_frame_in_the_span_with_its_time() {
        let (r, layout) = mkv::open(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/audio.mkv"
        )))
        .unwrap();
        let all = frames_between(&r, &layout, 0, i128::MAX, &[1, 2]).unwrap();
        for t in &layout.tracks[..2] {
            let frames = &all[&t.number];
            assert_eq!(
                Some(&(frames.len() as u64)),
                layout.frame_counts.get(&t.uid),
                "track {}",
                t.id
            );
            assert!(frames.windows(2).all(|w| w[0].time_ns < w[1].time_ns));
            assert!(frames.iter().all(|f| f.time_ns.is_some()));
        }
        // Track 2 is track 1 muxed 27 ms late: the same frames, each 27 ms on.
        assert_eq!(all[&1][5].hash, all[&2][5].hash);
        let (late, main) = (all[&2][5].time_ns.unwrap(), all[&1][5].time_ns.unwrap());
        assert!((late - main - 27_000_000).abs() < 1_000_000);
        // 10-11 s: every frame from 10 s up to 11 s, 128 ms apart, and none outside.
        let span = frames_between(&r, &layout, 10_000_000_000, 11_000_000_000, &[1]).unwrap();
        let times: Vec<i128> = span[&1].iter().filter_map(|f| f.time_ns).collect();
        assert_eq!(times.len(), 7, "{times:?}");
        assert!(
            (10_000_000_000..10_128_000_000).contains(&times[0])
                && (10_872_000_000..11_000_000_000).contains(&times[6]),
            "{times:?}"
        );
    }

    #[test]
    fn decode_undoes_zlib_then_header_strip_in_order() {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(b"logue: hello").unwrap();
        let encodings = [
            ContentEncoding {
                order: 1,
                scope: mkv::SCOPE_FRAMES,
                encoding: Encoding::Zlib,
            },
            ContentEncoding {
                order: 0,
                scope: mkv::SCOPE_FRAMES,
                encoding: Encoding::HeaderStrip(b"Dia".to_vec()),
            },
        ];
        let out = decode(z.finish().unwrap(), &encodings, mkv::SCOPE_FRAMES).unwrap();
        assert_eq!(out, b"Dialogue: hello");
    }

    #[test]
    fn decode_stops_inflating_a_zlib_payload_at_its_limit() {
        let zlib = [ContentEncoding {
            order: 0,
            scope: mkv::SCOPE_FRAMES | mkv::SCOPE_CODEC_PRIVATE,
            encoding: Encoding::Zlib,
        }];
        // A run of one byte: about 64 KiB of deflate for the whole limit.
        let deflated = |len: usize| {
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            z.write_all(&vec![b'x'; len]).unwrap();
            z.finish().unwrap()
        };
        let fits = deflated(MAX_INFLATED);
        assert!(fits.len() < 1 << 20, "{} bytes", fits.len());
        let out = decode(fits, &zlib, mkv::SCOPE_FRAMES).unwrap();
        assert_eq!(out.len(), MAX_INFLATED);
        // One byte more is refused, for a frame and for a CodecPrivate read unguarded.
        let over = deflated(MAX_INFLATED + 1);
        let err = decode(over.clone(), &zlib, mkv::SCOPE_FRAMES).unwrap_err();
        assert_eq!(
            err.to_string(),
            "unsupported: zlib payload inflates past 64 MiB"
        );
        let (_, _, mut track) = typos();
        track.encodings = zlib.to_vec();
        track.codec_private = over;
        let err = decode_codec_private(&track, false).unwrap_err();
        assert!(err.to_string().contains("inflates past"), "{err}");
    }

    #[test]
    fn decode_skips_encodings_outside_the_scope() {
        let encodings = [ContentEncoding {
            order: 0,
            scope: mkv::SCOPE_FRAMES,
            encoding: Encoding::Zlib,
        }];
        let out = decode(b"raw".to_vec(), &encodings, mkv::SCOPE_CODEC_PRIVATE).unwrap();
        assert_eq!(out, b"raw");
    }

    #[test]
    fn guarded_codec_private_decode_limits_ordinary_header_bytes() {
        let header = b"[Script Info]\nTitle: Example\n";
        let decode_header = |data: &[u8], encodings: &[_], budget| {
            decode_bounded(
                data.to_vec(),
                encodings,
                mkv::SCOPE_CODEC_PRIVATE,
                Some(budget),
            )
        };
        assert_eq!(decode_header(header, &[], header.len()).unwrap(), header);
        assert!(decode_header(header, &[], header.len() - 1).is_err());

        let encodings = [ContentEncoding {
            order: 0,
            scope: mkv::SCOPE_CODEC_PRIVATE,
            encoding: Encoding::HeaderStrip(b"[Script Info]\n".to_vec()),
        }];
        let title = b"Title: Example\n";
        assert_eq!(
            decode_header(title, &encodings, header.len()).unwrap(),
            header
        );
        assert!(decode_header(title, &encodings, header.len() - 1).is_err());
        assert_eq!(
            decode(title.to_vec(), &encodings, mkv::SCOPE_CODEC_PRIVATE).unwrap(),
            header
        );
    }

    #[test]
    fn decode_refuses_unsupported_encodings() {
        let encodings = [ContentEncoding {
            order: 0,
            scope: mkv::SCOPE_FRAMES,
            encoding: Encoding::Unsupported("encryption".into()),
        }];
        let err = decode(b"x".to_vec(), &encodings, mkv::SCOPE_FRAMES).unwrap_err();
        assert!(
            matches!(err, Error::Unsupported(ref w) if w == "encryption"),
            "{err}"
        );
    }

    #[test]
    fn block_body_parses_track_time_and_frame() {
        let p = parse_block(&[0x82, 0xFF, 0xFE, 0x80, b'h', b'i'], 0, Some(5)).unwrap();
        assert_eq!((p.track, p.relative, p.duration), (2, -2, Some(5)));
        assert_eq!(p.payload, b"hi");
    }

    #[test]
    fn laced_blocks_are_refused() {
        let err = parse_block(&[0x81, 0, 0, 0x02, 0], 7, None).unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)), "{err}");
    }

    #[test]
    fn a_huge_block_size_is_refused_without_reading_it() {
        // A SimpleBlock claiming 2^40 bytes, at the start of a 100-byte file.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        let mut bytes = vec![0xA3, 0x01, 0x00, 0x01, 0, 0, 0, 0, 0];
        bytes.resize(100, 0);
        std::fs::write(&path, &bytes).unwrap();
        let r = Reader::open(&path).unwrap();
        let err = Window::default().element(&r, 0).unwrap_err();
        assert!(err.to_string().contains("too large"), "{err}");
    }

    /// typos.mkv opened, with its one text track.
    fn typos() -> (Reader, Layout, Track) {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/typos.mkv");
        let (r, layout) = mkv::open(std::path::Path::new(path)).unwrap();
        let track = layout.tracks[0].clone();
        (r, layout, track)
    }

    #[test]
    fn a_cue_whose_position_overflows_is_no_cue_to_trust() {
        let (r, layout, track) = typos();
        assert!(
            via_cues(&r, &layout, &track).unwrap().is_some(),
            "its Cues are good"
        );
        // Past the end of the number, just short of it, and past the Segment, for the Cluster and
        // for the block in it; and a block that would start in the Segment's last byte but for its
        // Cluster's header.
        let near = u64::MAX - layout.segment_data - 10;
        let corrupt: [fn(&mut Cue, u64, &Layout); 7] = [
            |c, _, _| c.cluster = u64::MAX,
            |c, near, _| c.cluster = near,
            |c, _, _| c.cluster = 1 << 40,
            |c, _, _| c.relative = Some(u64::MAX),
            |c, near, _| c.relative = Some(near),
            |c, _, _| c.relative = Some(1 << 40),
            |c, _, l| c.relative = Some(l.segment_end - 1 - l.segment_data - c.cluster),
        ];
        for (i, corrupt) in corrupt.iter().enumerate() {
            let mut bad = layout.clone();
            let cue = bad
                .cues
                .iter_mut()
                .find(|c| c.track == track.number)
                .unwrap();
            corrupt(cue, near, &layout);
            assert_eq!(via_cues(&r, &bad, &track).unwrap(), None, "case {i}");
        }
    }

    /// A file of one Cluster: Timestamp `i64::MAX`, then a SimpleBlock for track 1 at +1.
    fn cluster_at_the_end_of_time() -> (tempfile::TempDir, Reader) {
        one_cluster_file(i64::MAX.to_be_bytes(), 1)
    }

    /// A file of one Cluster: Timestamp `timestamp`, then a SimpleBlock for track 1 at `relative`.
    fn one_cluster_file(timestamp: [u8; 8], relative: i8) -> (tempfile::TempDir, Reader) {
        let [hi, lo] = i16::from(relative).to_be_bytes();
        let timestamp = [&[0xE7, 0x88][..], &timestamp].concat();
        let block = [0xA3, 0x85, 0x81, hi, lo, 0x80, b'x'];
        let data = [timestamp.as_slice(), &block].concat();
        let cluster = [
            &[
                0x1F,
                0x43,
                0xB6,
                0x75,
                0x80 | u8::try_from(data.len()).unwrap(),
            ][..],
            &data,
        ]
        .concat();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::write(&path, cluster).unwrap();
        let r = Reader::open(&path).unwrap();
        (dir, r)
    }

    #[test]
    fn a_block_timestamp_past_the_end_of_time_is_an_error() {
        let (_dir, r) = cluster_at_the_end_of_time();
        let h = r.header_at(0).unwrap();
        let mut out = Kept::default();
        let end = h.end().unwrap();
        let err =
            walk_cluster(&r, &h, end, false, &HashSet::from([1]), &mut out, None).unwrap_err();
        assert!(
            err.to_string().contains("block timestamp out of range"),
            "{err}"
        );
    }

    #[test]
    fn a_cue_to_a_block_timestamp_past_the_end_of_time_is_no_cue_to_trust() {
        let (_dir, r) = cluster_at_the_end_of_time();
        let (_, mut layout, mut track) = typos();
        track.number = 1;
        layout.segment_data = 0;
        layout.frame_counts.clear();
        layout.cues = vec![Cue {
            time: 0,
            track: 1,
            cluster: 0,
            relative: Some(10),
        }];
        assert_eq!(via_cues(&r, &layout, &track).unwrap(), None);
    }

    #[test]
    fn a_cluster_timestamp_past_i64_is_an_error_not_the_largest_time() {
        // 2^64 - 1 ticks: no i64 holds it, and a block at 0 would otherwise be read at i64::MAX.
        let (_dir, r) = one_cluster_file([0xFF; 8], 0);
        let h = r.header_at(0).unwrap();
        let mut out = Kept::default();
        let end = h.end().unwrap();
        let err =
            walk_cluster(&r, &h, end, false, &HashSet::from([1]), &mut out, None).unwrap_err();
        assert!(
            err.to_string().contains("Cluster timestamp out of range"),
            "{err}"
        );
        assert_eq!(
            cluster_timestamp(&r, &mut Window::default(), 0).unwrap(),
            None
        );
        // A Cluster none of whose blocks is wanted needs no time: walking past it is fine.
        let mut out = Kept::default();
        walk_cluster(&r, &h, end, false, &HashSet::from([2]), &mut out, None).unwrap();
        assert!(out.blocks.is_empty());
    }

    #[test]
    fn a_cluster_timestamp_longer_than_8_bytes_is_an_error_and_is_not_read() {
        // A Timestamp of 9 bytes, then one whose size claims the megabyte of file after it.
        let nine = [&[0xE7, 0x89][..], &[0; 9]].concat();
        let rest = vec![0xE7, 0x2F, 0xFF, 0xF0];
        for (timestamp, len) in [(nine, 9), (rest, 0xF_FFF0)] {
            let block = [0xA3, 0x85, 0x81, 0, 0, 0x80, b'x'];
            let data = [timestamp.as_slice(), &block].concat();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("f");
            let file = std::fs::File::create(&path).unwrap();
            file.write_all_at(&data, 0).unwrap();
            file.set_len(1 << 20).unwrap();
            let r = Reader::open(&path).unwrap();
            let cluster = Header {
                offset: 0,
                id: mkv::CLUSTER,
                data_start: 0,
                size: Some(r.file_size()),
            };
            let mut out = Kept::default();
            let wanted = HashSet::from([1]);
            let err = walk_cluster(&r, &cluster, r.file_size(), false, &wanted, &mut out, None)
                .unwrap_err();
            assert_eq!(
                err.to_string(),
                format!("parse error at byte 0: Cluster Timestamp of {len} bytes")
            );
            assert!(r.bytes_read() < 64, "{} bytes read", r.bytes_read());
        }
    }

    #[test]
    fn frames_from_a_cue_past_the_segment_start_from_a_good_one() {
        let (r, layout, track) = typos();
        // From the last cue's time, so that cue is where the read starts.
        let last = layout.cues.iter().map(|c| c.time).max().unwrap();
        let from = i128::from(last) * i128::from(layout.timestamp_scale);
        let good = frames_between(&r, &layout, from, i128::MAX, &[track.number]).unwrap();
        assert!(!good.is_empty());
        // Only the last cue past the Segment: the read starts from the one before.
        let mut bad = layout.clone();
        let last = bad.cues.iter_mut().max_by_key(|c| c.time).unwrap();
        last.cluster = 1 << 40;
        assert_eq!(
            frames_between(&r, &bad, from, i128::MAX, &[track.number]).unwrap(),
            good
        );
    }

    #[test]
    fn frames_from_a_cue_to_no_cluster_or_a_later_one_from_a_good_one() {
        let (r, layout, track) = typos();
        // From 7 s, whose cue leads to the Cluster of 7 s; the one of 4 s leads to the one of 1 s.
        let from = 7_000_000_000;
        let good = frames_between(&r, &layout, from, i128::MAX, &[track.number]).unwrap();
        assert_eq!(good[&track.number].len(), 27);
        let seven = |l: &Layout| -> Cue { *l.cues.iter().find(|c| c.time == 7000).unwrap() };
        let cue = seven(&layout);
        let later = layout
            .cues
            .iter()
            .find(|c| c.time == 20_000)
            .unwrap()
            .cluster;
        let head = r.header_at(layout.segment_data + cue.cluster).unwrap();
        let block = head.data_start + cue.relative.unwrap() - layout.segment_data;
        // Its block, a byte into the Cluster's ID, and the Cluster of 20 s.
        for (i, cluster) in [block, cue.cluster + 1, later].into_iter().enumerate() {
            let mut bad = layout.clone();
            bad.cues
                .iter_mut()
                .filter(|c| c.time == 7000)
                .for_each(|c| c.cluster = cluster);
            assert_eq!(seven(&bad).cluster, cluster);
            let got = frames_between(&r, &bad, from, i128::MAX, &[track.number]);
            assert_eq!(got.ok().as_ref(), Some(&good), "case {i}");
        }
    }

    #[test]
    fn a_cluster_timestamp_past_i64_is_no_time_for_a_wanted_frame() {
        // 2^64 - 1 ticks: no i64 holds it, and an i128 would take it as a time of 2^64 - 1 ms.
        let (_dir, r) = one_cluster_file([0xFF; 8], 0);
        let (_, mut layout, track) = typos();
        assert_eq!(track.number, 1);
        layout.segment_data = 0;
        layout.segment_end = r.file_size();
        layout.first_cluster = Some(0);
        layout.cues.clear();
        // However short the span: the Cluster's time says nothing of where it falls.
        for to in [i128::MAX, 1_000_000_000] {
            let err = frames_between(&r, &layout, 0, to, &[1]).unwrap_err();
            assert!(
                err.to_string().contains("Cluster timestamp out of range"),
                "{err}"
            );
        }
        // A Cluster with no wanted frame needs no time.
        assert!(
            frames_between(&r, &layout, 0, i128::MAX, &[2])
                .unwrap()
                .is_empty()
        );
    }

    /// A SimpleBlock for `track` at +0: `flags`, then `data`.
    fn simple_block(track: u8, flags: u8, data: &[u8]) -> Vec<u8> {
        let body = [&[0x80 | track, 0, 0, flags][..], data].concat();
        [&[0xA3, size(body.len())][..], &body].concat()
    }

    /// A one-byte EBML size: up to 126 (127 is the unknown size).
    fn size(len: usize) -> u8 {
        assert!(len < 0x7F, "{len} bytes need a longer size");
        0x80 | u8::try_from(len).unwrap()
    }

    /// A Cluster Timestamp element of `ticks`.
    fn timestamp(ticks: [u8; 8]) -> Vec<u8> {
        [&[0xE7, 0x88][..], &ticks].concat()
    }

    /// A Cluster of these children, in this order.
    fn cluster_of(children: &[Vec<u8>]) -> Vec<u8> {
        let data = children.concat();
        [&[0x1F, 0x43, 0xB6, 0x75, size(data.len())][..], &data].concat()
    }

    /// A Cluster of Timestamp `ticks` holding `blocks`.
    fn cluster(ticks: [u8; 8], blocks: &[Vec<u8>]) -> Vec<u8> {
        cluster_of(&[&[timestamp(ticks)][..], blocks].concat())
    }

    /// A file of `clusters` alone, and a layout reading them: typos.mkv's track 1, and a copy of
    /// it as track 2.
    fn clusters_file(clusters: &[Vec<u8>]) -> (tempfile::TempDir, Reader, Layout) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::write(&path, clusters.concat()).unwrap();
        let r = Reader::open(&path).unwrap();
        let (_, mut layout, _) = typos();
        layout.segment_data = 0;
        layout.segment_end = r.file_size();
        layout.first_cluster = Some(0);
        layout.cues.clear();
        let mut two = layout.tracks[0].clone();
        two.number = 2;
        layout.tracks.push(two);
        (dir, r, layout)
    }

    #[test]
    fn complete_subtitle_read_ignores_indexed_start_and_zero_count() {
        let first = cluster([0; 8], &[simple_block(1, 0x80, b"hidden")]);
        let second = cluster([0; 8], &[simple_block(1, 0x80, b"indexed")]);
        let second_at = first.len() as u64;
        let (_dir, r, mut layout) = clusters_file(&[first, second]);
        layout.first_cluster = Some(second_at);
        layout.frame_counts.insert(layout.tracks[0].uid, 0);
        let complete = read_complete_subtitles(&r, &layout, &[1]).unwrap();
        assert_eq!(
            complete[0]
                .blocks
                .iter()
                .map(|b| b.payload.as_slice())
                .collect::<Vec<_>>(),
            [b"hidden".as_slice(), b"indexed".as_slice()]
        );
        layout.segment_end -= 1;
        assert!(read_complete_subtitles(&r, &layout, &[1]).is_err());
    }

    #[test]
    fn exact_walk_reaches_the_ass_track_after_the_guarded_element_budget_runs_out() {
        let peer = cluster([0; 8], &[simple_block(2, 0x80, &[b'x'; 100])]);
        let packet = b"1,0,D,,0,0,0,,Marker";
        let ass = cluster([0; 8], &[simple_block(1, 0x80, packet)]);
        let (_dir, r, layout) = clusters_file(&[peer, ass]);
        let limited = WalkBudget {
            read: r.file_size(),
            elements: 3,
        };
        let err = read_complete(&r, &layout, &[1], limited).unwrap_err();
        assert!(err.to_string().contains("limit for elements"), "{err}");
        let exact = read_exact_ass(&r, &layout, 1).unwrap();
        assert_eq!(exact.blocks.len(), 1);
        assert_eq!(exact.blocks[0].payload, packet);
    }

    #[test]
    fn complete_subtitle_read_refuses_ambiguous_or_oversized_data() {
        let first = vec![0xa1, 0x85, 0x82, 0, 0, 0, b'x'];
        let second = vec![0xa1, 0x85, 0x81, 0, 0, 0, b'y'];
        let group = [&[0xa0, 0x8e][..], &first, &second].concat();
        let bad_size = vec![0xa0, 0x87, 0xa1, 0x86, 0x81, 0, 0, 0, b'x'];
        for corrupt in [group, bad_size, simple_block(1, 0x02, b"laced")] {
            let (_dir, r, layout) = clusters_file(&[cluster([0; 8], &[corrupt])]);
            assert!(read_complete_subtitles(&r, &layout, &[1]).is_err());
        }
        let authored = cluster(
            [0; 8],
            &[simple_block(1, 0x80, b"x"), simple_block(2, 0x80, b"y")],
        );
        let (_dir, r, layout) = clusters_file(&vec![authored; 10_001]);
        assert!(
            read_complete_subtitles(&r, &layout, &[1, 2])
                .unwrap_err()
                .to_string()
                .contains("subtitle blocks")
        );

        let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        zlib.write_all(&[b'x'; 1024]).unwrap();
        let compressed = zlib.finish().unwrap();
        assert_eq!(complete_zlib(&compressed, 1024).unwrap(), [b'x'; 1024]);
        assert!(complete_zlib(&compressed[..compressed.len() - 1], 1024).is_err());
        for (encoding, data) in [
            (Encoding::HeaderStrip(vec![b'x'; 1024]), b"y".to_vec()),
            (Encoding::Zlib, compressed),
        ] {
            let (_dir, r, mut layout) = clusters_file(&[cluster(
                [0; 8],
                &[simple_block(1, 0x80, &data), simple_block(2, 0x80, b"safe")],
            )]);
            layout.tracks[0].encodings = vec![ContentEncoding {
                order: 0,
                scope: mkv::SCOPE_FRAMES,
                encoding,
            }];
            let mut proof = Complete {
                encodings: HashMap::from([(1, layout.tracks[0].encodings.as_slice()), (2, &[])]),
                refused: BTreeMap::new(),
                codec_state: HashSet::new(),
                invisible: HashSet::new(),
                ambiguous_timestamp_scale: false,
                walk: WalkBudget {
                    read: 4096,
                    elements: 100,
                },
                payload: 100,
                decode_work: 1000,
                blocks: 10,
            };
            let got = walk_clusters(&r, &layout, &HashSet::from([1, 2]), Some(&mut proof)).unwrap();
            assert!(
                proof.refused[&1]
                    .to_string()
                    .contains("decoded subtitle bytes")
            );
            assert!(!got.contains_key(&1));
            assert_eq!(got[&2][0].payload, b"safe");
        }
    }

    #[test]
    fn a_track_past_its_block_or_byte_limit_is_an_error_for_that_track_alone() {
        // Track 1 in four blocks of 15 bytes in all, track 2 in one block of 4.
        let (_dir, r, layout) = clusters_file(&[
            cluster(
                [0; 8],
                &[
                    simple_block(1, 0x80, b"one"),
                    simple_block(2, 0x80, b"safe"),
                    simple_block(1, 0x80, b"two"),
                ],
            ),
            cluster(
                [0; 8],
                &[
                    simple_block(1, 0x80, b"three"),
                    simple_block(1, 0x80, b"four"),
                ],
            ),
        ]);
        let read = |numbers: &[u64]| read_tracks(&r, &layout, numbers, false);
        // At the limits exactly, both are read.
        let all = with_track_limits(15, 4, || read(&[1, 2])).unwrap();
        assert_eq!((all[0].blocks.len(), all[1].blocks.len()), (4, 1));
        // A block too many, then a byte too many (the limit is said in whole MiB).
        let err = with_track_limits(15, 3, || read(&[1, 2])).unwrap_err();
        assert_eq!(
            err.to_string(),
            "unsupported: track number 1 has more than 3 blocks"
        );
        let err = with_track_limits(14, 4, || read(&[1, 2])).unwrap_err();
        assert_eq!(
            err.to_string(),
            "unsupported: track number 1 has more than 0 MiB of block data"
        );
        // Read each for itself, the other track is unharmed: scan skips track 1 and checks track 2.
        let each = with_track_limits(14, 4, || read_each(&r, &layout, &[1, 2]));
        assert!(
            each[0]
                .as_ref()
                .is_err_and(|e| e.to_string().contains("track number 1"))
        );
        assert_eq!(each[1].as_ref().unwrap().blocks[0].payload, b"safe");
        // Outside a test the limits are far past either track.
        assert_eq!(read(&[1, 2]).unwrap().len(), 2);
    }

    #[test]
    fn a_walk_past_a_tracks_limit_reads_no_further() {
        // The second Cluster's Timestamp is corrupt: a walk that went on would fail on it instead.
        let mut corrupt = cluster([0; 8], &[simple_block(1, 0x80, b"three")]);
        let size = corrupt.iter().position(|&b| b == 0xE7).unwrap() + 1;
        corrupt[size] = 0x89;
        let (_dir, r, layout) = clusters_file(&[
            cluster(
                [0; 8],
                &[simple_block(1, 0x80, b"one"), simple_block(1, 0x80, b"two")],
            ),
            corrupt,
        ]);
        let err = with_track_limits(100, 1, || read_tracks(&r, &layout, &[1], true)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "unsupported: track number 1 has more than 1 blocks"
        );
    }

    #[test]
    fn cues_past_a_tracks_limit_are_followed_no_further() {
        let (r, mut layout, track) = typos();
        let reads_of = |layout: &Layout| {
            let before = r.reads();
            let read = read_tracks(&r, layout, &[track.number], false);
            (read, r.reads() - before)
        };
        let (_, through_cues) = reads_of(&layout);
        // The last cue's time is wrong: Cues followed that far would be given up for a walk.
        let last = layout
            .cues
            .iter_mut()
            .filter(|c| c.track == track.number)
            .max_by_key(|c| (c.cluster, c.relative))
            .unwrap();
        last.time += 1;
        assert_eq!(reads_of(&layout).0.unwrap()[0].path, ReadPath::Walk);
        let (read, reads) = with_track_limits(TRACK_BYTES, 1, || reads_of(&layout));
        let err = read.unwrap_err();
        assert!(err.to_string().contains("more than 1 blocks"), "{err}");
        assert!(
            reads <= through_cues,
            "{reads} reads, {through_cues} through the Cues"
        );
    }

    #[test]
    fn a_track_that_cannot_be_decoded_does_not_cost_the_others_another_walk() {
        // Two tracks with no Cues, in two Clusters.
        let (_dir, r, mut layout) = clusters_file(&[
            cluster(
                [0; 8],
                &[simple_block(1, 0x80, b"one"), simple_block(2, 0x80, b"uno")],
            ),
            cluster(
                [0; 8],
                &[simple_block(2, 0x80, b"dos"), simple_block(1, 0x80, b"two")],
            ),
        ]);
        let reads_of = |layout: &Layout, numbers: &[u64]| {
            let before = r.reads();
            let each = read_each(&r, layout, numbers);
            (each, r.reads() - before)
        };
        let (both, one_walk) = reads_of(&layout, &[1, 2]);
        assert!(both.iter().all(Result::is_ok));
        // Track 1's encoding is one subcheck cannot undo: its error, and track 2 from the same
        // walk, where there were three (both, then each alone).
        layout.tracks[0].encodings = vec![ContentEncoding {
            order: 0,
            scope: mkv::SCOPE_FRAMES,
            encoding: Encoding::Unsupported("bzlib".into()),
        }];
        let (each, reads) = reads_of(&layout, &[1, 2, 1]);
        assert_eq!(reads, one_walk);
        for failed in [&each[0], &each[2]] {
            let err = failed.as_ref().unwrap_err();
            assert_eq!(err.to_string(), "unsupported: bzlib");
        }
        let two = each[1].as_ref().unwrap();
        assert_eq!(two.path, ReadPath::Walk);
        let payloads: Vec<&[u8]> = two.blocks.iter().map(|b| b.payload.as_slice()).collect();
        assert_eq!(payloads, [b"uno".as_slice(), b"dos".as_slice()]);
        // Read alone, each says the same.
        let alone = |n| read_tracks(&r, &layout, &[n], false);
        assert_eq!(alone(1).unwrap_err().to_string(), "unsupported: bzlib");
        assert_eq!(alone(2).unwrap()[0].blocks, two.blocks);
    }

    #[test]
    fn a_track_is_held_to_its_byte_limit_as_decoded_too() {
        let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        zlib.write_all(&[b'x'; 100]).unwrap();
        let compressed = zlib.finish().unwrap();
        assert!(compressed.len() < 64, "{} bytes", compressed.len());
        let (_dir, r, mut layout) =
            clusters_file(&[cluster([0; 8], &[simple_block(1, 0x80, &compressed)])]);
        layout.tracks[0].encodings = vec![ContentEncoding {
            order: 0,
            scope: mkv::SCOPE_FRAMES,
            encoding: Encoding::Zlib,
        }];
        let read = || read_tracks(&r, &layout, &[1], false);
        assert_eq!(
            with_track_limits(100, 1, read).unwrap()[0].blocks[0].payload,
            [b'x'; 100]
        );
        let err = with_track_limits(99, 1, read).unwrap_err();
        assert!(err.to_string().contains("of block data"), "{err}");
    }

    #[test]
    fn cues_that_lead_past_a_tracks_limit_are_an_error_not_a_reason_to_walk() {
        let (r, layout, track) = typos();
        let read = || read_tracks(&r, &layout, &[track.number], false);
        let all = read().unwrap().remove(0);
        assert_eq!(all.path, ReadPath::Cues);
        let count = all.blocks.len();
        let before = r.reads();
        let within = with_track_limits(TRACK_BYTES, count, read).unwrap();
        assert_eq!(within[0].path, ReadPath::Cues);
        let through_cues = r.reads() - before;
        let before = r.reads();
        let err = with_track_limits(TRACK_BYTES, count - 1, read).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "unsupported: track number {} has more than {} blocks",
                track.number,
                count - 1
            )
        );
        // No more reads than the Cues take: the file was not walked after them.
        assert!(r.reads() - before <= through_cues);
    }

    #[test]
    fn independent_subtitle_proof_ignores_only_the_track_with_unsupported_encoding() {
        let (_dir, r, mut layout) = clusters_file(&[cluster(
            [0; 8],
            &[
                simple_block(1, 0x80, b"first"),
                simple_block(2, 0x80, b"second"),
            ],
        )]);
        layout.tracks[0].encodings = vec![ContentEncoding {
            order: 0,
            scope: mkv::SCOPE_FRAMES,
            encoding: Encoding::Unsupported("track-local encoding".into()),
        }];
        let got = read_complete_subtitles_independently(&r, &layout, &[1, 2]).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].track, 2);
        assert_eq!(got[0].blocks[0].payload, b"second");
        assert!(read_complete_subtitles(&r, &layout, &[1, 2]).is_err());
    }

    #[test]
    fn a_badly_laced_block_of_a_track_not_asked_for_is_passed_over() {
        // Track 2's block laces three frames of 9 bytes into 3: corrupt, but not asked for.
        let (_dir, r, layout) = clusters_file(&[cluster(
            [0; 8],
            &[
                simple_block(2, 0x02, &[2, 9, 9]),
                simple_block(1, 0x80, b"x"),
            ],
        )]);
        let got = frames_between(&r, &layout, 0, i128::MAX, &[1]).unwrap();
        assert_eq!(got[&1].len(), 1);
        // Asked for, it is an error.
        let err = frames_between(&r, &layout, 0, i128::MAX, &[1, 2]).unwrap_err();
        assert!(err.to_string().contains("bad lacing"), "{err}");
    }

    #[test]
    fn a_block_of_a_track_not_asked_for_before_its_clusters_timestamp_is_passed_over() {
        let (_dir, r, layout) = clusters_file(&[cluster_of(&[
            simple_block(2, 0x80, b"y"),
            timestamp([0; 8]),
            simple_block(1, 0x80, b"x"),
        ])]);
        let got = frames_between(&r, &layout, 0, i128::MAX, &[1]).unwrap();
        assert_eq!(got[&1].len(), 1);
        // Asked for, it is an error.
        let err = frames_between(&r, &layout, 0, i128::MAX, &[1, 2]).unwrap_err();
        assert!(
            err.to_string()
                .contains("block before its Cluster's Timestamp"),
            "{err}"
        );
    }

    #[test]
    fn a_cluster_with_no_time_and_no_wanted_frame_is_walked_past() {
        // A Cluster no i64 times, holding only track 2, then track 1's frame at 1 s.
        let second = 1000_u64.to_be_bytes();
        let (_dir, r, layout) = clusters_file(&[
            cluster([0xFF; 8], &[simple_block(2, 0x80, b"y")]),
            cluster(second, &[simple_block(1, 0x80, b"x")]),
        ]);
        let got = frames_between(&r, &layout, 0, 10_000_000_000, &[1]).unwrap();
        let times: Vec<Option<i128>> = got[&1].iter().map(|f| f.time_ns).collect();
        assert_eq!(times, [Some(1_000_000_000)]);
    }

    #[test]
    fn block_group_takes_its_duration() {
        // BlockGroup { Block { track 1, +10 ticks, frame "x" }, BlockDuration 150 }
        let group = [
            0xA0, 0x8A, 0xA1, 0x85, 0x81, 0x00, 0x0A, 0x00, b'x', 0x9B, 0x81, 0x96,
        ];
        let p = parse_block_element(&group, 0).unwrap();
        assert_eq!((p.track, p.relative, p.duration), (1, 10, Some(150)));
        assert_eq!(p.payload, b"x");
        assert!(parse_block_element(&group[..11], 0).is_err(), "truncated");
    }
}
