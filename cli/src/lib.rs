//! subcheck's terminal UI and model downloader: review's screen ([`tui`]), the mpv it opens a
//! finding in ([`mpv`]), local ASR model fetching ([`asr_models`]), and what a command prints
//! ([`out`]).
//! A library beside the `subcheck` binary, so that the integration tests can reach them.

pub mod asr_models;
pub mod mpv;
pub mod out;
pub mod tui;
