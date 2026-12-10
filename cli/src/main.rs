use std::fs::OpenOptions;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};

use subcheck_cli::tui;
use subcheck_core::apply::{self, Mode};
use subcheck_core::asr;
use subcheck_core::audio::{self, correlate, decode};
use subcheck_core::blocks::{self, ReadPath};
use subcheck_core::ebml;
use subcheck_core::group;
use subcheck_core::list::{self, Filter};
use subcheck_core::llm::{self, Backend, WaitLines, Waits};
use subcheck_core::mkv::{self, Track};
use subcheck_core::review;
use subcheck_core::scan::{self, Planned};
use subcheck_core::settings::{MAX_TIMEOUT_MINUTES, Settings};
use subcheck_core::store::{self, Selector, State, Store};
use subcheck_core::subs::{self, Kind};
use subcheck_core::text;
use subcheck_core::timing::{self, Analysis, TrackReport};

#[derive(Parser)]
#[command(
    name = "subcheck",
    version,
    about = "Proofread the text subtitles embedded in MKV files"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write one subtitle track out exactly as mkvextract would, reading only that track's packets.
    Extract {
        file: PathBuf,
        /// mkvmerge track ID, as `mkvmerge -J` prints it. May be left out when the file has a single
        /// text subtitle track.
        #[arg(long)]
        track: Option<usize>,
        /// Output path, or `-` for stdout. Default: <file stem>.track<ID>.<ass|ssa|srt> in the
        /// current directory.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Overwrite the output file if it exists.
        #[arg(short, long)]
        force: bool,
        /// Report the read path and the bytes read on stderr.
        #[arg(short, long)]
        verbose: bool,
        /// Ignore the Cues and walk every Cluster: for checking the fast path against the slow one.
        #[arg(long, hide = true)]
        walk: bool,
    },
    /// Proofread the text subtitles of MKV files with an LLM and record each suggested fix.
    ///
    /// Files are walked recursively; files unchanged since an earlier scan are skipped. Findings
    /// go to the store, under a run named for when it started; read them with `subcheck list`.
    Scan(ScanArgs),
    /// Accept, reject or reword each finding of a run, with a key that opens it in mpv: the newest
    /// run's folders, the run named, or the files under some paths.
    Review {
        /// A run name, as `scan` prints it; or MKV files and directories, for every file under them
        /// as it is now. Default: the newest run's folders.
        #[arg(value_name = "RUN | PATHS")]
        run: Vec<String>,
        /// Fix per-letter karaoke too when the screen applies (A, D): change the row's letters and
        /// re-space it, as `apply --karaoke` does. Look at each one afterwards (o).
        #[arg(long)]
        karaoke: bool,
    },
    /// Report subtitle tracks shifted by whole frames against the video, up to 10 s either way.
    /// Reads only the index and the subtitles; no LLM, nothing recorded.
    ///
    /// Keyframes stand in for cuts, where a line timed to the picture starts or ends. Those an
    /// encoder forces once a GOP runs long are left out, and the shift that puts the most times
    /// on cuts is looked for up to 10 s either way (3 frames for a clip of 100 keyframes or
    /// fewer). Around it, the frames between each line's start or end and the nearest keyframe
    /// are counted: a track whose timed lines pile up at +1 is a frame late, and one late over
    /// part of its length is partial, with its stretches. A whole-track shift gets the `mkvmerge
    /// --sync` that fixes it. A track whose times point two ways reads unclear and says where; a
    /// track with too few lines on cuts is timed by the lines it shares with another track.
    /// Directories are walked recursively.
    Timing {
        /// MKV files, or directories to search for them.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Only tracks in these languages, as ISO 639-2 codes; repeat for more. Default: every text
        /// subtitle track.
        #[arg(long = "lang")]
        langs: Vec<String>,
        /// Add how many keyframes are taken for cuts and the gaps taken for forced ones; each
        /// style's counts at the offsets around the shift, and whether its times were used; and
        /// the shifts with the most times on cuts (`wide:`).
        #[arg(short, long)]
        verbose: bool,
    },
    /// Report whether the audio tracks that hold the same sound line up. Decodes a few windows of
    /// each with ffmpeg; nothing recorded.
    ///
    /// Every pair of audio tracks is cross-correlated in ten-second windows spread over the file.
    /// A track whose sound matches a lower-numbered one's is reported against it: in sync, late or
    /// early by a steady amount (with the mkvmerge --sync that lines it up, where one does), or
    /// drifting.
    /// Directories are walked recursively.
    Audio {
        /// MKV files, or directories to search for them.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// The ffmpeg program.
        #[arg(long, default_value = "ffmpeg")]
        ffmpeg: PathBuf,
        /// Add every pair's lag and score in every window.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Preview ASR per-line subtitle retiming on SRT tracks without writing to the store or files.
    ///
    /// Reads [asr] from the settings file, decodes the matching-language audio track to 16 kHz mono
    /// with ffmpeg, aligns each SRT track against ASR word timestamps and VAD speech onsets, and
    /// prints per-track placement stats. Directories are walked recursively.
    Retime {
        /// MKV files, or directories to search for them.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Only tracks in these languages, as ISO 639-2 codes; repeat for more. Default: every
        /// subtitle track.
        #[arg(long = "lang")]
        langs: Vec<String>,
        /// The ffmpeg program. Overrides `[asr].ffmpeg`; defaults to `ffmpeg`.
        #[arg(long)]
        ffmpeg: Option<PathBuf>,
        /// List flagged cues with old -> new timestamps and reason.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Make a run's accepted fixes in its MKV files: those of the newest run's folders, the run
    /// named, or the files under some paths.
    ///
    /// Each file is remuxed with mkvmerge beside the original, checked against it, and swapped
    /// in; the original is kept as <name>.mkv.orig.
    Apply(ApplyArgs),
    /// Show a run's findings as text: the newest run's folders, the run named, or the files under
    /// some paths.
    List {
        /// A run name, as `scan` prints it; or MKV files and directories, for every file under them
        /// as it is now. Default: the newest run's folders.
        #[arg(value_name = "RUN | PATHS")]
        run: Vec<String>,
        /// Only findings you accepted.
        #[arg(long, conflicts_with_all = ["rejected", "pending"])]
        accepted: bool,
        /// Only findings you rejected.
        #[arg(long, conflicts_with = "pending")]
        rejected: bool,
        /// Only findings not yet decided.
        #[arg(long)]
        pending: bool,
        /// Add the mpv command that opens each finding's moment.
        #[arg(long)]
        mpv: bool,
    },
}

#[derive(Args)]
#[allow(clippy::struct_excessive_bools)] // command-line flags
struct ScanArgs {
    /// MKV files, or directories to search for them.
    #[arg(required = true)]
    paths: Vec<PathBuf>,
    /// Add the files to this run (a name as `scan` prints it) instead of starting one: only the
    /// checks they need are made, under it, so running it again adds nothing.
    #[arg(long, conflicts_with = "dry_run")]
    run: Option<String>,
    /// claude, gpt (Codex), ollama:<model>, or an entry in the settings file. Default: the
    /// settings file's `default`, else claude; with --run, the run's.
    #[arg(long)]
    llm: Option<String>,
    /// Any other LLM: a shell command that reads the prompt on stdin and prints the reply. It
    /// has no terminal.
    #[arg(long, conflicts_with = "llm")]
    llm_cmd: Option<String>,
    /// Subtitle languages to check, as ISO 639-2 codes. Repeat for more (--lang eng --lang und).
    /// Default: eng, or with --run the run's.
    #[arg(long = "lang")]
    langs: Vec<String>,
    /// LLM calls to run at once. Default: the entry's `jobs`, else 2.
    #[arg(short, long)]
    jobs: Option<usize>,
    /// Lines per LLM call: for a server, at most as many as fit the context it reports, with no
    /// limit of 400, and exactly these when it reports none. Default: the entry's
    /// `chunk_lines`, cut the same way; for a server, as many as fit, at most 400; else 400.
    #[arg(long)]
    chunk_lines: Option<usize>,
    /// Minutes each LLM call, and a model's load, may take, 1 to 1440. Default: the entry's
    /// `timeout_minutes`, else 10.
    #[arg(
        long,
        value_name = "MINUTES",
        value_parser = clap::value_parser!(u64).range(1..=MAX_TIMEOUT_MINUTES)
    )]
    llm_timeout: Option<u64>,
    /// Run ASR per-line subtitle retiming even if `[asr].enabled = false`.
    #[arg(long, conflicts_with_all = ["no_asr", "asr_only"])]
    asr: bool,
    /// Skip ASR per-line subtitle retiming even if `[asr].enabled = true`.
    #[arg(long, conflicts_with = "asr_only")]
    no_asr: bool,
    /// Run only ASR per-line subtitle retiming (and frame-shift timing), without an LLM.
    #[arg(long, conflicts_with_all = ["llm", "llm_cmd", "dry_run"])]
    asr_only: bool,
    /// The ffmpeg program for ASR audio decoding. Overrides `[asr].ffmpeg`; defaults to `ffmpeg`.
    #[arg(long)]
    ffmpeg: Option<PathBuf>,
    /// Check files even if they are unchanged since an earlier scan.
    #[arg(long)]
    force: bool,
    /// Print the prompts instead of sending them; records nothing.
    #[arg(long)]
    dry_run: bool,
    /// Show how each track was read.
    #[arg(short, long)]
    verbose: bool,
    /// Print the scan's log instead of opening review's screen on it, as when stdout or stderr
    /// is not a terminal.
    #[arg(long)]
    no_tui: bool,
    /// Fix per-letter karaoke too when the screen applies (A, D): change the row's letters and
    /// re-space it, as `apply --karaoke` does. Look at each one afterwards (o).
    #[arg(long)]
    karaoke: bool,
}

