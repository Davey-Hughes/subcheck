use std::fmt::Write as _;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};

use subcheck_cli::{asr_models, out, tui};
use subcheck_core::apply::{self, Mode};
use subcheck_core::asr;
use subcheck_core::audio::{self, decode};
use subcheck_core::blocks::ReadPath;
use subcheck_core::group;
use subcheck_core::list::{self, Filter};
use subcheck_core::llm::{self, Backend, WaitLines, Waits};
use subcheck_core::mkv;
use subcheck_core::review;
use subcheck_core::scan::{self, ExecuteEnd, Planned};
use subcheck_core::settings::{MAX_TIMEOUT_MINUTES, Settings, config_path};
use subcheck_core::store::{self, LeftOut, Selector, State, Store};
use subcheck_core::subs;
use subcheck_core::timing;
use subcheck_core::tools;

/// The standard one, with nothing in what it prints that a terminal acts on ([`out::escaped`]).
macro_rules! eprintln {
    ($($line:tt)*) => {
        out::say(&format!($($line)*))
    };
}

#[derive(Parser)]
#[command(
    name = "subcheck",
    // The package's version, with the commit the build is of where build.rs could tell.
    version = env!("SUBCHECK_VERSION"),
    about = "Proofread the text subtitles embedded in MKV files",
    after_help = files_help()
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
    /// Preview ASR per-line subtitle retiming on SRT and ASS/SSA tracks without writing to the store
    /// or files.
    ///
    /// Reads [asr] from the settings file, decodes the matching-language audio track to 16 kHz mono
    /// with ffmpeg, aligns each SRT or ASS/SSA track's dialogue against ASR word timestamps and VAD
    /// speech onsets, and prints per-track placement stats. Directories are walked recursively.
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
    /// Manage ASR models for local transcription and voice activity detection.
    Asr {
        #[command(subcommand)]
        command: AsrCommand,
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
    /// Write a copy of everything recorded (runs, findings, decisions) to one file, for subcheck on
    /// another computer or the web app to import.
    ///
    /// The `--llm-cmd` of each run is in it, with anything written there, such as a key.
    Export {
        /// The file to write. It must not exist.
        #[arg(value_name = "FILE")]
        to: PathBuf,
    },
    /// Take in the runs, findings and decisions of a file that `export`, or the web app, wrote.
    ///
    /// What is recorded here stays, and of two decisions on one finding the later counts, so the
    /// same file can be imported again. Records go to the file here that they were made of, which
    /// is looked for by its name and size at its path, among PATHS and among the files already
    /// recorded. A command a run was made with is not run from an import: `scan --run` then needs
    /// `--llm-cmd` or `--llm`.
    Import {
        /// The file to read; it is not changed.
        #[arg(value_name = "FILE")]
        from: PathBuf,
        /// MKV files, or directories to search for them.
        paths: Vec<PathBuf>,
    },
}

