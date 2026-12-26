//! subcheck: read the text subtitles embedded in MKV files without reading the rest of the file.
//!
//! A subtitle track's packets are scattered through the whole file, so a demuxer that reads in
//! order (mkvextract, ffmpeg) reads every byte to collect them. The file's own index, the Cues, says
//! where each one is; `blocks` reads just those, and walks the Clusters only when the index does
//! not cover a track.

// Said once, ahead of the unresolved imports a Windows build goes on to list: `group`'s process
// groups and signals, review's socket to mpv and the rest are written to Unix alone.
#[cfg(not(any(unix, target_family = "wasm")))]
compile_error!(
    "subcheck builds on Linux and macOS only, and its library for a browser: it is written to \
     Unix's process groups, signals and sockets"
);

// A browser makes the fixed tracks and changes no file, so what puts a remux in the original's
// place is reached by nothing there.
#[cfg_attr(target_family = "wasm", allow(dead_code))]
pub mod apply;
pub mod asr;
pub mod audio;
pub mod blocks;
pub mod disk;
pub mod ebml;
#[cfg_attr(target_family = "wasm", path = "group_none.rs")]
pub mod group;
pub mod iso639;
pub mod list;
pub mod llm;
#[cfg(not(target_family = "wasm"))]
pub mod login_env;
pub mod mkv;
pub mod player;
pub mod review;
pub mod scan;
pub mod settings;
pub mod store;
pub mod subs;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod text;
pub mod timing;
#[cfg(not(target_family = "wasm"))]
pub mod tools;