#[derive(Args)]
#[allow(clippy::struct_excessive_bools)] // command-line flags
struct ApplyArgs {
    /// A run name, as `scan` prints it; or MKV files and directories, for every file under them as
    /// it is now. Default: the newest run's folders.
    #[arg(value_name = "RUN | PATHS")]
    run: Vec<String>,
    /// Show what would change, event by event; write nothing.
    #[arg(long, conflicts_with_all = ["no_backup", "full", "tracks_only", "check"])]
    dry_run: bool,
    /// Keep no copy of the original. The check before the swap is then the full one.
    #[arg(long, conflicts_with_all = ["tracks_only", "check"])]
    no_backup: bool,
    /// Check every frame of every track too, reading both files whole.
    #[arg(long, conflicts_with = "tracks_only")]
    full: bool,
    /// Write each file's fixed tracks to DIR and print the mkvmerge command that would remux it,
    /// for a remux done elsewhere. No MKV is touched.
    #[arg(long, value_name = "DIR", conflicts_with = "check")]
    tracks_only: Option<PathBuf>,
    /// Check remuxes built elsewhere (.<name>.mkv.subcheck beside each original) against their
    /// originals. Nothing is swapped.
    #[arg(long)]
    check: bool,
    /// Fix per-letter karaoke too: change the row's letters and re-space it by each letter's
    /// width, measured from the style's other rows. Look at each one afterwards (review, o).
    #[arg(long)]
    karaoke: bool,
    /// The mkvmerge program.
    #[arg(long, default_value = "mkvmerge", hide = true)]
    mkvmerge: PathBuf,
}