#[derive(Subcommand)]
enum AsrCommand {
    /// Download and SHA-256 verify the default GGML Whisper and Silero VAD models.
    FetchModels {
        /// Destination directory. Default: $XDG_DATA_HOME/subcheck/models (or
        /// ~/Library/Application Support/subcheck/models on macOS,
        /// ~/.local/share/subcheck/models on Linux).
        #[arg(long, value_name = "PATH")]
        dir: Option<PathBuf>,
        /// Download only the Silero VAD model (for external command or HTTP ASR servers).
        #[arg(long)]
        vad_only: bool,
        /// Re-download and overwrite existing model files.
        #[arg(long)]
        force: bool,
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
    /// settings file's `default`, else claude; with --run, the run's, unless that is a command
    /// which came by import.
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
    /// The most lines one LLM call carries; a file's lines go in as few calls as that allows, of
    /// even size. For a server, at most as many as fit the context it reports, with no limit of
    /// 400, and this many when it reports none. Default: the entry's `chunk_lines`, cut the same
    /// way; for a server, as many as fit, at most 400; else 400.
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

/// The end of `subcheck --help`: where this process's database and settings file are, as core
/// works them out ([`store::location`], [`config_path`]), and the variable that names another.
/// The paths themselves, not the rule: the rule has a case for each platform and each `XDG_*`
/// variable (README, Where findings are kept and LLM settings).
fn files_help() -> String {
    let database = match store::location() {
        Ok(at) if at.from_env => format!("{}, as SUBCHECK_DB says", at.path.display()),
        Ok(at) => format!("{}; SUBCHECK_DB names another", at.path.display()),
        Err(e) => format!("nowhere: {e}"),
    };
    let from_env = std::env::var_os("SUBCHECK_CONFIG").is_some_and(|v| !v.is_empty());
    let settings = match config_path() {
        Ok(path) if from_env => format!("{}, as SUBCHECK_CONFIG says", path.display()),
        Ok(path) => format!("{}; SUBCHECK_CONFIG names another", path.display()),
        Err(e) => format!("nowhere: {e}"),
    };
    format!("Files:\n  The database is {database}.\n  The settings file is {settings}.")
}

/// The view `run` selects, as `review`, `list` and `apply` take it. With nothing to default to,
/// the store's `no runs yet` goes on to say what makes a run: on a fresh install it is the first
/// thing each of them says.
fn view(db: &Store, run: &[String]) -> Result<store::Run> {
    let selector = Selector::parse(run)?;
    if matches!(selector, Selector::Newest | Selector::NewestFolders) && db.newest_scan()?.is_none()
    {
        anyhow::bail!("no runs yet: `subcheck scan <files or directories>` makes one");
    }
    db.view(&selector)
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
            let shown = view(&db, &run)?;
            tui::run(tui::Open::View(shown), db, &state, karaoke)
        }
        Command::Timing {
            paths,
            langs,
            verbose,
        } => timing(&paths, &langs, verbose),
        Command::Audio {
            paths,
            ffmpeg,
            verbose,
        } => audio(&paths, ffmpeg.as_os_str(), verbose),
        Command::Retime {
            paths,
            langs,
            ffmpeg,
            verbose,
        } => retime(&paths, &langs, ffmpeg, verbose),
        Command::Asr { command } => match command {
            AsrCommand::FetchModels {
                dir,
                vad_only,
                force,
            } => asr_fetch_models_cmd(dir.as_deref(), vad_only, force),
        },
        Command::Apply(args) => apply_run(args),
        Command::List {
            run,
            accepted,
            rejected,
            pending,
            mpv,
        } => {
            let run = view(&Store::open()?, &run)?;
            let filter = match (accepted, rejected, pending) {
                (true, _, _) => Filter::Only(State::Accepted),
                (_, true, _) => Filter::Only(State::Rejected),
                (_, _, true) => Filter::Only(State::Pending),
                _ => Filter::All,
            };
            // A reader that has gone (`subcheck list | head`) has what it wanted.
            out::print_text(&list::render(&run, filter, mpv)).context(STDOUT)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Export { to } => {
            Store::open()?.export(&to)?;
            out::print_text(&format!("wrote {}\n", to.display())).context(STDOUT)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Import { from, paths } => {
            import(&from, &paths)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// `subcheck import`: what came in on stdout, and the files left out on stderr.
fn import(from: &Path, paths: &[PathBuf]) -> Result<()> {
    let took = Store::open()?.import_file(from, paths)?;
    let mut said = String::new();
    for (there, here) in &took.moved {
        let _ = writeln!(said, "{} is {here}", one_line(there));
    }
    let _ = writeln!(
        said,
        "imported {} file{}: {} new finding{}, {} decided anew",
        took.files,
        plural(took.files),
        took.findings,
        plural(took.findings),
        took.decided
    );
    // The files left out are named though the reader has gone: the records are in.
    out::print_text(&said).context(STDOUT)?;
    for warning in &took.warnings {
        eprintln!("warning: {warning}");
    }
    for (path, why) in &took.left_out {
        let why = match why {
            LeftOut::NotHere => "it is not here",
            LeftOut::Another => {
                "a file of its name is here with another size, as when fixes were applied there: \
                 copy that file here, or scan the one here"
            }
            LeftOut::Several => "more than one file here could be it",
        };
        eprintln!("subcheck: left out {}: {why}", one_line(path));
    }
    // A file that only shares its name can be another show's, and hide that this one is not here.
    let away = |(path, why): &(String, LeftOut)| match why {
        LeftOut::NotHere => true,
        LeftOut::Another => !Path::new(path).exists(),
        LeftOut::Several => false,
    };
    if paths.is_empty() && took.left_out.iter().any(away) {
        eprintln!(
            "subcheck: name the folder your files are in after {}",
            from.display()
        );
    }
    Ok(())
}

/// A path from another computer's records, which can hold anything: a line end in it would let it
/// say more than a path.
fn one_line(path: &str) -> String {
    path.replace('\n', "\\n")
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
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
    let run = view(&db, &a.run)?;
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
        &mut out::Escaped(std::io::stdout().lock()),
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
    let screen = !args.no_tui
        && !args.dry_run
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal();
    if screen {
        // Readying the LLM may run a command.
        tui::stop_in_background();
    }
    let settings = Settings::load().map_err(anyhow::Error::msg)?;
    let state = store::state_dir()?;
    let mut db = Store::open()?;
    let mut log = tui::Tee::new(out::Escaped(std::io::stderr()));
    let wait_lines = WaitLines::new(Box::new(out::Escaped(std::io::stderr())), llm::HOLD);
    let waits: Waits = &|wait| wait_lines.say(wait);
    let mut opts = resolve_scan_options(&args, &settings, &db)?;
    let ScanArgs {
        paths,
        dry_run,
        karaoke,
        ..
    } = args;

    if dry_run {
        // A dry run calls no LLM, so only a server is readied, whose context sizes the chunks it
        // prints: a command that is not installed can still show its prompts.
        if opts.backend.context().is_some() {
            opts.backend = ready(opts.backend, &mut log, waits)?;
        }
        scan::dry_run(
            &paths,
            &opts,
            &db,
            &mut out::Escaped(std::io::stdout().lock()),
            &mut out::Escaped(std::io::stderr()),
        )?;
        return Ok(ExitCode::SUCCESS);
    }

    let adding = opts.into.is_some();
    let cancel = AtomicBool::new(false);
    // Run LLM and ASR preflight checks before `scan::plan_found` mutates the store (creating a
    // new scan or adding files / stamping `scans.asr_backend` on `--run`), while skipping them
    // whenever no target file needs the corresponding check. The files are found once for all
    // three, so a share is walked once as the scan starts.
    let found = scan::find(&paths)?;
    if found.needs_llm(&opts, &db, &cancel)? == Some(true) {
        opts.backend = ready(opts.backend, &mut log, waits)?;
    }
    if let Some(asr) = &opts.asr
        && found.needs_asr(&opts, &db, &cancel)? == Some(true)
    {
        decode::check(asr.ffmpeg.as_os_str())
            .and_then(|()| asr.provider.ready())
            .map_err(anyhow::Error::msg)?;
    }

    let planned = scan::plan_found(&found, &opts, &mut db, &mut log)?;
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

    let (s, stopped) = match planned {
        Planned::Nothing(s) if screen => {
            match review::nothing_to_check(&db, &s, opts.into.as_deref())? {
                Some(shown) => {
                    return tui::run(tui::Open::View(shown), db, &state, karaoke);
                }
                None => (s, None),
            }
        }
        Planned::Nothing(s) => (s, None),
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
        Planned::Scan(plan) => scan_without_screen(plan, &opts, &mut db, waits, &cancel)?,
    };
    for line in scan::summary_lines(&s, adding) {
        eprintln!("{line}");
    }
    // Last, so that it is not lost above the summary of what was checked before it.
    if let Some(why) = stopped {
        anyhow::bail!(why);
    }
    Ok(if s.failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Run `plan`, each file's line on stderr as it ends: its summary, and why the LLM stopped it when
/// it did.
fn scan_without_screen(
    plan: scan::Plan,
    opts: &scan::Options,
    db: &mut Store,
    waits: Waits<'_>,
    cancel: &AtomicBool,
) -> Result<(scan::Summary, Option<String>)> {
    let report = |event| {
        if let scan::Event::Waiting(wait) = event {
            waits(wait);
        }
    };
    let log = &mut out::Escaped(std::io::stderr());
    Ok(
        match scan::execute_until(plan, opts, db, log, &report, cancel)? {
            ExecuteEnd::Done(s) | ExecuteEnd::Cancelled(s) => (s, None),
            ExecuteEnd::Stopped(s, why) => (s, Some(why)),
        },
    )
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
    let track = tools::extract::pick_track(&layout.tracks, track)?;

    // Built in memory, then written in one go: a failed extraction leaves no partial file behind.
    let mut buf = Vec::new();
    let done = subs::extract(&r, &layout, track, walk, &mut buf)
        .with_context(|| format!("extracting track {} of {}", track.id, file.display()))?;

    let output = output.unwrap_or_else(|| {
        PathBuf::from(tools::extract::default_filename(file, track.id, done.kind))
    });
    if output == Path::new("-") {
        // A reader that has gone (`extract -o - | head`) has what it wanted.
        out::print(&buf).context(STDOUT)?;
    } else {
        // Never over the MKV itself, and `--force` replaces a file whole or not at all.
        tools::extract::write_output(&r, &output, &buf, force).map_err(|e| {
            // Said only for a name that exists: `--force` is no answer to anything else.
            let hint = if e.kind() == std::io::ErrorKind::AlreadyExists {
                " (use --force to overwrite)"
            } else {
                ""
            };
            anyhow::Error::new(e).context(format!("creating {}{hint}", output.display()))
        })?;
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

/// What a write to stdout that failed was doing, for its error.
const STDOUT: &str = "writing to stdout";

/// A block per file on stdout. A path or file that cannot be read is reported on stderr, a track
/// that cannot be read in its row, and the rest are still checked; any of them makes the exit status
/// 1. A shifted or unsupported track is a result, not a failure.
///
/// Once stdout's reader has gone (`subcheck timing dir | head`) no more files are checked, and the
/// status is that of the files checked so far.
fn timing(paths: &[PathBuf], langs: &[String], verbose: bool) -> Result<ExitCode> {
    let (files, mut failed) = labelled_files(paths);
    for (file, name) in &files {
        match tools::timing::analyze_file(file, langs) {
            Ok(analyzed) => {
                if let Some(t) = analyzed.truncated {
                    eprintln!("{}", t.warning(file));
                }
                failed |= analyzed.unread;
                let block =
                    timing::render(name, analyzed.video.as_ref(), &analyzed.tracks, verbose);
                if !out::print_text(&block).context(STDOUT)? {
                    break;
                }
            }
            Err(e) => {
                eprintln!("subcheck: {}: {e:#}", file.display());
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

/// As `timing`: a block per file on stdout, and exit status 1 when a path, a file or a window
/// cannot be read. A track out of line is a result, not a failure. A missing ffmpeg stops it
/// before the first file, and a reader that has gone stops it before the next.
fn audio(paths: &[PathBuf], ffmpeg: &std::ffi::OsStr, verbose: bool) -> Result<ExitCode> {
    if let Err(e) = decode::check(ffmpeg) {
        eprintln!("subcheck: {e}");
        return Ok(ExitCode::FAILURE);
    }
    let (files, mut failed) = labelled_files(paths);
    for (file, name) in &files {
        match tools::audio::analyze_file(file, ffmpeg) {
            Ok(analyzed) => {
                if let Some(t) = analyzed.truncated {
                    eprintln!("{}", t.warning(file));
                }
                let block = audio::render(
                    name,
                    &analyzed.tracks,
                    &analyzed.windows,
                    &analyzed.pairs,
                    verbose,
                );
                if !out::print_text(&block).context(STDOUT)? {
                    break;
                }
            }
            Err(e) => {
                eprintln!("subcheck: {}: {e:#}", file.display());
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

/// As `audio`: a reader that has gone stops it before the next file.
fn retime(
    paths: &[PathBuf],
    langs: &[String],
    ffmpeg: Option<PathBuf>,
    verbose: bool,
) -> Result<ExitCode> {
    let prepared =
        tools::retime::prepare(ffmpeg, "use `subcheck retime`").map_err(anyhow::Error::msg)?;
    let (files, mut failed) = labelled_files(paths);
    for (file, name) in &files {
        match tools::retime::analyze_file(
            file,
            langs,
            prepared.ffmpeg.as_os_str(),
            prepared.provider.as_ref(),
            &prepared.cfg,
        ) {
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
                let block = asr::run::render(name, &report, verbose);
                if !out::print_text(&block).context(STDOUT)? {
                    break;
                }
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

fn asr_fetch_models_cmd(dir: Option<&Path>, vad_only: bool, force: bool) -> Result<ExitCode> {
    let dest_dir = asr_models::resolve_dest_dir(dir).map_err(anyhow::Error::msg)?;
    let cfg = config_path().ok();
    let models = asr_models::selected_models(vad_only);
    let opts = asr_models::RunOptions {
        models,
        dest_dir: &dest_dir,
        vad_only,
        force,
        has_asr_feature: cfg!(feature = "asr"),
        config_path: cfg.as_deref(),
        stderr_is_tty: std::io::stderr().is_terminal(),
    };
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    asr_models::run_fetch_models(&opts, &mut stdout, &mut stderr).map_err(anyhow::Error::msg)?;
    Ok(ExitCode::SUCCESS)
}

/// The MKV files under `paths`, by path, each with the label its block is headed by, and whether
/// a path could not be read (said on stderr). Says so when there are none.
fn labelled_files(paths: &[PathBuf]) -> (Vec<(PathBuf, String)>, bool) {
    let discovered =
        tools::discover_mkv_files(paths, &AtomicBool::new(false)).expect("uncancelled");
    for w in &discovered.warnings {
        eprintln!("warning: {w}");
    }
    for e in &discovered.errors {
        eprintln!("subcheck: {e}");
    }
    let failed = !discovered.errors.is_empty();
    if discovered.files.is_empty() && !failed {
        eprintln!("Nothing to check: no MKV files found");
    }
    let labelled = discovered
        .files
        .into_iter()
        .map(|f| (f.path, f.label))
        .collect();
    (labelled, failed)
}
