//! subcheck's terminal UI and model downloader: review's screen ([`tui`]), the mpv it opens a
//! finding in ([`mpv`]), and local ASR model fetching ([`asr_models`]).
//! A library beside the `subcheck` binary, so that the integration tests can reach them.

pub mod asr_models;
pub mod mpv;
pub mod tui;