fn main() -> ExitCode {
    let ran = run(Cli::parse());
    group::finish();
    match ran {
        Ok(code) => code,
        Err(e) => {
            eprintln!("subcheck: {e:#}");
            ExitCode::FAILURE
        }
    }
}

#[allow(clippy::too_many_lines)] // one arm per subcommand
fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Command::Extract {
            file,
            track,
            output,
            force,
            verbose,
            walk,
        } => extract(&file, track, output, force, verbose, walk).map(|()| ExitCode::SUCCESS),
        Command::Scan(args) => scan_cmd(args),
        Command::Review { run, karaoke } => {
            let state = store::state_dir()?;
            let db = Store::open()?;
            let shown = db.view(&Selector::parse(&run)?)?;
            tui::run(tui::Open::View(shown), db, &state, karaoke)
        }
        Command::Timing {
            paths,
            langs,
            verbose,
        } => Ok(timing(&paths, &langs, verbose)),
        Command::Audio {
            paths,
            ffmpeg,
            verbose,
        } => Ok(audio(&paths, ffmpeg.as_os_str(), verbose)),
        Command::Retime {
            paths,
            langs,
            ffmpeg,
            verbose,
        } => retime(&paths, &langs, ffmpeg, verbose),
        Command::Apply(args) => apply_run(args),
        Command::List {
            run,
            accepted,
            rejected,
            pending,
            mpv,
        } => {
            let run = Store::open()?.view(&Selector::parse(&run)?)?;
            let filter = match (accepted, rejected, pending) {
                (true, _, _) => Filter::Only(State::Accepted),
                (_, true, _) => Filter::Only(State::Rejected),
                (_, _, true) => Filter::Only(State::Pending),
                _ => Filter::All,
            };
            print!("{}", list::render(&run, filter, mpv));
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// `backend` made ready for calls ([`Backend::ready`]), each of its warnings written to `log` and
/// each wait reported through `waits`.
fn ready(backend: Backend, log: &mut dyn Write, waits: Waits<'_>) -> Result<Backend> {
    let (backend, warnings) = backend.ready(waits).map_err(anyhow::Error::msg)?;
    for w in &warnings {
        writeln!(log, "warning: {w}")?;
    }
    Ok(backend)
}

/// `subcheck apply`: exit status 1 when a file failed (or, with --check, differs or is missing).
fn apply_run(a: ApplyArgs) -> Result<ExitCode> {
    let mode = match (a.dry_run, a.tracks_only, a.check) {
        (true, _, _) => Mode::DryRun,
        (_, Some(dir), _) => Mode::TracksOnly(dir),
        (_, _, true) => Mode::Check { full: a.full },
        _ => Mode::Apply {
            backup: !a.no_backup,
            full: a.full,
        },
    };
    let state = store::state_dir()?;
    let mut db = Store::open()?;
    let run = db.view(&Selector::parse(&a.run)?)?;
    // mkvmerge's warnings go to stderr as they come; the rest is on stdout.
    let warn = |event: apply::Event| {
        if let apply::Event::Warned { path, text } = event {
            eprintln!("subcheck: mkvmerge warned about {path}: {text}");
        }
    };
    let s = apply::run(
        &run,
        &mut db,
        &state,
        &mode,
        a.karaoke,
        a.mkvmerge.as_os_str(),
        &mut std::io::stdout().lock(),
        &warn,
    )?;
    Ok(if s.failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn resolve_scan_options(args: &ScanArgs, settings: &Settings, db: &Store) -> Result<scan::Options> {
    let toggle = if args.asr_only {
        asr::AsrToggle::Only
    } else if args.asr {
        asr::AsrToggle::On
    } else if args.no_asr {
        asr::AsrToggle::Off
    } else {
        asr::AsrToggle::Default
    };

    let (backend, langs, asr_mode) = if let Some(name) = &args.run {
        let scan = db
            .scan_named(name)?
            .with_context(|| format!("no run named {name}"))?;
        let asr_mode =
            scan::resolve_resume_asr(&scan, toggle, settings).map_err(anyhow::Error::msg)?;
        let (backend, langs) = scan::resume(
            &scan,
            args.llm.as_deref(),
            args.llm_cmd.as_deref(),
            &args.langs,
            settings,
        )
        .map_err(anyhow::Error::msg)?;
        let backend = if asr_mode == asr::AsrMode::AsrOnly {
            Backend::asr_only()
        } else {
            backend.limited_to(args.llm_timeout)
        };
        (backend, langs, asr_mode)
    } else {
        let asr_mode = asr::resolve_mode(settings, toggle).map_err(anyhow::Error::msg)?;
        let langs = if args.langs.is_empty() {
            vec![scan::DEFAULT_LANG.to_string()]
        } else {
            args.langs.clone()
        };
        let backend = if asr_mode == asr::AsrMode::AsrOnly {
            Backend::asr_only()
        } else {
            match (
                args.llm_cmd.as_deref(),
                args.llm.as_deref(),
                &settings.default,
            ) {
                (Some(cmd), _, _) => Backend::shell(cmd),
                (None, Some(name), _) => {
                    Backend::named(name, settings).map_err(anyhow::Error::msg)?
                }
                // The file's mistake, not a flag's: no --llm was given to blame.
                (None, None, Some(name)) => Backend::named(name, settings).map_err(|_| {
                    anyhow::anyhow!(
                        "{}: default {name:?} names no LLM: use claude, gpt, ollama:<model>, \
                         or an entry in the file",
                        settings.path.display()
                    )
                })?,
                (None, None, None) => Backend::preset("claude").map_err(anyhow::Error::msg)?,
            }
            .limited_to(args.llm_timeout)
        };
        (backend, langs, asr_mode)
    };

    let asr_opts = match asr_mode {
        asr::AsrMode::Off => None,
        asr::AsrMode::WithLlm | asr::AsrMode::AsrOnly => {
            let asr_settings = settings.asr.as_ref().ok_or_else(|| {
                anyhow::anyhow!(
                    "{}: ASR requested, but [asr] is not configured",
                    settings.path.display()
                )
            })?;
            Some(
                scan::AsrOptions::from_settings(asr_settings, asr_mode, args.ffmpeg.clone())
                    .map_err(anyhow::Error::msg)?,
            )
        }
    };

    Ok(scan::Options {
        chunk_lines: args.chunk_lines,
        jobs: args.jobs.unwrap_or(backend.jobs),
        backend,
        langs,
        force: args.force,
        verbose: args.verbose,
        into: args.run.clone(),
        asr: asr_opts,
    })
}

fn scan_cmd(args: ScanArgs) -> Result<ExitCode> {
    let settings = Settings::load().map_err(anyhow::Error::msg)?;
    let state = store::state_dir()?;
    let mut db = Store::open()?;
    let mut log = tui::Tee::new(std::io::stderr());
    let wait_lines = WaitLines::new(Box::new(std::io::stderr()), llm::HOLD);
    let waits: Waits = &|wait| wait_lines.say(wait);
    let mut opts = resolve_scan_options(&args, &settings, &db)?;
    let ScanArgs {
        paths,
        dry_run,
        no_tui,
        karaoke,
        ..
    } = args;

    if dry_run {
        opts.backend = ready(opts.backend, &mut log, waits)?;
        scan::dry_run(
            &paths,
            &opts,
            &db,
            &mut std::io::stdout().lock(),
            &mut std::io::stderr(),
        )?;
        return Ok(ExitCode::SUCCESS);
    }

    let adding = opts.into.is_some();
    let cancel = AtomicBool::new(false);
    // Run LLM and ASR preflight checks before `scan::plan` mutates the store (creating a new scan
    // or adding files / stamping `scans.asr_backend` on `--run`), while skipping them whenever no
    // target file needs the corresponding check.
    if scan::needs_llm_for_paths(&paths, &opts, &db, &cancel)? == Some(true) {
        opts.backend = ready(opts.backend, &mut log, waits)?;
    }
    if let Some(asr) = &opts.asr
        && scan::needs_asr_for_paths(&paths, &opts, &db, &cancel)? == Some(true)
    {
        decode::check(asr.ffmpeg.as_os_str())
            .and_then(|()| asr.provider.ready())
            .map_err(anyhow::Error::msg)?;
    }

    let screen = !no_tui && std::io::stdout().is_terminal() && std::io::stderr().is_terminal();
    let planned = scan::plan(&paths, &opts, &mut db, &mut log)?;
    if let Planned::Scan(plan) = &planned {
        let cleanup_new_scan = |db: &mut Store| {
            if !adding {
                let _ = db.delete_empty_scan(plan.scan().id);
            }
        };
        if plan.needs_llm() {
            match opts.backend.sized(waits).map_err(anyhow::Error::msg) {
                Ok(b) => opts.backend = b,
                Err(e) => {
                    cleanup_new_scan(&mut db);
                    return Err(e);
                }
            }
            if let Some(w) = opts.size_warning() {
                writeln!(log, "warning: {w}")?;
            }
        }
    }

    let s = match planned {
        Planned::Nothing(s) if screen => {
            match review::nothing_to_check(&db, &s, opts.into.as_deref())? {
                Some(shown) => {
                    return tui::run(tui::Open::View(shown), db, &state, karaoke);
                }
                None => s,
            }
        }
        Planned::Nothing(s) => s,
        Planned::Scan(plan) if screen => {
            let warnings = log.into_lines();
            let open = tui::Open::Scan {
                plan,
                opts,
                paths,
                warnings,
            };
            return tui::run(open, db, &state, karaoke);
        }
        Planned::Scan(plan) => {
            let report = |event| {
                if let scan::Event::Waiting(wait) = event {
                    waits(wait);
                }
            };
            scan::execute(plan, &opts, &mut db, &mut std::io::stderr(), &report)?
        }
    };
    for line in scan::summary_lines(&s, adding) {
        eprintln!("{line}");
    }
    Ok(if s.failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn extract(
    file: &Path,
    track: Option<usize>,
    output: Option<PathBuf>,
    force: bool,
    verbose: bool,
    walk: bool,
) -> Result<()> {
    let (r, layout) = mkv::open(file).with_context(|| format!("reading {}", file.display()))?;
    // Said first, so it is seen even when what is left of the file fails to extract.
    if let Some(t) = layout.truncated {
        eprintln!("{}", t.warning(file));
    }
    let track = pick_track(&layout.tracks, track)?;

    // Built in memory, then written in one go: a failed extraction leaves no partial file behind.
    let mut buf = Vec::new();
    let done = subs::extract(&r, &layout, track, walk, &mut buf)
        .with_context(|| format!("extracting track {} of {}", track.id, file.display()))?;

    let output = output.unwrap_or_else(|| default_output(file, track.id, done.kind));
    if output == Path::new("-") {
        std::io::stdout().write_all(&buf)?;
    } else {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .create_new(!force)
            .open(&output)
            .with_context(|| format!("creating {} (use --force to overwrite)", output.display()))?;
        f.write_all(&buf)?;
    }
    if verbose {
        // Without the statistic (or with one another program wrote), nothing says how many blocks
        // the Cues should have covered.
        let unchecked =
            done.path == ReadPath::Cues && !layout.frame_counts.contains_key(&track.uid);
        eprintln!(
            "track {}: {} events via {:?}, {} bytes in {} reads, of {}{}",
            track.id,
            done.events,
            done.path,
            r.bytes_read(),
            r.reads(),
            r.file_size(),
            if unchecked {
                " (no NUMBER_OF_FRAMES tag by the file's writer to check the Cues against)"
            } else {
                ""
            }
        );
    }
    Ok(())
}

/// A block per file on stdout. A path or file that cannot be read is reported on stderr, a track
/// that cannot be read in its row, and the rest are still checked; any of them makes the exit status
/// 1. A shifted or unsupported track is a result, not a failure.
fn timing(paths: &[PathBuf], langs: &[String], verbose: bool) -> ExitCode {
    let (files, mut failed) = labelled_files(paths);
    for (file, name) in &files {
        match timing_file(file, langs) {
            Ok((tracks, unread, video)) => {
                print!("{}", timing::render(name, video.as_ref(), &tracks, verbose));
                failed |= unread;
            }
            Err(e) => {
                eprintln!("subcheck: {}: {e:#}", file.display());
                failed = true;
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// As `timing`: a block per file on stdout, and exit status 1 when a path, a file or a window
/// cannot be read. A track out of line is a result, not a failure. A missing ffmpeg stops it
/// before the first file.
fn audio(paths: &[PathBuf], ffmpeg: &std::ffi::OsStr, verbose: bool) -> ExitCode {
    if let Err(e) = decode::check(ffmpeg) {
        eprintln!("subcheck: {e}");
        return ExitCode::FAILURE;
    }
    let (files, mut failed) = labelled_files(paths);
    for (file, name) in &files {
        match audio_file(file, ffmpeg) {
            Ok((tracks, windows, pairs)) => {
                print!(
                    "{}",
                    audio::render(name, &tracks, &windows, &pairs, verbose)
                );
            }
            Err(e) => {
                eprintln!("subcheck: {}: {e:#}", file.display());
                failed = true;
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn retime(
    paths: &[PathBuf],
    langs: &[String],
    ffmpeg: Option<PathBuf>,
    verbose: bool,
) -> Result<ExitCode> {
    let settings = Settings::load().map_err(anyhow::Error::msg)?;
    let Some(asr) = &settings.asr else {
        bail!(
            "{}: [asr] is not configured; add an [asr] table to use `subcheck retime`",
            settings.path.display()
        );
    };
    let ffmpeg_path = ffmpeg
        .or_else(|| asr.ffmpeg.clone())
        .unwrap_or_else(|| PathBuf::from("ffmpeg"));
    let ffmpeg = ffmpeg_path.as_os_str();
    decode::check(ffmpeg).map_err(anyhow::Error::msg)?;
    let provider = asr::provider::from_settings(asr).map_err(anyhow::Error::msg)?;
    provider.ready().map_err(anyhow::Error::msg)?;

    let cfg = asr.place_config();
    let (files, mut failed) = labelled_files(paths);
    for (file, name) in &files {
        match asr::run::analyze_file(file, langs, ffmpeg, provider.as_ref(), &cfg) {
            Ok(report) => {
                if let Some(t) = report.truncated {
                    eprintln!("{}", t.warning(file));
                }
                if report
                    .notes
                    .iter()
                    .any(|n| matches!(n, asr::run::TrackNote::ReadFailed { .. }))
                {
                    failed = true;
                }
                print!("{}", asr::run::render(name, &report, verbose));
            }
            Err(e) => {
                eprintln!("subcheck: {}: {e}", file.display());
                failed = true;
            }
        }
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// The MKV files under `paths`, by path, each with the label its block is headed by, and whether
/// a path could not be read (said on stderr). Says so when there are none.
fn labelled_files(paths: &[PathBuf]) -> (Vec<(PathBuf, String)>, bool) {
    let mut failed = false;
    let mut files = Vec::new();
    for p in paths {
        match scan::mkv_files(std::slice::from_ref(p)) {
            Ok((found, warnings)) => {
                for w in warnings {
                    eprintln!("warning: {w}");
                }
                let root = subcheck_core::store::absolute(p)
                    .ok()
                    .filter(|r| r.is_dir());
                files.extend(found.into_iter().map(|f| {
                    let (short, long) = timing_labels(p, root.as_deref(), &f);
                    (f, short, long)
                }));
            }
            Err(e) => {
                eprintln!("subcheck: {e}");
                failed = true;
            }
        }
    }
    // By path; a file reached through two arguments keeps the same label whatever their order.
    files.sort();
    files.dedup_by(|a, b| a.0 == b.0);
    if files.is_empty() && !failed {
        eprintln!("Nothing to check: no MKV files found");
    }
    let labelled = files
        .iter()
        .map(|(file, short, long)| {
            let alike = files.iter().filter(|(_, s, _)| s == short).count() > 1;
            (file.clone(), if alike { long } else { short }.clone())
        })
        .collect();
    (labelled, failed)
}

/// How a file's block is headed: its path below the directory argument it was found under (`root`),
/// so two seasons' `01.mkv` can be told apart, or its name when the argument named the file. Second,
/// its path as given, for when two files in the run would share that.
fn timing_labels(arg: &Path, root: Option<&Path>, file: &Path) -> (String, String) {
    let below = root.and_then(|r| file.strip_prefix(r).ok());
    let short = below.map_or_else(
        || PathBuf::from(file.file_name().unwrap_or(file.as_os_str())),
        Path::to_path_buf,
    );
    let long = below.map_or_else(|| arg.to_path_buf(), |b| arg.join(b));
    (
        short.to_string_lossy().into_owned(),
        long.to_string_lossy().into_owned(),
    )
}

/// A track's events and their analysis, or what to print in place of a verdict.
type Analysed<'a> = (&'a Track, Result<(Vec<text::Event>, Analysis), String>);

/// Every chosen text track of one file against its video, whether a track could not be read, and
/// the video, when it could stand in for the cuts.
fn timing_file(
    file: &Path,
    langs: &[String],
) -> Result<(Vec<TrackReport>, bool, Option<timing::Video>)> {
    let (r, layout) = mkv::open(file)?;
    if let Some(t) = layout.truncated {
        eprintln!("{}", t.warning(file));
    }
    let chosen: Vec<(&Track, Kind)> = layout
        .tracks
        .iter()
        .filter(|t| t.is_text_subtitle())
        .filter_map(|t| Some((t, Kind::of(t)?)))
        .filter(|(t, _)| langs.is_empty() || scan::wanted_language(t, langs))
        .collect();
    let video = match timing::video(&layout) {
        Ok(v) => v,
        Err(reason) => {
            let tracks = chosen
                .iter()
                .map(|(t, _)| TrackReport {
                    id: t.id,
                    name: t.shown_name(),
                    result: Err(format!("unsupported: {reason}")),
                    lines: None,
                    mixed: None,
                })
                .collect();
            return Ok((tracks, false, None));
        }
    };
    let numbers: Vec<u64> = chosen.iter().map(|(t, _)| t.number).collect();
    let reads = blocks::read_each(&r, &layout, &numbers);
    let mut unread = false;
    let read: Vec<Analysed> = chosen
        .into_iter()
        .zip(reads)
        .map(|((t, kind), read)| {
            let result = match read {
                Ok(b) => {
                    let events = text::events(
                        t.id,
                        kind,
                        &b.blocks,
                        layout.timestamp_scale,
                        t.default_duration,
                    );
                    let a = timing::analyse(&video, &events);
                    Ok((events, a))
                }
                // Already reads `unsupported: …`.
                Err(e @ ebml::Error::Unsupported(_)) => Err(e.to_string()),
                Err(e) => {
                    unread = true;
                    Err(format!("cannot read: {e}"))
                }
            };
            (t, result)
        })
        .collect();
    let analysed: Vec<(usize, &[text::Event], &Analysis)> = read
        .iter()
        .filter_map(|(t, r)| r.as_ref().ok().map(|(e, a)| (t.id, e.as_slice(), a)))
        .collect();
    let said = timing::shared::lines_of(&video, &analysed);
    let views: Vec<_> = analysed
        .iter()
        .zip(&said)
        .map(|(&(id, events, analysis), lines)| timing::record::Track {
            id,
            events,
            analysis,
            lines: lines.as_ref(),
        })
        .collect();
    let mixed = timing::record::mixed(&r, &layout, &video, &file.to_string_lossy(), &views);
    let mut decisions = said.into_iter().zip(mixed);
    let tracks = read
        .iter()
        .map(|(t, result)| {
            let (lines, mixed) = if result.is_ok() {
                decisions.next().expect("one decision per successful track")
            } else {
                (None, None)
            };
            TrackReport {
                id: t.id,
                name: t.shown_name(),
                result: result
                    .as_ref()
                    .map(|(_, a)| a.clone())
                    .map_err(Clone::clone),
                lines,
                mixed,
            }
        })
        .collect();
    Ok((tracks, unread, Some(video)))
}

/// One file's audio tracks, its windows' starts, and every pair's lag in each window.
fn audio_file(
    file: &Path,
    ffmpeg: &std::ffi::OsStr,
) -> Result<(Vec<audio::Track>, Vec<u64>, Vec<audio::Pair>)> {
    let (_, layout) = mkv::open(file)?;
    if let Some(t) = layout.truncated {
        eprintln!("{}", t.warning(file));
    }
    let tracks: Vec<audio::Track> = layout
        .tracks
        .iter()
        .filter(|t| t.kind == mkv::TRACK_TYPE_AUDIO)
        .map(audio::Track::of)
        .collect();
    if tracks.len() < 2 {
        return Ok((tracks, Vec::new(), Vec::new()));
    }
    let duration = layout
        .duration_ns
        .context("the file's Info has no Duration")?;
    let windows = audio::windows(duration);
    let mut pairs: Vec<audio::Pair> = Vec::new();
    for (i, a) in tracks.iter().enumerate() {
        for b in &tracks[i + 1..] {
            pairs.push(audio::Pair {
                a: a.id,
                b: b.id,
                lags: Vec::new(),
            });
        }
    }
    // One set of FFT plans: every window is as long as the first (ten seconds, or a short file's
    // only one).
    let Some(&(_, first_len)) = windows.first() else {
        return Ok((tracks, Vec::new(), pairs));
    };
    debug_assert!(windows.iter().all(|w| w.1 == first_len), "{windows:?}");
    let samples =
        usize::try_from(u128::from(first_len) * u128::from(correlate::RATE) / 1_000_000_000)
            .unwrap_or(usize::MAX);
    let c = correlate::Correlator::new(samples);
    for &(start, len) in &windows {
        // Every track at once: each its own ffmpeg, reading the same clusters.
        let decoded: Vec<Result<Vec<f32>, String>> = std::thread::scope(|s| {
            let running: Vec<_> = (0..tracks.len())
                .map(|index| s.spawn(move || decode::window(ffmpeg, file, index, start, len)))
                .collect();
            running
                .into_iter()
                .map(|r| r.join().expect("decoding does not panic"))
                .collect()
        });
        let decoded = decoded
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("decoding the window at {} s", start / 1_000_000_000))?;
        let prepared: Vec<correlate::Prepared> = decoded.iter().map(|d| c.prepare(d)).collect();
        let at = |id: usize| {
            tracks
                .iter()
                .position(|t| t.id == id)
                .expect("a pair of its tracks")
        };
        for p in &mut pairs {
            p.lags.push(c.lag(&prepared[at(p.a)], &prepared[at(p.b)]));
        }
    }
    Ok((tracks, windows.iter().map(|w| w.0).collect(), pairs))
}

fn pick_track(tracks: &[Track], id: Option<usize>) -> Result<&Track> {
    if let Some(id) = id {
        return tracks
            .iter()
            .find(|t| t.id == id)
            .with_context(|| format!("no track with ID {id}"));
    }
    let text: Vec<&Track> = tracks.iter().filter(|t| t.is_text_subtitle()).collect();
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

fn default_output(file: &Path, id: usize, kind: Kind) -> PathBuf {
    let stem = file
        .file_stem()
        .unwrap_or(file.as_os_str())
        .to_string_lossy();
    PathBuf::from(format!("{stem}.track{id}.{}", kind.extension()))
}
