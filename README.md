# subcheck

Proofread the text subtitles embedded in MKV files with an LLM, then review the fixes.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="https://daveyhughes.com/readme/subcheck/window-light.webp">
  <img alt="The subcheck window reviewing the subtitles of Monty Python's Life of Brian: the list of fixes, and the selected line paused in the video above its fix" src="https://daveyhughes.com/readme/subcheck/window-dark.webp">
</picture>

subcheck runs on Linux and macOS; its Rust does not build on Windows, where WSL runs the command.
Besides the `subcheck` command there are two windows on the same reviews: a Qt app on Linux, built
from source ([Development](#development)), and a native [macOS app](#the-macos-app) with the
command inside it, ready to download.

A check needs an LLM: by default the `claude` command (Claude Code), signed in, which is sent the
subtitle lines and spends that account's usage; `--llm` picks another, one on your own machine
among them. mkvtoolnix makes the fixes in the files, ffmpeg reads the audio for `audio` and
`retime`, and mpv plays a finding ([Install](#install)).
[Files subcheck writes](#files-subcheck-writes) lists what it leaves on disk.

```sh
subcheck scan ~/Videos/Show   # check its MKVs' English subtitles, reviewing the fixes as they come
subcheck review               # the newest run's fixes again: accept, reject or reword each
subcheck apply                # make the accepted fixes, keeping each original as <name>.mkv.orig
```

- `subcheck extract` writes a subtitle track out the way mkvextract does, reading only the
  subtitle packets (through the file's Cues) instead of the whole file. An output file that exists
  is left alone unless `--force` is given, which replaces it whole or not at all, with its owner,
  group and permissions kept where they can be (one in a folder you may not write to is written in
  place); a read-only file is refused even then, and the MKV being read is never written over.
- `subcheck scan` sends the English lines to an LLM and records each suggested fix in its database
  ([Where findings are kept](#where-findings-are-kept)), with each track `timing` finds shifted,
  and what each LLM call used ([LLM costs](#llm-costs)). `--llm` picks the LLM: `claude` (the
  default), `gpt`, `ollama:<model>`, or an entry in the [settings file](#llm-settings).
  `ollama:<model>` calls Ollama's server, not the `ollama` command: the server at `OLLAMA_HOST`
  (`127.0.0.1:11434` when unset), with the model pulled (`ollama pull <model>`). A file unchanged
  since any earlier scan checked it the same way is skipped; `--force` checks it again. A truncated
  file (`warning: <file>: truncated: …`), or one with a track that could not be read
  (`track …: skipped: …`), is never skipped: every scan of it checks it again, and sends the lines
  it could read to the LLM, at their cost, again, until the file is replaced or left out of the
  scan.
  `--run <run>` adds the files to that run, making only the checks they need. On a terminal it opens
  review's screen as it starts, and each file's findings join the list when the file is done
  ([Review](#review)); `--no-tui` prints its log instead. `--karaoke` makes the screen's apply
  re-space per-letter karaoke as `apply --karaoke` does.
- `subcheck review` steps through a run's fixes, or those of the files under some paths, to
  accept, reject or reword each one. With no argument it opens the folders that hold the newest
  run's files.
- `subcheck list` prints a run's fixes (or those of the files under some paths) as text, under
  what their LLM calls cost; `--mpv` adds a command that opens each one.
- `subcheck apply` makes a run's accepted fixes in the MKV files, keeping each original as
  `<name>.mkv.orig`: a file's typos and timing fixes in one remux, each shifted line moved by whole
  frames on the video's frame grid. Needs mkvtoolnix.
- `subcheck timing` reports subtitle tracks shifted by whole frames against the video, up to 10 s
  either way (3 frames for a clip of 100 keyframes or fewer), with the `mkvmerge --sync` that fixes
  a whole-track shift. Keyframes stand in for cuts; those an encoder forces once a GOP runs long
  are left out when looking for a shift, and a track whose times point two ways reads `unclear`
  and says where. A track with too few lines on cuts is timed by the lines it shares with another
  track. No LLM, nothing recorded.
- `subcheck audio` reports whether audio tracks holding the same sound in different formats (a
  TrueHD and its AC-3, a FLAC and an AAC of it) line up, with the `mkvmerge --sync` that fixes a
  steady lag. Needs ffmpeg; nothing recorded.
- `subcheck retime` previews ASR per-line retiming on dub-transcript SRT and ASS/SSA tracks
  against matching-language audio using Whisper DTW word timestamps and Silero VAD
  ([ASR retiming](#asr-retiming)). Needs `[asr]` in the [settings file](#llm-settings) and ffmpeg;
  nothing recorded.
- `subcheck export` writes the whole database to a file, and `subcheck import` takes one in, from
  another computer or [the web app](#the-web-app) ([Moving records](#moving-records)).
- `subcheck asr fetch-models` downloads and SHA-256 verifies the default GGML Whisper and Silero VAD
  models ([Models](#models)) and prints the `[asr]` config snippet for `config.toml`.

There are two desktop apps and a web app as well: [Which one to use](#which-one-to-use) compares them.

## Install

```sh
cargo build --release
ln -s "$PWD/target/release/subcheck" ~/.local/bin/subcheck   # any directory on your PATH
```

The link follows the build, so a later `cargo build --release` updates the command.

To install a copy instead, `cargo install --locked --path cli` builds it into cargo's bin directory
(`~/.cargo/bin` by default); run it again after each update. Without a checkout, this builds the
same copy from the repository, and `cargo uninstall subcheck` removes either:

```sh
cargo install --locked --git https://github.com/Davey-Hughes/subcheck subcheck
```

`subcheck --version` names the build: the version, and for a build from a git checkout the commit
it was built from (`subcheck 0.1.0 (e63cd6f)`), which is what to give with a bug report. A build
from a source tree with no repository says the version alone; `cli/build.rs` says when.

Building needs Rust 1.91 or later; in a checkout, rustup takes the version `rust-toolchain.toml`
names. It needs a C compiler (SQLite is compiled in). Default builds also compile vendored
`whisper.cpp`, which needs a C++ compiler, `cmake`, and `libclang` / `clang`. To build pure Rust
without built-in Whisper (where external `command` and HTTP `url` ASR providers still work):

```sh
cargo build --release --no-default-features
```

To enable GPU acceleration in built-in `whisper.cpp` (each GPU feature implies `asr`):

- **Vulkan** (`--features asr-vulkan`): needs `glslc` (from shaderc) and Vulkan headers/loader
  (`vulkan-headers`, `vulkan-icd-loader`, or equivalent).
- **Metal** (`--features asr-metal`, macOS): needs Xcode Command Line Tools.
- **CUDA** (`--features asr-cuda`): needs the CUDA toolkit (`nvcc`, `cudart`, `cublas`).

```sh
cargo build --release --features asr-vulkan   # or asr-metal, asr-cuda
```

A build with `whisper.cpp` in it is for the machine that made it: `whisper.cpp` is compiled for
that CPU (`-march=native`; on ARM, `-mcpu=native`), so the binary, copied to a machine whose CPU
lacks an instruction the first has, dies there with an illegal instruction. For a binary that will
run elsewhere, build with `GGML_NATIVE=OFF` in the environment, which the build hands to
`whisper.cpp`'s cmake. On x86-64 the binary then still needs AVX2, FMA, F16C and BMI2, which Intel's
mainstream Core CPUs have had since Haswell (2013) but many a later Pentium, Celeron or Atom lacks;
each has a switch of its own, handed over the same way (`GGML_AVX2=OFF`). The build does not see
these variables change: where `target/` already holds a build, run
`cargo clean --release -p whisper-rs-sys` first. Debian 12's GCC 12 crashes compiling
`whisper.cpp` with the tuning on; `CC=clang CXX=clang++` gets round it.

```sh
GGML_NATIVE=OFF cargo build --release
```

At run time:

| Needs | For |
|---|---|
| `claude` or `codex`, Ollama's server with the model pulled (for `ollama:<model>`), or a server or command of your own (`--llm-cmd`, or an entry in the [settings file](#llm-settings)) | `scan` |
| `mpv` | `o` in review |
| mkvtoolnix 65.0 or later (84.0 for a track apply writes as `.mks`) | `apply` |
| ffmpeg | `audio`, `retime`, `scan --asr` |

On an Apple Silicon Mac, [the macOS app](#the-macos-app) is the window with the CLI inside it,
ready to download.

## Which one to use

subcheck comes as four programs over one library: the `subcheck` command with its terminal screen,
the Qt app on Linux, the macOS app, and [the web app](#the-web-app). They find the same typos and
timing errors with the same LLM, and record them alike, so work can move between them
([Moving records](#moving-records)).

What each can do:

| | Command and terminal | Qt and macOS apps | Web app |
|---|---|---|---|
| Find typos with an LLM | yes | yes | yes |
| Find shifted tracks by the video's keyframes | yes | yes | yes |
| Accept, reject, reword, undo, filter, find | yes | yes | yes, all but the line-break preview |
| Show a finding in the video | in mpv (`o`) | in the window | no |
| Put the fixes in the MKVs | `subcheck apply` | Apply Fixes | no: it downloads the fixed subtitle tracks |
| [Retime by speech](#asr-retiming), [compare audio tracks](#audio) | yes | yes | no |
| `claude` and `codex`, on their subscriptions | yes | yes | no: a page cannot run a command |
| Claude by its API key | through `claude`, or a service like OpenRouter | as the command | yes |
| OpenAI, OpenRouter, Ollama, a server of your own | yes | yes | yes, where the server allows web pages |
| `extract`, dry runs, scripts | yes | dry runs | no |

What each is more or less convenient for:

| | More convenient | Less convenient |
|---|---|---|
| Command and terminal | A whole library at once, over ssh on the machine that has the videos, or from a script. One command from finding to fixed MKVs. | Building it, and installing mkvtoolnix and an LLM's command. |
| Qt and macOS apps | Deciding by eye and ear: the video plays beside each finding, and Apply Fixes is a click away. | Building the Qt app; a Mac needs Apple Silicon and macOS 26. |
| Web app | Nothing to install, on any system: open the page, enter an API key, open a folder. Good for a few episodes, for a computer that is not yours to install on, or to try subcheck. | Every call is billed to an API key. The folder is opened again at each visit, the tab has to stay open while it scans, and the fixes take another step to get into the MKVs. |

The web app reads as little of each file as the others do, a few megabytes of an episode, so an
episode of many gigabytes is no slower to open. A good way to use two of them: scan and review in
the browser, wherever you are, then take the records to the computer with the videos and let
`subcheck apply` make the fixes there.

## The web app

The web app is subcheck compiled to WebAssembly, with a page around it. It is hosted as plain files,
and everything runs in the browser that opens it: the site gets no video, no subtitle, no key and no
record.

1. In Settings, choose the LLM and enter an API key, or the address of a server of your own.
2. Open… asks for a folder of MKVs, which it takes with the folders in it, or for single files. Or drop
   folders and files anywhere on the page: all that is dropped at once is opened together.
3. Scan checks them. Findings join the list as each file is done: Accept or Reject each, in the
   details beside the list or by its key. Other files can be opened once the scan has ended.
4. Download Fixes makes the accepted fixes in copies of the subtitle tracks and saves those: one
   track as a file, several as `subcheck-fixes.zip`, with the mkvmerge commands that would put them
   in the MKVs. To have [apply](#apply) do that, with its checks and backups, take the records to the
   command ([Moving records](#moving-records)).

**The page.** It is laid out as the Qt app is. The header starts with the review's name, over what
runs, or how it ended and how many findings are to review, accepted and rejected. Beside the name is
Open…, a menu of Folder…, Files… and each folder the browser remembers, such as Open Season 1 Again.
Then come the other buttons of the steps above, Records, Settings, `?` and the Find box. Scan is
Cancel while one runs. Nothing is opened, by the menu or a drop, while a scan runs or a wording is
being written. The sidebar has three lists:

- **Reviews**: one for each show's folder there are records of, with how many of its findings are to
  review. A click opens it, but not while a scan runs.
- **Show**: All, To Review, Accepted and Rejected, each with its count. The one chosen is what the
  list holds.
- **Episodes**: the review's, each with where its check is: Waiting, Waiting to check again, Checking,
  Checked, No findings or Failed. A click goes to the episode's first finding in the list. Of one with
  no findings it shows what the check said, which for a failed one is why.

A finding that several episodes share is one row; ▸ at its left, or Enter, opens it into its episodes,
and the row or one of them is decided as in [Review](#review). The details have the selected finding:
the line in the subtitles now, over the line with the fix, then why, the lines around it, and its
file and track under Technical details. Edit Wording…, or a click on the fix, writes a wording of
your own, which Enter accepts and Esc leaves; until then the sidebar, the list and the Find box wait,
and with words of yours in it the browser asks before a reload or a closed tab drops them. Back to
Undecided takes a decision back, and Undo the last thing decided. Under a finding of the episode you
last clicked, or of the review's first until you click one, is what the check said of that episode,
with Check Episode Again…, which asks first.

Rows, at the right of the list's heading, chooses how each finding is drawn, in the Qt app's three
styles ([Development](#development) says what is in each): Compact, on one line; Two Lines, until you
choose; and Rich, which adds why it was found and a dark tile with its line. The browser keeps the
choice.

In a window of 960 pixels or less the sidebar is folded away, and the Sidebar button opens it over the
list; in one of 768 or less, as on a phone or a small tablet held upright, the details are under the
list. With larger text set in the browser, both come at a wider window.

**Keys.** `?`, or the button with that sign, lists them:

| Key | Does |
|---|---|
| `j` `k` ↓ ↑ | next, previous finding |
| `n` `p` | next, previous episode |
| PgDn PgUp | ten findings down, up |
| `g` `G` Home End | first, last finding |
| Enter | show or hide each episode of a row |
| `a` `r` | accept, reject |
| `e` | edit the wording |
| `x` | back to undecided |
| `u` | undo |
| `f` | the next of All, To Review, Accepted and Rejected |
| `/` | to the Find box, where Enter finds the next and Shift+Enter the one before |
| `c` | check the episode again |
| `y` `n` | yes, no to a question |
| Esc | no to a question; leave a wording, the Find box, the sidebar, a menu, a list or a box |

Tab goes through the page's buttons, as on any page.

**Boxes.** Settings, Records and the others that open over the page close by ×, by Esc or by a click
beside them. Two stay on such a click: Settings while a change in it is not saved, and the question
whether to replace your decisions. × and Esc close Settings without the change. A list open in Settings
closes first, alone.

Saving Settings in one tab updates the page in other tabs and leaves their open drafts in place.
Save combines independent changes, keeping each LLM's address and key together. If two tabs changed
the same setting differently, choose **Keep mine** or **Use saved** for each conflict, then Save
again. Save checks for any further changes before writing. When changes last only for this visit,
independent changes still apply, but the page and new scans use the verified saved value for any
conflict, including a cleared key. The temporary edit stays in Settings for review on Save.
Erase Everything closes open Settings boxes and discards their drafts, even in other tabs.

**Colors.** The page is light or dark as the browser asks for. Palette, under Colors in Settings, has
the Qt app's five: the default, and one each for deuteranomaly/deuteranopia, protanomaly/protanopia,
tritanomaly/tritanopia, and little or no color vision. The sample under it shows the one picked, or in
the open list the one that the mouse or the arrow keys are on, and Save puts the one picked on the
page. A state has its mark and its word in all of them, but in Compact rows its mark alone, with the word
when the mouse is on it.

**Two files with one name.** A page knows a file only by its path in the folder you opened, so the
`Season 1/E01.mkv` of two shows look like one file. When a scan would replace decisions made on a
file of another size, the page says how many and in which folder, and asks: leave those files out of
the scan, scan and replace, or cancel. It asks for a video that has changed in size since too, as by
[apply](#apply), since it cannot tell the two apart; one that changed and kept its size is checked
again without a question. To keep every decision, export the records first; to have them back, open
the folder they are of and import them. That puts them in the place of the other show's, so the page
asks before an import too, when it would take decisions out of sight: export those as well, then
import and replace, or cancel. A decision whose fix has been put in the file since is no such loss.
If you open files while a check's replacement question is up, start the check again to review any
new question. Two folders of one name, or two files, are not opened when they are dropped
together: open and scan one, then the other. Chrome, Edge and others made of Chromium call the second
`Film (1).mkv`, so in any browser but Firefox a real file of that name is not opened together with
`Film.mkv` either: Files… takes both.

**What goes where.** The subtitle lines go from the browser straight to the LLM's service, with the
key. The records are kept in the browser's private storage for the page, and the settings, the key
among them, and the style of the rows in its `localStorage`. Records ▸ Erase Everything clears all of
it, and names what the browser would not let go of. The first time Settings opens with no saved
entry, it stores only a marker so a draft opened before an erase can never restore an erased key.
Settings uses a separate IndexedDB entry with only an opaque revision and erase metadata, so a tab
cannot save against an outdated copy of `localStorage`. Erase Everything uses a temporary marker
to notify other tabs even when no settings were saved, then removes the entry. Only the erase
metadata in IndexedDB stays. Until the saved settings are verified, the page uses nothing of them but
the palette, for its colors. If the browser cannot verify a revision on Save, Settings keeps the
draft open for retry or review. If Settings reports that changes apply only for this visit, reopen
it and save again once storage works. The page rechecks the saved settings for conflicts. What
you save from Settings opened while storage did not work lasts for this visit only, even once it
works: to keep it, reload the page then and enter it again, as the page says. If a saved
address or key conflicts with a change for this visit, checks use the saved pair. The temporary edit
stays in Settings for review and can only be used again after you save it, even if another tab clears
the saved key. If a retry draft was opened before storage recovered, review its edits, then close and
reopen Settings before saving. Changes made in that draft must be entered again. Edits stay in memory
until Save. Anyone who can use the browser can use the key, so give it a spending limit. A browser can
clear a site's storage: Safari does after seven days of use without a click or a key in the page,
others when the disk is full. Export the records to keep them for certain. A private window may
keep nothing, and the page then says so.

Scans and episode rechecks verify the current saved Settings before starting. If storage cannot be
verified, try the scan or recheck again when it works. Edits for this visit stay in memory during
the outage. Some browsers never let the page verify them: at an `http` address other than
`localhost`, or with this site's storage refused. Checks there use the settings of this visit, as long
as the page can read no saved ones. If it finds some that it was never able to verify, checks stay
blocked: export your records, use Erase Everything, then enter the settings again. Opening a box while
a check waits stops it, and the page says that it was not started.

Confirming Erase Everything cancels checks waiting to start and blocks new checks until erasure
finishes or is refused, or the page breaks off. It removes the saved settings even when they cannot
be verified. If the browser would not show whether any are left, the page says so. If the browser
could not erase Settings, try erasing again or save Settings before starting a new check. Until you
do so in that tab, its Settings box shows what the browser still has, and nothing there uses it.

Opening files while a check waits cancels it, even when replacing a file of the same name. This also
applies while the page is asking whether to replace decisions from a previous check. Click Scan or
Check Episode Again… to check the files now open and review any new question. When a recheck's Yes is
waiting for verification, No still cancels it.
If a write was interrupted and Settings keeps closing because the saved values cannot be verified,
use Records ▸ Erase Everything to start over. This deletes the settings, including the API key, and
the scan and review records for this site. Export any records you want to keep before erasing.

**LLMs.** Claude is called by its own API, with `claude-opus-5-6` unless you choose another model, at
the effort the model has by default. An organization with a zero data retention arrangement cannot
use Claude here, whichever the model: the API refuses its calls from web pages. It needs the
`subcheck` command, or another service. When one of Claude's safety checks turns a call down, the
API has another Claude model answer it (Haiku has no such stand-in). OpenAI and OpenRouter work with
a key of theirs. List Its Models asks the service what it has. Model then offers those that hold what
you type, or all of them on a click or ↓, and takes any other name too. Any other server has to speak
OpenAI's chat completions and allow requests from web pages (CORS):

- Ollama allows them from the sites in `OLLAMA_ORIGINS`: start it as
  `OLLAMA_ORIGINS=https://subcheck.example.com ollama serve`.
- A page on `https` may call `http://localhost` in Chrome, Edge and Firefox, but not in Safari. The
  browser may ask you first.
- A server on another machine, on your own network too, needs `https`: a page on `https` cannot call
  it over plain `http`.

A busy service is waited for and asked again, and a scan stops once the LLM looks to be down, both as
[the command's do](#llm-settings). A `Retry-After` counts where the service lets a page read it.

A file is checked again when a scan uses another LLM than the one that checked it, and the web app's
Claude, by its API, counts as another than the command's `claude`.

**Browsers.** Its tests run in Chromium and Firefox. Chrome and Edge remember a folder, picked or
dropped, so that opening it again is one click; the others ask for it at each visit. Safari has all
that the page uses, but nobody has tried it there. One tab at a time has the records open; a second
says so.

### Hosting it

The site needs [Trunk](https://trunkrs.dev) 0.22.3, the browser's Rust target, and `clang` with
`llvm-ar` (SQLite is compiled for the browser, which GCC cannot do) to build:

```sh
rustup target add wasm32-unknown-unknown
cargo install trunk --locked --version 0.22.3
cd web && trunk build --release
```

That leaves the whole site in `web/dist/`, about 4.5 MB, 2 MB of it to download when compressed. Any
server of files can host it, in any folder:

- It has to be `https` (or `localhost`): a browser gives other pages no private storage.
- Give it a domain or subdomain of its own. A script on any page of the same origin could read the
  key.
- Have the server send `Cache-Control: no-cache`, so that a browser asks for a newer version at each
  visit, and `.wasm` as `application/wasm`.
- Have it send the `Content-Security-Policy` below. It lets no script run but the site's own, in the
  page and in the worker that holds the key, and no other site show the page in a frame. The page
  has the same policy in itself, but there it covers neither the worker nor frames.

With Caddy:

```
subcheck.example.com {
	root * /srv/subcheck
	encode
	header {
		Cache-Control no-cache
		Content-Security-Policy "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; style-src 'self'; img-src 'self'; connect-src *; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
	}
	file_server
}
```

To work on it, `trunk serve` in `web/` builds it at each change and serves it on
`http://localhost:8080`.

## Development

`dev/check-all.sh` runs what CI gates on (rustfmt, clippy, the tests), with the `apply` and `audio`
tests failing rather than skipping when mkvmerge or ffmpeg is missing. Run it before pushing a
branch. The tests run under [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov), and the
gate fails when they reach too few of the lines. So the script needs llvm-tools (`rustup component
add llvm-tools`) and the cargo-llvm-cov version CI installs, and stops first, naming it, when either
is missing. The tests read small MKVs committed under `core/tests/fixtures/`, with
mkvextract's output for each as the oracle; `dev/make-fixtures.sh` rebuilds them, needed only to
add or change one.

`dev/check-gui.sh` does the same for the Qt app under `gui/qt/`, whose CI job gates as well:
clang-format, then a CMake build that generates the C++ bindings to `ffi/`, qmllint over the QML,
the app's tests, the share of its C++ lines they reach, against CI's floor, and last a Release build
of every target. Besides Rust from rustup, which the build asks for the toolchain
`rust-toolchain.toml` names, it needs cmake, ninja, clang-format, Qt 6.12 (Quick, Test, qmllint and,
on Linux, D-Bus), [MpvQt](https://invent.kde.org/libraries/mpvqt) 1.2.1 with mpv 0.38 or later,
[gcovr](https://gcovr.com), [Corrosion](https://github.com/corrosion-rs/corrosion) and
[uniffi-bindgen-cpp](https://github.com/NordSecurity/uniffi-bindgen-cpp), installed with
`cargo install` at the tag CI installs; it stops first, naming the command, when the bindgen is
missing or at another tag. On Linux, two tests run real mpv, each on an X display of its own, the
pane's and the app's end to end, so the script needs Xvfb and xdotool there too, and a font, which
mpv needs to draw the subtitle the pane's test looks for; those displays are the tests' alone, and
nothing they play makes a sound.

`dev/check-web.sh` is the gate for the web app under `web/`, which CI's `web` job runs as it is:
rustfmt, clippy, the Rust tests, the site as it is hosted, and Playwright over that site in Chromium
and Firefox against stand-in LLMs. It then runs Playwright once more over a site built to count which
lines run, and fails when the tests reach too few of `web/`'s Rust or of its JavaScript. `web/` is a
Cargo workspace of its own, so the commands above leave it alone, but the site is mostly `core/`: run
the script when that changes too, and when the color table in `gui/qt/src/words.cpp` does, which the
Rust tests compare the page's palettes with. It needs Trunk and `clang` (as
[Hosting it](#hosting-it) says), llvm-tools, node, python3, mkvtoolnix and Playwright's browsers, and
its header says how to get them and how to leave Firefox out.

`dev/check-macos.sh` is the local mirror of GitHub's `gui-macos` job for the native macOS app under
`gui/macos/`: shell script syntax checks (`bash -n dev/*.sh gui/macos/scripts/*.sh`), testing the
`libmpv` cache, building the minimal patched `libmpv` and Swift UniFFI bindings, generating the
Xcode project with `xcodegen`, running Debug unit and seeded integration tests under coverage
against CI's `SubcheckCore` floor (`xcrun xccov`), building Release `Subcheck.app` and the `subcheck`
CLI, bundling with `finish-bundle.sh`, and running `check-bundle.sh` over the self-contained app.
Besides Xcode and Rust from rustup (`rust-toolchain.toml`), it needs `ffmpeg`, `libass`, `libplacebo`,
`vulkan-loader`, `molten-vk`, `meson`, `ninja`, `pkgconf`, and `xcodegen` from Homebrew.

The app is `subcheck-qt [run | paths…]` on Linux and `subcheck-macos [run | paths…]` on macOS,
which takes the run or paths `subcheck review` takes, and
with none opens the newest check's folders, as bare `subcheck review` does. Its window has two
views, which View ▸ List and View ▸ One by One choose (Ctrl+1 and Ctrl+2, ⌘1 and ⌘2 on macOS), List
until chosen. List has three columns: a sidebar with the reviews (one per show folder the store
holds, which a click opens), what the list shows (each filter with its count) and the view's
episodes (a click selects one and its first finding, when it has one); the findings, in the style
View ▸ Rows chooses (below), Two Lines until chosen; and the details panel, the video at its top, a
mark in the video's corner saying whether it plays or is paused, under the video a row with its
control bar (below) and Reject, Accept and Undo, then the selected finding, its line as the
subtitles have it now in a block above the line with the fix. The toolbar at the top of the window,
under the menus where the window draws them, shows the view's name and under it its counts—or a
running check, apply, or preview's progress, and once finished its outcome ahead of the counts (with
a tooltip when cut short)—and at its right the Find box (below). The row under the video holds the
bar at its left and Reject, Accept and Undo at its right, Undo last, on one line where the details
panel is wide enough for both, else the bar above them; it is in the window's size of text, and
stays put as the details scroll. One by One has
two columns: the sidebar hides, the findings list is narrow and in Compact rows whatever View ▸ Rows
chooses, which still chooses List's style, and the list's Rows button hides; and the details panel
takes the rest. There the video at its top is no taller than leaves room under it for the row with
its control bar and Reject, Accept and Undo, the finding's two lines and the row under them, and
never smaller than at the window's least size; the two lines are 6 pt larger than the details
panel's size of text; and the row under them holds ‹ Previous, where the line is in the list
(`2 of 6`, an open row's episodes counted) and Next ›, ‹ Previous grayed on the list's first line
and Next › on its last, and both while an edit is open; a double-click on Next › moves twice. The
rest of the details is below that row. While a video is open, from O, Show in Video, a double-click
on a row, or Play/Pause or Space with no video open, until Close Video (Shift+O), the video follows
the selection in both views: once the selection has rested for 250 ms, the video switches to the
selected finding's moment as Show in Video would open it, playing on if it played and paused if not,
so that several quick moves open only the finding they stop on. It does not switch while an edit is
open or review asks a question, and catches up once the edit or the question has ended; nor while an
episode's log shows in the finding's place, until you move to a finding again. While the video
switches, the corner mark and Play/Pause reflect how playback will resume, and the clock keeps its
last time until the new position is ready. While the video follows, the status line keeps the message
of the decision or undo that moved it. A move onto a timing finding that has no moment to open opens
nothing, and the status line says nothing of it.
Settings can leave the video where it is instead (below). Return opens and closes a row of several
in both views. The switch keeps the selection, the filter, the Find box's words and the decisions.
An episode the check found nothing in is grayed in the sidebar and says `No findings`. A click on
one shows what its check said, alone under the video; the finding you were on stays grayed in the
list, as the episode has none to go to, and Accept, Reject, Back to Undecided, Edit Wording…, Show
in Video, Copy Subtitle Line and Show Each Episode wait until you move to a finding again, by a
move, a click or Undo, and so does Play/Pause while no video is open, as it would open that finding;
with a video open, it plays and pauses it, and the finding the video was opened for comes back
selected in the log's place; the log stays when the list does not show that finding (a filter can
hide it), and while an edit is open, which a move would end. Reject and Accept under the video, and
Accept, Reject, Edit Wording… and Back to Undecided in the Finding menu and by A, R, E and X, wait
too while no finding shows, as under a filter with no rows. View ▸ Episodes Without Findings Last
lists those episodes after the rest, while N and P still go to the next and previous episode in
review's order. File ▸ Settings… (Ctrl+, or ⌘, on macOS) opens a window of its own that chooses the
window's colors, the default or a palette for deuteranomaly/deuteranopia, protanomaly/protanopia,
tritanomaly/tritanopia, or little or no color vision, with a sample; the size of the text of the
window, the findings list and the details panel, each the platform's until set; and, under Video,
what switching rows does: Switches the video, as above, until set, or Leaves it; double-click a row
to show it there. With the video left where it is, a move never switches it, and Play/Pause while
the video is paused on another row's moment opens the selected row's moment and plays it, but while
it plays only pauses it. Each choice applies at once, Esc or Ctrl+W (⌘W on macOS) closes Settings,
and while Settings is open no key of the main window's reaches review. The menus hold the rest and
show their keys as this paragraph writes the window's: a letter alone is that key without Shift, and
Shift is written out, so the menu's O is the terminal's `o`, and its Shift+O (⇧O on macOS) is the
terminal's `O`. A, R and X accept, reject and put back to undecided, E edits the wording, C checks
the episode again, Shift+A and Shift+D (⇧A and ⇧D on macOS) apply and preview fixes, N and P go to
the next and previous episode, V switches between a check and its folders, O (Show in Video) opens
the selected finding in the video pane as the terminal's `o` does in mpv, playing on if the pane
plays and paused if not, and Shift+O (Close Video) closes the video, leaving the pane black and
review open; Space does what Play/Pause does (below), Left and Right (← and → on macOS) seek 5 s,
`,` and `.` 1 s, and `[` and `]` step a frame; Ctrl+O opens a review picker, Ctrl+Z undoes, Ctrl+1
and Ctrl+2 choose List and One by One, and Ctrl+W and Ctrl+Q quit (⌘O, ⌘Z, ⌘1, ⌘2, ⌘W and ⌘Q on
macOS), but Ctrl+W typed in the popped-out video (below) puts the video back. No menu shows the
others: J and K (or Down and Up) move, Home or G goes to the first finding, End or Shift+G to the
last, PgUp and PgDn move by the rows the list shows at once (the terminal's page is 10), F steps
through the filters, U undoes and Q quits; none of these acts while a text field has the keys. On
macOS, under a keyboard layout whose letters are not Latin (Russian, Greek, Hebrew, Arabic), each of
the window's letter keys, with Shift or without, and `,`, `.`, `[` and `]`, is the key at its place
on a US keyboard, except that a key which types an ASCII mark without Shift is that mark: Q's in
Greek and Hebrew, where ⌘Q quits, and `[` and `]` in Hebrew, which has them the other way round. No
key in the window does what the terminal's Tab does. Help ▸ Keyboard Shortcuts (?) shows a reference
of the window's keys, and Help ▸ LLM Costs shows what the open review's LLM calls used and cost.
Accept, Reject, Back to Undecided, Undo and Close Video leave the status line's message until their
own takes its place, saying what they did or why not (`Not saved: …`). On macOS, A, R, X and U act
once however long the key is held, where the keys that move repeat. A view shows its rows at
once: the details panel's word on an episode's file (`This episode's file is missing`, or
`This episode changed since it was checked`) comes once that file's check answers, so a share
that is slow or does not answer holds up no row. Another view, by V
or a review in the sidebar, takes the place of the one shown once it has been read
(`Opening the view…`), and until then the view shown stays and works. Show in Video (O) checks its
file each time, so a file that has come back opens, and the word on it comes up to date. From the
press, while Show in Video waits for that check and then for mpv to open the file, a busy animation
shows over the video once the wait has lasted 500 ms; it goes once the video shows, or once Close
Video (Shift+O) has closed the video. A check that has not answered in 3 s says so on the status
line (`E05: the share isn't answering, still waiting`), and the wait and the animation go on; Close
Video ends them (`Stopped waiting for E05`, or `Video closed` when a video was open or opening), and
nothing opens when the check answers, as nothing does for any press but the newest. Space, pressed
while Show in Video is still opening a video, decides whether the video lands playing or paused, and
a second Space undoes the first; pressed while the check waits and no video is open, it adds
`, will play` to the status line (`Opening E05 at 0:02:45.060, will play`). While a video plays, a
drag of a column or of the window's edge stays smooth. A column drag stretches the video's frame
until the drag ends, when mpv draws it again at its new size. The window keeps its size and the
popped-out video's, their places on X11 and macOS (Wayland lets no window place itself), its view,
its columns' widths in List and the list's in One by One, the episodes' order and its settings for
the next run, in `$XDG_CONFIG_HOME/subcheck/subcheck-qt.conf` on Linux when
`XDG_CONFIG_HOME` is an absolute path (otherwise `~/.config/subcheck/subcheck-qt.conf`), and in
the app's preferences (`com.daveyhughes.subcheck`) on macOS. `Subcheck.app` opened from the Finder
takes `XDG_STATE_HOME`, `XDG_CONFIG_HOME`, and `SUBCHECK_*` from the login shell, as
[The macOS app](#the-macos-app) says. At the end it prints the counts as
the terminal does, but names a view of paths as its window's title does: by the first path's last
part, and `+N` for the others. It exits with 1 after an error, or when review has not ended 10 s
after quitting, and with 0 otherwise. The 10 s gives one decision's write time to wait out another
process's lock on the store, which the store waits up to 5 s for. It is not enough for several
writes queued behind a lock held longer, or for an open that waits on the lock more than once: the
window then closes review, which can lose a decision not yet written. Quitting waits on no file's
check: the window closes and prints the counts at once, even while a check, or mpv's open of a file,
waits on a share that does not answer. While mpv's open waits on such a share, the process ends
about 2 s after the quit without waiting for mpv, with the window's settings kept as any quit keeps
them. On a FUSE share (sshfs, rclone) the process ends only once the share answers, whatever waits
on it, as no program can end a request a FUSE share has taken; the window is gone all the same.

Each row of the findings is drawn in one of three styles, which View ▸ Rows (Compact, Two Lines,
Rich) or the Rows button in the list's heading chooses, and which the window keeps for the next run.
Compact is one line: the state's glyph, where the finding is, in short, and its change. Two Lines is
the badge naming what found it, where it is and its decision on the first line, and on the second
its line with the change marked, or for a timing row whose members the filter shows differ in their
fixes, those fixes, counted. Rich adds a third line, why it was found, and at the row's left a dark
tile with the line drawn on it as the video would show it. A row whose episode is being checked
shows `Checking…`, and after Preview Fixes or Apply Fixes each touched row shows its outcome (`Would
apply`, `Applied`, `Already applied`, `By hand`, `Not found`, `Failed`, `Would be by hand`, `Would
not be found`, `Would fail`, or counted marks when a row of several differs) in all three row
styles. A line too long for its row is cut short with an ellipsis. A change of style, or of view,
keeps the selected row in view. A row of several opens into its members, and closes again, by the
triangle at its left (▸ closed, ▾ open), by Enter, or by Finding ▸ Show Each Episode, which is
checked while the row is open; a double-click on a row opens it in the video. A right-click on a
row, or on the finding in the details panel, selects it first and then offers Accept, Reject, Edit
Wording…, Back to Undecided, Show in Video, Show Each Episode, Copy Subtitle Line, Show File in
Folder and Check Episode Again…; Show File in Folder asks the file manager to select the file, which
it does in Finder and in a Linux file manager that answers on the session bus (Plasma's does), and
otherwise opens the file's folder. Right-clicking an episode in the sidebar's Episodes list also
offers Check Episode Again….

Finding ▸ Keep the line break… (L) previews an ASS layout for one wording finding. Expand a group
and select one file's finding first. The dialog shows the original and proposed subtitle rows and
how many events and tracks the layout covers. Use this layout accepts that finding with the
proposed layout; Esc or Cancel leaves the decision as it was. Undo can reverse the acceptance.
Fixes can be previewed and applied directly from the window (below) as well as through the CLI.

File ▸ Check Episode Again… (C), or right-click Check Episode Again… on a finding row, in the
details panel or on a sidebar episode, opens the Check Episode Again confirmation sheet naming the
episode and LLM backend, noting that it calls the language model and that you can keep reviewing
while it runs, with Cancel focused by default and Check Again to start; it waits while an edit is
open or an apply or preview job is running. File ▸ Apply Fixes… (Shift+A, ⇧A on macOS) opens the
Apply Fixes confirmation sheet showing how many accepted fixes and episodes will be touched (and how
many are already in their files), noting that `.orig` backups are kept beside modified files and
that you can keep reviewing while it runs, with Cancel focused by default, Preview Only to run a
dry-run preview without changing any file, and Apply Fixes to write the changes; File ▸ Preview
Fixes (Shift+D, ⇧D on macOS) starts that dry-run preview directly. Both wait when no finding is
accepted, while an edit is open, or while another job is running. While a check, apply or preview
job is running, the footer beside the status line shows a progress bar and a Cancel Job button;
clicking Cancel Job or choosing File ▸ Cancel Job stops the job without closing the window
(changing to `Canceling…` until it ends, and keeping any answered files or swapped episodes).
File ▸ Open Review… (Ctrl+O, ⌘O on macOS) opens a review picker listing the store's reviews with
the open one pre-selected, and waits while an edit is open or a job is running. Quitting (Ctrl+Q,
Ctrl+W, Q or closing the window) while a check, apply or preview job is running opens the Stop and
Quit confirmation sheet, which updates live with the job's progress and states what is kept or left
untouched, with Keep Working focused by default and Stop and Quit to end; Esc or the cancel button
dismisses any confirmation sheet without running its action.

Edit Wording… (E, the Finding menu or the right-click menu), or a click on the `+ With the fix`
block, which shows a text cursor under the pointer while it can be reworded, turns its line into a
field holding the wording, its cursor at the character nearest the click (at the end otherwise); a
click does nothing on a timing fix. While the edit is open, the row under the video holds Cancel and
Accept in Reject's and Accept's places, against Undo, which does not move, and nothing below the
line moves; a double-click on Reject, Accept, Undo, Cancel or the edit's Accept counts as one click.
Return or the edit's Accept saves the wording typed and accepts the finding, the field keeping the
words typed until the save is done; should the save fail, the field stays open with them and the
status line says why (`Not saved: …`); Esc or Cancel ends the edit and decides nothing; an empty
wording is refused. While the field has the keys it takes the letters, Space, Return, Enter, Up,
Down, PgUp, PgDn, Home, End, Esc and Ctrl+Z, which undoes the typing, never a decision. A click on
the video or its control bar, in the window or popped out, leaves the keys with the field, and so
does View ▸ Pop Out Video. Moving to another finding ends the edit, deciding nothing and dropping
the wording typed. While an edit is open Accept, Reject, Back to Undecided, Edit Wording… and Undo
wait; the edit's Accept and Cancel end it. Edit Wording… waits too while a check, or an apply of
another folder, is being prepared: the view it brings takes this one's place, and would end the edit
and drop its wording. Edit ▸ Copy Subtitle Line (Ctrl+C, ⌘C on macOS) copies
the selected finding's line as the subtitles have it now, and waits for a timing row, which has no
line of its own. The Find box at the toolbar's right finds a row: Return in it selects the next row,
among the rows the list shows, whose line, wording, episode, as the row names it, or reason holds
the words typed, Shift+Return the previous one, going round past the last row to the first; with
none, the box says `No match`. Its ‹ and › buttons do the same. Edit ▸ Find… (Ctrl+F, ⌘F on macOS)
gives the box the keys with its words selected; Esc gives them back to the window, keeping the
words, and so does a press of the pointer anywhere in the window outside the box while no menu is
open; a press that closes an open menu leaves the keys where that menu gives them back. The box is
grayed while an edit is open. In the sidebar, the reviews' list scrolls to the open review and the
episodes' list keeps the marked episode in view, when the mark moves and when a new list comes in.

The video's control bar holds Play/Pause, which shows what a click does (the triangle and the word
Play while the video is paused, two bars and the word Pause while it plays, and while a video is
still opening, what a click does to how it lands: Pause while it will land playing, Play while it
will land paused) and plays or pauses the video at a click, as Space does; with no video open, it
opens the selected finding's moment as Show in Video opens it and plays it, and with the video left
where it is (Settings), Play on a video paused on another row's moment opens the selected row's
moment and plays it; the time the video is at, to the millisecond (`0:02:45.060`), or dimmed dashes
in its room while there is none, with no video open or while one opens; −5 s and +5 s, which seek
5 s as Left and Right do; ‹ Frame and Frame ›, which step a frame as `[` and `]` do; and Pop Out.
While the video is in the window, the bar is in the row under it: on one line with Reject, Accept
and Undo, set apart from them by a gap, wherever the details panel is wide enough for that line with
the wider of the two pairs, Reject and Accept or the edit's Cancel and Accept, in it, so that an
edit never changes the row's lines, and above them elsewhere. The bar is in the window's size of
text. Where it has too little room for one line of its own, above Reject, Accept and Undo or in the
popped-out video's window, it wraps between its groups, Play/Pause and the time, the four seeks, and
Pop Out, never inside one; the details panel is never narrower than the widest group, nor than Undo
and the wider pair, nor than One by One's row under the line, so at a large size of the window's
text the window's least width grows; it is the same in both views. Its least height grows with the
text too: under the video, at the details panel's least width, the window keeps room for the row
with the bar and Reject, Accept and Undo and for the finding down to the first line of its subtitle
as it is now, larger in One by One, and while the video is out, for the row without the bar and that
much of the finding alone. While the video is black and the busy animation is not showing, a line at
its foot says `Show in Video, or press O`. View ▸ Pop Out Video, or the bar's Pop Out, takes the
video out of the details panel into a window of its own, above the main window and tied to it, where
the main window's keys work too. While the video is out, the bar is under it in that window, and the
main window's row holds Reject, Accept and Undo alone, at the top of the details panel. The video
plays on as it goes out and comes back, and a video still opening opens where it has gone. Pop In,
which the bar shows there in Pop Out's place, that window's close button, or Ctrl+W (⌘W on macOS)
typed in it puts the video back, and so does View ▸ Pop Out Video, which is checked while the video
is out. The popped-out video's title names its episode (`E03 · subcheck`), or is `subcheck` while it
shows none. It opens at 960×540 the first time, in the middle of the main window's screen, and after
that at the size it was left, and where it was left; on Wayland, which lets no window place itself,
the compositor places it each time.

On Linux, the video pane is mpv inside the Qt window through MpvQt; it reads its options from
`$XDG_CONFIG_HOME/mpvqt/mpvqt.conf` (by default `~/.config/mpvqt/mpvqt.conf`), not from
`~/.config/mpv/mpv.conf` as the terminal's mpv does, so subtitle styling set there does not reach
it; a line `include=~/.config/mpv/mpv.conf` in `mpvqt.conf` brings it in. On macOS, the native
app (`gui/macos/`) embeds minimal patched `libmpv` directly onto a Metal layer (`vo=gpu-next`,
`gpu-api=vulkan`, `gpu-context=macvk` via MoltenVK) and reads `mpv.conf` from
`~/Library/Application Support/subcheck/mpv/` (or `$SUBCHECK_MPV_CONFIG_DIR`). Both set
`video-timing-offset` to 0 over any value set there, so that each keeps its own frame rate while a
video plays. The macOS app writes `libmpv`'s warnings and errors to stderr, each after
`subcheck-macos: mpv:`, and why `libmpv` could not start when it could not: run from a terminal
(`Subcheck.app/Contents/MacOS/subcheck-macos`), it says there why a video does not show. To build
and run the Linux Qt app, with the same tools; `-DBUILD_TESTING=OFF` leaves out its tests, and with
them the need for Qt Test, Xvfb and xdotool (without it, configuring adds the tests that use them):

```sh
cmake -S gui/qt -B ~/.cache/subcheck-qt-build -G Ninja -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=OFF
cmake --build ~/.cache/subcheck-qt-build --target subcheck-qt
~/.cache/subcheck-qt-build/subcheck-qt
```

A configure that names no build type gets Release.
`cmake --install ~/.cache/subcheck-qt-build --prefix ~/.local` copies `subcheck-qt` to
`~/.local/bin`, and a desktop entry and an icon under `~/.local/share`, so that the desktop's
launcher lists the app and shows its icon for the app's windows. The entry runs `subcheck-qt` by
name, so `~/.local/bin` must be on the desktop session's `PATH`, not only a shell's: without it
GNOME leaves the app out of its launcher, and other desktops may list it but fail to start it.

Pass `-DSUBCHECK_ASR_GPU=vulkan` (or `cuda`) when configuring to build `subcheck-qt` with
GPU-accelerated `whisper.cpp` (default `OFF`). A compiler warning in the app's C++ does not stop
this build; with `-DSUBCHECK_WERROR=ON`, which `dev/check-gui.sh` and CI pass, it does.

On macOS, `gui/macos/scripts/build-libmpv.sh` builds minimal `libmpv` `v0.42.0` (commit-pinned and
patched with `gui/macos/patches/mpv-macvk-wid.patch` so `wid` binds a `CAMetalLayer`) into
`~/.cache/subcheck-libmpv`, `gui/macos/scripts/build-ffi.sh` builds `subcheck-ffi` and generates the
Swift UniFFI bindings under `gui/macos/Core/Generated/`, and `xcodegen` generates
`gui/macos/Subcheck.xcodeproj`:

```sh
brew install ffmpeg libass libplacebo vulkan-loader molten-vk meson ninja pkgconf xcodegen
gui/macos/scripts/build-libmpv.sh
gui/macos/scripts/build-ffi.sh release
GGML_NATIVE=OFF cargo build --locked --release -p subcheck
xcodegen generate --spec gui/macos/project.yml
xcodebuild build -project gui/macos/Subcheck.xcodeproj -scheme Subcheck -configuration Release
gui/macos/build/Release/Subcheck.app/Contents/MacOS/subcheck-macos
```

After upgrading Homebrew dependencies or if a development build stops playing video, rerun
`gui/macos/scripts/build-libmpv.sh` before launching the app. The script compares installed
Homebrew versions and checks that macOS can resolve the cached library's symbols before reusing it.

Set `SUBCHECK_ASR_GPU=metal` for `build-ffi.sh` and `finish-bundle.sh` (and pass
`--features asr-metal` to `cargo build`) to enable Metal-accelerated `whisper.cpp` (default `OFF`).
`build-ffi.sh` builds `whisper.cpp` for any Apple Silicon Mac rather than for this one's CPU, as
the app is made to be passed on, and `GGML_NATIVE=OFF` does the same for the CLI
([Install](#install)); a comment in the script says how. It stops when `CARGO_TARGET_DIR` names
another directory than the checkout's `target/`, where Xcode links the library from: unset the
variable for these commands.

The last command runs `gui/macos/build/Release/Subcheck.app` directly against the local `libmpv`
cache and Homebrew libraries. `gui/macos/scripts/finish-bundle.sh` turns a copy of it into a
self-contained [macOS app](#the-macos-app) with the CLI, `libmpv`, transitive Homebrew dylibs,
MoltenVK, and licenses inside, and `gui/macos/scripts/check-bundle.sh` verifies that app:

```sh
rm -rf ~/.cache/subcheck-macos-app
mkdir -p ~/.cache/subcheck-macos-app
ditto gui/macos/build/Release/Subcheck.app ~/.cache/subcheck-macos-app/Subcheck.app
gui/macos/scripts/finish-bundle.sh ~/.cache/subcheck-macos-app/Subcheck.app \
  target/release/subcheck ~/.cache/subcheck-libmpv "$(brew --prefix)" "$PWD"
gui/macos/scripts/check-bundle.sh ~/.cache/subcheck-macos-app/Subcheck.app
```

`finish-bundle.sh` installs the CLI beside `subcheck-macos`, copies `libmpv`, transitive Homebrew
dylibs, `libMoltenVK.dylib`, and a bundle-relative `MoltenVK_icd.json` into the app, strips
external rpaths, generates `Contents/Resources/licenses/`, stamps `LSMinimumSystemVersion` and the
version from `Cargo.toml`, and signs it ad hoc. `check-bundle.sh`'s header says what each of its
checks proves. Its `starts` check opens the window, which a session over ssh cannot; there, name
the others:

```sh
gui/macos/scripts/check-bundle.sh ~/.cache/subcheck-macos-app/Subcheck.app self-contained signed cli licenses
```

CI also checks `Cargo.lock` and `web/Cargo.lock` against the [RustSec](https://rustsec.org)
advisory database, in a workflow of its own, `.forgejo/workflows/advisories.yml`: weekly, after each
merge to main, and on a pull request that changes one of the files the workflow lists. A new advisory can turn it red
with nothing changed here, so no merge waits on it. To run it locally, install
[cargo-deny](https://github.com/EmbarkStudios/cargo-deny) and run
`cargo deny --locked check advisories`, which reads `deny.toml`, and the same with
`--manifest-path web/Cargo.toml`, which reads `web/deny.toml`. How to accept a finding is in the
workflow's header, the one place that describes it.

A pull request is merged as one squash commit, whose subject is the PR's title and ` (#N)`, and
whose body is its description, wrapped at 72 columns by the forge's `wrap-commit.js`. The subject
is never wrapped or shortened, so:

- **A PR title is at most 65 characters** (64 from PR #1000): the subject must fit in 72 columns,
  and ` (#NNN)` takes the other 7. A longer title cannot be fixed at merge time.
- **A PR description is ordinary Markdown, one line per paragraph, never wrapped by hand.**
  Forgejo shows a single newline in a description as a line break, so a description wrapped by
  hand reads badly on the PR page; the wrapper wraps it when the commit is written.

`forge-merge <N>` shows the commit message it will write and asks before merging; `--dry-run` stops
after showing it and `--yes` skips the question. The web squash merge form has a **Wrap to 72**
button, which wraps the message in place and must be pressed before merging.

Two workflows of their own guard the message, both running `dev/forge-commit-message.mjs`, whose
tests CI's `scripts` job runs and `dev/check-all.sh` runs when node is installed:

- `.forgejo/workflows/pr-title.yml` runs when a PR is opened, edited, reopened or pushed to, and
  fails when the title and ` (#N)` come to more than 72 columns.
- `.forgejo/workflows/merge-message.yml` runs after every push to main, rebuilds each new commit's
  message from its PR with the wrapper, and fails on a difference or on a commit without `(#N)`. It
  cannot block a merge, so a red mark on main is the signal; it skips forced pushes, and fails as
  a check that could not run in a shallow clone, where an ordinary push can look forced.

This repository's history before 2026-11-02 was in
[daveyutils](https://github.com/Davey-Hughes/daveyutils): a `(daveyutils#N)` in a commit message is
that repository's pull request N.

### The macOS app

`Subcheck.app` is the native Swift/AppKit window (`subcheck-macos`), the CLI (`subcheck`), minimal
patched `libmpv` (`v0.42.0` + `mpv-macvk-wid.patch`), and MoltenVK inside it, so that a Mac needs
nothing from Homebrew to run it. It is for Apple Silicon and macOS 26.0 or later: its libraries were
built for the macOS of the CI runner that made it, and its `Info.plist`'s `LSMinimumSystemVersion`
names the newest macOS any file in it was built for, so that an older Mac refuses it in the Finder
rather than failing as it loads.

GitHub's CI job `gui-macos (Release)` makes the app on every push, checks it with `check-bundle.sh`
(above) and keeps it 14 days, as the artifact `Subcheck-macos-arm64`. With
[gh](https://cli.github.com) logged in to GitHub, which a download of an artifact needs, these take
the app of the newest push to main whose run passed, and unpack it in the current directory
(`--event push` leaves out a pull request from a fork's own `main`, which GitHub lists under the
same branch name):

```sh
run=$(gh run list --repo Davey-Hughes/subcheck --workflow ci.yml --branch main --event push --status success --limit 1 --json databaseId --jq '.[0].databaseId')
gh run download "$run" --repo Davey-Hughes/subcheck --name Subcheck-macos-arm64
ditto -x -k Subcheck-macos-arm64.zip .
```

The download is `Subcheck-macos-arm64.zip`, a zip made by `ditto`, which keeps the symbolic links
inside the app's frameworks; `ditto -x -k` or a double-click in the Finder opens it into
`Subcheck.app`, which can then go where you keep apps, such as /Applications. gh marks nothing it
downloads as quarantined, so the app opens at once. A browser, signed in to GitHub, downloads the
same artifact from the run's page, as a zip that holds `Subcheck-macos-arm64.zip`, and marks it as
quarantined: macOS then refuses to open the app the first time, as Apple has not notarized it, and
System Settings ▸ Privacy & Security offers Open Anyway for it after that refusal. Or clear the mark
before the first open, with `xattr -dr com.apple.quarantine Subcheck.app`. Right-click ▸ Open does
not get past the refusal.

The app is signed ad hoc, not with a Developer ID. macOS knows an app signed ad hoc by its contents
alone, so each build is a new app to its privacy prompts: the question it asks before an app reads
the Desktop, Documents or Downloads folder, or a network or removable volume, comes again with each
new build. The login shell the window runs as it starts (below) counts as the app: a startup file
that reads one of those places brings the question up as the app opens, and a question left
unanswered for 5 s ends the shell's read.

The CLI is `Subcheck.app/Contents/MacOS/subcheck`. A link to it from a directory on your PATH makes
it the `subcheck` command, and a new copy of the app in the same place updates the command:

```sh
ln -s /Applications/Subcheck.app/Contents/MacOS/subcheck ~/.local/bin/subcheck   # any directory on your PATH
```

Inside the app are the window, `Contents/MacOS/subcheck-macos`, and the CLI, both GPL-3.0-or-later;
minimal `libmpv` (`v0.42.0`, built from source with `gui/macos/patches/mpv-macvk-wid.patch`),
`GPL-2.0-or-later AND LGPL-2.1-or-later`; `libMoltenVK.dylib`, `Apache-2.0`, with its bundle-relative
Vulkan ICD manifest under `Contents/Resources/vulkan/icd.d/`; and the transitive Homebrew libraries
`libmpv` links, `ffmpeg` among them, which makes `ffmpeg` `GPL-3.0-or-later`. `subcheck` being
`GPL-3.0-or-later`, the app may carry GPL and LGPL libraries. `Contents/Resources/licenses/` holds
what passing them on asks for:

- `manifest.tsv`, a line for each library in the app: its file, the project and version it is from,
  its license, where that version's source is (for `mpv`, the pinned tag, commit SHA, and patch
  SHA-256), and the Homebrew formula that built it (`mpv`, which is built from source, has none);
- a directory for each of those projects, with its license files (and `mpv/mpv-macvk-wid.patch`);
- `formulae/`, each of those formulae as Homebrew installed it, which says how the library was built
  from that source;
- `subcheck/LICENSE`;
- `rust-crates.txt`, each Rust crate the window and the CLI are built from but subcheck's own, with
  its version, license and repository and the license files it ships, those of source it carries
  from another project among them: whisper.cpp's and ggml's MIT notice is under `whisper-rs-sys`.

The app does not carry the programs subcheck runs, which it finds on `PATH` ([Install](#install)):
mkvtoolnix for `apply` and the terminal's `A`, the `mpv` program for the terminal's `o` (the window
plays video with the libmpv inside the app), ffmpeg for `audio` and `retime`, and the LLM's command or server for
`scan` and the terminal's `c`.

An app the Finder, the Dock or `open` starts gets the environment macOS gives apps, which has none
of what your shell's startup files set: no Homebrew directories on `PATH`, and no `XDG_*` or
`SUBCHECK_*` variables. So as it starts, the window runs your login shell once, as `$SHELL -l -i -c`
(`/bin/zsh` when `SHELL` is not an absolute path), and takes every variable the shell prints but
those of the shell and the terminal (`PWD`, `SHLVL`, `TERM`, `SSH_CONNECTION`, `TMUX` and the
like; `SSH_AUTH_SOCK` is kept) and those that would load another copy of a library the app
carries, or plugins and modules built for another copy (`DYLD_*`, `QT_PLUGIN_PATH`,
`QML2_IMPORT_PATH` and the like). Those of a Vulkan driver or layer, `JAVA_HOME` and `LIBAACS_PATH`
are kept, as a terminal launch keeps them, and `subcheck-macos` then points `VK_DRIVER_FILES` and
`VK_ICD_FILENAMES` at its bundled `MoltenVK_icd.json` so stale shell ICD settings cannot break
video playback. It then finds the store and its settings where subcheck
does in a terminal. The shell has 5 s to print its environment and is
stopped if it has not, so a startup file that hangs holds the window back that long and no more.
A login shell that ends without printing it, as one that does not take that command does at once
(nushell has no `&&`, and tcsh takes `-l` only as its one flag), is read around: the window reads
`/bin/zsh`'s environment the same way in what is left of the 5 s. That finds what zsh's startup
files set, Homebrew's `PATH` if they have it, and not what only your own shell's files set.
When the read fails, the window goes on with macOS's environment, and should it then end in its
error dialog (`no runs yet`, say), the dialog says why the read failed, or that zsh's environment
was taken instead.
Started from a terminal, as `Subcheck.app/Contents/MacOS/subcheck-macos`, the window keeps the
terminal's environment and runs no shell.

## Review

<picture>
  <source media="(prefers-color-scheme: light)" srcset="https://daveyhughes.com/readme/subcheck/terminal-light.webp">
  <img alt="The review screen in a terminal on Monty Python's Life of Brian: the run's fixes listed on the left, and on the right the selected one, bented to bent, with why and the lines around it" src="https://daveyhughes.com/readme/subcheck/terminal-dark.webp">
</picture>

`subcheck scan` opens this screen on the scan it starts, when stdout and stderr are a terminal
(`--no-tui` keeps the log). Started in the background (`subcheck scan … &`), it waits to be brought
to the foreground before it does anything; with `--no-tui` it scans there. Each file's findings join
the list when the file is done, the selection staying on its row as rows come in above it. A typo
that joins a row whose findings are all decided alike takes that decision, your wording too, and the
status line says so; `u` takes it back. A timing finding that joins a row stays pending: each
episode's fix can differ.

`subcheck review` draws the screen on stdout, which has to be a terminal: sent to a file or a pipe
(`subcheck review > out.txt`), it stops before the screen and says that `subcheck list` prints the
findings. A run with no findings opens no screen, and says so either way.

`Tab` shows the files instead: each with where the scan is with it (`queued`, `reading`, `LLM 2/3`,
`✓ 412 lines · 3 findings`, `✓ timing only · 1 finding`, `✗ FAILED: …`), and in the detail pane
what the scan said of it. `⏎` on a file goes to its first finding, and `u` undoes there as it does
in the list. `c` checks the file again, as `subcheck scan --run <run> --force <file>` does: into
the run you are reviewing, or in a view of files and folders, the newest run that named it, with
that run's LLM and languages. A run that came by import with a command for its LLM is refused
([Moving records](#moving-records)). It asks first, since it spends money, and while a scan runs it waits
for that to end. After `y`, when no scan runs, the status line says `checking E04 again…` until the
scan's line takes its place: `starting scan…` until the file is queued. While the scan runs, the
list's title and the status line say how far it is, and while it waits on something before its LLM
can answer, such as a key command, the status line says on what ([LLM settings](#llm-settings));
once it ends, the status line gives its summary.
What the scan warns of as it starts (a folder it cannot read, a server that did not say its context
size) stays on the terminal above the screen, and the first of it is on the status line as the
screen opens. Files the scan skips as unchanged are in the list from the start.

When a scan checks a file again, its earlier findings stay in the list until the new ones are saved,
and you can decide them meanwhile: a decision carries over to each finding that comes back as the
same fix ([Where findings are kept](#where-findings-are-kept)). While it is checked, the file's name
spins in the list, and the detail pane says where the check is (`checking again: LLM 1/3`). If the
check fails, the findings stay. A decision on a finding that another subcheck checked again since
the screen opened goes to each finding that came back in its place, and the status line says so;
when none came back, nothing is written, and the status line says that too.

`q` while the scan runs asks first, then stops it: the run keeps every file that was done, and the
terminal gets the command that finishes it (`subcheck scan --run <run> <paths>`; after a `c`,
`subcheck scan --run <run> --force <files>`).
Files `c` queued for after the scan are left unchecked: the question counts them, and the terminal
gets the command that checks them (`Not checked again: subcheck scan --run <run> --force <files>`).
A check a window started leaves no run when it stops with nothing recorded: the command then starts
it again (`Start it again with: subcheck scan … <paths>`), and the one for those files names no run.

A bare `subcheck review` opens on the folders that hold the newest run's files: every file
recorded there, whichever run checked it. The list's top border names what is shown
(`run 2026-10-29T21-30-49`, or `Spy x Family (2023)`), and `v` switches: from a run to its folders,
or from folders to the newest run that named the selected file. The selection, the filter and what
you can undo come along where the other view shows them.

`A` applies the accepted fixes of the view on screen, whatever the filter, as `subcheck apply`
would with the same view: it asks first (`apply 37 fixes in 9 files (30 applied already), keeping
each .orig? y/n`), then remuxes, checks and swaps each file in turn while you go on reviewing. `D`
is a dry run: it asks nothing and writes nothing. Both wait for a scan to end. While they run, the
list's top border and the status line say how far they are, the files view shows each file's
stage (`queued`, `remux`, `✓ swapped · 3 applied · 1 by hand`), and its detail pane what apply
wrote for it; `v` and `c` are refused until apply ends. Each row then says what became of its fix:
`applied` (from the database, so it shows in every later review), `by hand`, `not found` or
`failed` (its file failed) for this session, or after a dry run `would apply`, `already applied`,
`would be by hand`, `would not be found`, `would fail`; a row whose episodes differ counts them
(`applied 5 · by hand 1`), and the detail pane gives a by-hand fix's reason, or why its file failed.
`--karaoke` on `review` or `scan` re-spaces per-letter karaoke as `apply
--karaoke` does. `q` while apply runs asks first; the file it was on is left as it was, and the
terminal gets the command that makes the rest (`subcheck apply <view>`).

Review names a file by its episode (`E05`), read from its file name however that writes it
(`S01E05`, `s01e05`, `EP05`, `1x05`, or a number after a dash with no words right behind it but
`END` or `FINAL`, `Show - 05 (1080p)`, `Show - 05 - Title`, `Show - 12 END [1080p]`); a file of
two episodes by the second when it is written `S01E05E06` (`E06`), by the first when `S01E05-E06`.
When two shows or seasons would share one, every file goes by its file name up to the episode
(`K-On!! - E05`), or that after its folder (`S2/Show - E05`). A file whose name writes no episode
goes by the start of its name. Files still alike, and they alone, go by what differs between them:
two copies of an episode by it and that (`E05 BD`, `E05 WEB`), names with no episode by that alone
(`05`), after their folder where it is needed (`S2/05`). So no two files with findings share a name.

A fix repeated across episodes (an OP lyric, say) is one row; `⏎` expands it into its episodes. A
season's timing findings on one track are one row too, whatever each episode's fix (`−1 frame ×23 ·
partial ×1`): `o` opens one on the frame that shows the error, or with none, its first moved line's
first frame, playing on or paused as mpv was, as a line does. `[` `]` step from there once it is
paused (if mpv plays, Space and then `o` again open it there paused), and `e` does not apply (a
timing fix is accepted or rejected).

Decided rows stay in the list: green when accepted, red when rejected, yellow when a group's
episodes are all decided, differently. A row with anything still pending keeps the terminal's
color (its mark `±` when some episodes are decided). Review opens on the first row with anything
pending, and after `a`, `r`, `e` or `x` moves to the next one below (under the accepted or rejected
filter, to the next row).

| Key | Does |
|---|---|
| `j` `k` ↑ ↓ `g` `G` Home End PgUp PgDn | move |
| `n` `p` | first row of the next or previous file |
| `⏎` | expand a row of several episodes, or collapse it (from the row or one of them); in the files view: the file's first finding the filter shows |
| `a` `r` | accept or reject (a row: the pending episodes the filter shows, or all it shows when none is pending; an episode decided on its own keeps its decision) |
| `x` | clear: back to pending (a row: every episode the filter shows) |
| `e` | reword, then accept |
| `l` | findings: preview **Keep the line break…** for one file's ASS wording finding (expand grouped rows and select a file first); scroll with ↑/↓, `j`/`k`, or the wheel |
| `y`, Esc / `n` | in the line-break preview: **Use this layout** (`y`) or **Cancel** (Esc or `n`) |
| `u` | undo this session's last decision or clear |
| `f` | filter: all, pending, accepted, rejected |
| `Tab` | the files, or back to the findings |
| `v` | a run's folders, or from folders, the newest run that named the selected file (not while a scan or apply runs) |
| `c` | in the files view: check the file again (asks first; while a scan runs, once it ends; refused while apply runs) |
| `A` | apply the accepted fixes of the view (asks first; not while a scan runs) |
| `D` | dry run: what apply would do, writing nothing |
| `o` | open the finding in mpv with its subtitle track: a line on its first frame, a timing finding on the frame that shows the error, or with none, its first moved line's first frame; paused if mpv is paused or has no file open, playing on if it plays, as the status line then says; again on the same row goes back there |
| `O` | close mpv and end any wait of `o`'s for its file's check, and stay in review; the next `o` opens it again |
| `F` | toggle whether the video follows the selection |
| Space | pause or resume mpv; with no video of review's open (as review starts, after `O`, or once mpv's window is closed), open the finding as `o` does and play it (`opening E05 at 0:02:45.060, will play`); with following off and a different row selected, open and play that row if mpv last reported it was paused, or pause the current video if it was playing; pressed while `o` is still opening a video, it decides whether the video lands playing or paused, and a second Space undoes the first; pressed while `o`'s check waits and mpv has no file open, it adds `, will play` to the status line |
| ← → | mpv back or forward 5 s |
| `,` `.` | mpv back or forward 1 s |
| `[` `]` | mpv back or forward one frame (it stays paused) |
| `?` | show review's keys, and what the run's LLM calls cost, in a box over the panes; `q` quits from it, any other key closes it |
| `q` Ctrl+C Ctrl+D | quit, closing the mpv window review started; while a scan or apply runs, ask first, and stop it; Ctrl+C and Ctrl+D do so from the editor too, and from a question as below |

Following starts on in each terminal review. With a video open, it switches to the selected
finding once the selection settles for 250 ms, keeping playback paused or playing as it was.
Following never launches mpv. Turning following off with `F` cancels a scheduled follow and
prevents new ones, but a follow whose file check has started can finish. Turning it back on catches
up to the selected finding if a video is open.

The mouse works too. Click a row to select it, and double-click to open it in mpv. The wheel moves
the selection over the list and scrolls the detail pane. `? help` at the end of the status line, and
the editor's `⏎ accept · Esc cancel` there, are clickable. `e` opens the editor on the status line:
← and → move the cursor, Home and End take it to the start and the end, Backspace takes out the
character before it and Delete the one after, and Ctrl+U all of the wording before it. `⏎` keeps the
editor and its words until the save is done; should it fail they stay, and Esc then shows why
(`not saved: …`). `a`, `r`, `x`, `u`, `O` and `c` leave the status line's message until their own
takes its place. Since review takes the mouse, select text in the terminal with Shift+drag. A
question on the status line (`… y/n`) takes the next key: `y` answers it; Ctrl+C or Ctrl+D quits,
but while a scan or apply runs asks to quit in the question's place, unless it asks that already;
Ctrl+U and the other Ctrl and Alt keys leave it open; and any other key only lets it go. So do a
click on a row, a file or `? help`, and a turn of the wheel over the list; other clicks, and the
wheel over the detail pane, leave it open. While the editor is open, the mouse lets it go only by a
click on `? help`; while the box of keys is open, a click only closes the box.

Whatever `mpv.conf` says (or, for the Linux window, `mpvqt.conf`), a file `o` loads gets, beside its
start, `sub-visibility=yes` and, when the finding names one, its subtitle track, three more options
of its own: `hr-seek=yes`, so that it lands on the frame and not on the keyframe before it, which
makes mpv's own relative seeks in that file exact too; `rebase-start-time=no`, so that mpv's clock
is the file's own, which subcheck's times are on, even for a file whose first cluster is not at 0;
and `pause`, as mpv is to end up, which `reset-on-next-file=pause` would otherwise undo. `o` checks
its file each time, so a file that has come back opens, and its mark in the detail pane
(`file changed since scan` or `file missing`) comes up to date; a file that is not there (whose size
and time cannot be read) is not opened, and nothing is asked of mpv: the terminal says
`file missing: <path>`, and the window `The file is missing: <path>`. A view's rows show at once,
and its files' marks once their checks answer, so a share that is slow or does not answer holds up
no row. A recheck asks whether each of its files exists as it starts (after `c`, then `y`, or, for
one that waited for a scan, once that scan ends), and until such a share answers, the terminal takes
no key, `q` and Ctrl+C included. `v`'s view takes the place of the one shown once it has been read
(`opening the view…`). While that read or `o`'s check waits, a spinner turns at the end of the
status line, and it stays there until mpv has opened the file `o` asked for; a check that has not
answered in 3 s says so (`E05: the share isn't answering, still waiting`), and the wait goes on
until the check answers, when only the newest `o` opens, or until `O` ends it
(`stopped waiting for E05`, or `closed mpv` when mpv was running too). A check that waits does not
make `q` ask first.

## LLM settings

The settings file defines LLMs of your own for `--llm` to pick by name. It is
`~/.config/subcheck/config.toml` (under `$XDG_CONFIG_HOME` when that is set to an absolute path,
`~/Library/Application Support/subcheck/` on macOS), or the absolute path in `SUBCHECK_CONFIG`. No
file is the same as an empty one.

How many typos an LLM finds, and how much of what it flags is a real mistake, depends on the
model. subcheck's prompt was written with claude, and a small local model finds fewer typos and
flags more lines that need no fix. [Measuring a model](#measuring-a-model) compares LLMs on an
invented episode.

```toml
default = "home"

[llm.home]
url = "http://127.0.0.1:8000/v1"
jobs = 4
shared_context = false

[llm.home.request]
temperature = 1.0
top_k = 64
top_p = 0.95

[llm.openrouter]
url = "https://openrouter.ai/api/v1"
model = "google/gemma-4-12b-it"
api_key_cmd = "pass show openrouter | head -n 1"
thinking = "server"

[llm.mine]
command = "my-llm --fast"
output = "openai"
jobs = 4
chunk_lines = 200
```

An entry has a `url` (a server that speaks the OpenAI chat API) or a `command`.

- `url` is the server's address up to and including `/v1`.
- `model` is the model to ask for. Left out, it is the one model the server lists. Either way the
  server must list it. A name without a tag, such as `gemma4`, also matches the `gemma4:latest`
  Ollama lists for a model pulled without one.
- `api_key_env` names an environment variable that holds the key, and `api_key_cmd` is a command
  that prints it; see [Keys](#keys).
- `thinking` is `"off"` (the default), which sends `reasoning_effort: "none"` and
  `chat_template_kwargs.enable_thinking: false`, or `"server"`, which sends neither, for an API that
  refuses them. A 400 or 422 that names one of them ends with that advice: `…; if this API does not
  take the switches that turn thinking off, set thinking = "server" in [llm.<name>]`.
- `request` is a table merged over every request body, last, each key replacing subcheck's. It
  cannot set `model`, `messages` or `stream`. A `max_tokens` or `max_completion_tokens` there is
  the reply's room in place of subcheck's cap ([Fitting the context](#fitting-the-context)).
- `shared_context` says whether the calls in flight share the server's context. `true` (the
  default) fits each chunk to the context divided by `jobs`: llama-server's slots share one cache,
  so two calls that each fill the context fail when they run at once. `false` fits each chunk to the
  whole context, for a server that gives each call all of it, as vLLM and Ollama do.
  `ollama:<model>` gives each call the whole context, as Ollama does; an entry whose `url` is
  Ollama's `/v1` can say `false` to do the same.
- `command` is run through `sh -c`, as `--llm-cmd`'s is: it reads the prompt on stdin and prints
  the reply on stdout. It has no terminal, as a key command has none ([Keys](#keys)): a command
  that asks for a password in the terminal fails at once, so the password must come from an agent
  or a window (`ssh` can ask through `SSH_ASKPASS`).
- `output` is what the command prints: `"text"` (the default) is the reply alone, and reports no
  usage; `"openai"` is an OpenAI chat completion, and reports its tokens; `"claude"` is
  `claude -p --output-format json`, and reports tokens and a price; `"codex"` is
  `codex exec --json`, and reports tokens.
- `jobs` is the calls in flight to this LLM at once (2 when left out).
- `chunk_lines` is the lines sent in each call, for a server at most as many as fit its context.
  Left out, it is as many as fit, at most 400 ([Fitting the context](#fitting-the-context)), or 400
  for a command.
- `timeout_minutes` is how long each call may take, and a model's load, in whole minutes from 1 to
  1440 (10 when left out). A slow model with a long reply can need more. The limit is for each
  request, so a call that fetches its key again ([Keys](#keys)) can take it twice, and the key
  command's 2 minutes between.
- `default` is the LLM `--llm` means when it is left out. It takes anything `--llm` takes, a
  preset as well as an entry.

`subcheck scan --llm mine` runs the entry. `-j`, `--chunk-lines` and `--llm-timeout` beat the
entry's `jobs`, `chunk_lines` and `timeout_minutes`; `--llm-timeout` is also the only way to give
`claude`, `gpt`, `ollama:<model>` or `--llm-cmd` more than 10 minutes. A recheck from the screen
(`c`) uses the entry as the file has it then, not as it was when the run began, and no `-j`,
`--chunk-lines` or `--llm-timeout` the scan was given.

An entry's name is letters, digits, `-` and `_`, and `claude` and `gpt` are taken. A run records
a command entry's name, not its command: after changing what a command runs, rename the entry or
scan with `--force`, or files checked by the old command are skipped as already checked.

subcheck asks `<url>/models` before a scan or a dry run, so a server that is down stops it before
any file is checked. llama-server lists the path given to `-m` unless it was started with
`--alias <name>`.

A scan through a command looks for its program first too: `claude`, `codex` for `gpt`, or the
first word of an entry's `command` or of `--llm-cmd` when that is a plain name or path. A command
with `||`, `;`, `(` or a second line in it may work without its first word, so it is not judged. One
that is not installed stops the scan before any file is read, saying what is missing and what else
`--llm` takes: `claude: cannot find claude on PATH; install it, or use another LLM: gpt,
ollama:<model>, an entry in the settings file, or --llm-cmd`. A dry run calls no LLM, so it prints
its prompts without the program.

A scan names what it waits on before its LLM can answer: `<entry>: waiting for its key command`
while `api_key_cmd` runs, `<entry>: asking <url> what it serves` while the server is asked for its
models, and `loading <model> into Ollama at <address>` while Ollama loads a model ([Fitting the
context](#fitting-the-context)). On the terminal, each is a line on stderr once it has lasted a
second, and the load's as it starts, so a key command and a server that answer at once add nothing;
while the waits of several calls overlap, a line already written is not written again, but for a key
command's. Of several at once, a key command is the one named, since it may be waiting for you, or
else the newest. A recheck names each wait on the status line, after its count once it has one. The
scan the screen shows has its start-up waits as lines on stderr above the screen; only a key command
that a 401 runs again mid-scan ([Keys](#keys)), which holds every call until it ends, and a wait for
a busy server (below) are named on its status line. The Qt, macOS and web apps name every wait at
the top of the window, after how far the scan is.

A call that fails is made once more, and a chunk whose second call fails too fails its file. A
server that is busy or away is given longer: after a 429, a 408, any 5xx but a 504 or a 524, a lost
connection or nothing answering, the call waits and is made again, up to four times, or six after a
429, which outlasts a limit counted by the minute. The wait is up to 2 seconds and doubles each
time, or the server's `Retry-After` when it gives a longer one in seconds; one of more than two
minutes fails the chunk at once. `<llm>: HTTP 503, waiting 4s to ask again` names the wait, and
canceling the scan ends it. Any other 4xx but a 401 ([Keys](#keys)) fails its chunk at the first
call, since the same request would be refused the same way. An address that takes no connection
within 30 seconds counts as nothing answering, whatever `timeout_minutes` is, and so does a host
name that cannot be looked up.

An LLM that keeps failing the same way stops the scan. The summary of what was checked comes as at
any scan's end, then one error, and the exit status is 1: `the LLM looks to be down: 3 chunks in a
row failed with: <the last one's error>; the scan stopped with 16 of its 21 files unread, which the
next scan checks`. The files it had read are recorded as they ended, those that need only the timing
or the ASR check are still checked, and the rest are left as a canceled scan leaves them. What is
counted depends on the failure. One that is waited for (a busy server, a lost connection, nothing
answering), or a 504 or 524, is counted by the chunk: three in a row, each failed after its tries,
or at once for a `Retry-After` over two minutes, stop the scan. One that fails a chunk at once (any
other status, a refused key, a command that cannot be started) can be the answer to one file's
lines, as when a server refuses an episode's text, so it is counted by the file: it takes three
files in a row, each failing that way for lines of its own, and the error then says `3 files in a
row`. However many of one file's chunks are refused, the scan goes on to the next file. An answer
between two failures starts either count again. A server that is only busy (a 429, 503, 504, 524 or
529) is not down while it works: a chunk it turned away does not count once another call was
answered after the chunk was first turned away, and the scan does not stop while a call is under way
that was made before the first of the failures in a row. A reply that cannot be read, a command that
exits with an error and a call out of time are their chunk's own failure, and never stop a scan.

Canceling a scan or a check ends the calls it has under way, without waiting for their answers: a
command is killed with everything it started, and the connection to a server is closed. A server that
looks for that stops generating; one that does not finishes the answer, and a paid one may bill for
it either way.

A run records `<entry>@<model>` for a server, so moving a server to another port checks nothing
again, and serving another model checks every file again. `scan --run` and a recheck refuse a
run whose model the server no longer serves.

A mistake in the file stops `scan` and review's rechecks, with a one-line message naming the file,
then the entry or the line the mistake is in. `list` and `apply` do not read it, and `review` reads
it only to recheck, so all else works with it broken.

### Fitting the context

A call to a server sends as many lines as fit the context the server reports, at most 400. With
`shared_context` (the default), the calls in flight share it, so each call fits the context divided
by `-j` or the entry's `jobs`. The last quarter of that, up to 4096 tokens, is left for the reply,
and by an estimate of its tokens, the prompt takes the rest. Claude's own API, which only
[the web app](#the-web-app) calls, gets 32,000 for the reply, as the model's thinking counts in it.
`--chunk-lines`, or the entry's `chunk_lines`, sets the lines instead: at most as many as fit the
context the server reports, with no limit of 400, and exactly that many when it reports none.
`ollama:<model>` gives each call the whole context, as Ollama does.

That is the most a call sends. A file's lines go in as few calls as that allows, of even size: 401
lines at 400 a call are sent as 201 and 200, not as 400 and a call for the one line left over.

Each reply is capped at that room (`max_tokens`, or `num_predict` for `ollama:<model>`): a reply
that outgrew its room would overflow a cache the calls in flight share, and a model that repeats
itself would run on until the context is full. 4096 tokens is far more than a reply to 400 lines
needs, as it names only the lines with a fix, and a hosted API refuses a call whose reply may take
more than it allows, however large its context. A reply cut off at the cap is taken as one cut off
at the server's own limit (below), and a chunk that fails for it names the cap and what sets it. An
entry's `request` can set its own `max_tokens`, or `max_completion_tokens`, the name OpenAI's
newer models take, as for a model whose thinking needs more room; subcheck then sends no cap of its
own beside it. That is then the reply's room (the larger, if it sets both), at any size up to all
of a call's share, and the prompt is fitted to what is left. A cap that leaves the prompt no room
for a line, as `max_tokens = 8192` does in a call's 8192 tokens, sends each line in a call of its
own, and the scan warns once as it starts (a recheck on the status line), naming the cap and the
share.

The size comes from the server's list of models: `meta.n_ctx` (llama-server), `max_model_len` (vLLM)
or `context_length` (OpenRouter). Ollama's list has none, so when a list gives no size, subcheck
asks Ollama's `/api/ps`, for `ollama:<model>` and for an entry whose `url` is plain `http://` and
ends in `/v1`, as Ollama's is on this machine or a LAN. An `https://` entry, a hosted API, is not
asked, and with no size in its list, it gets the warning below. `/api/ps` gives the context of a
model once it is loaded, so a scan with a file for the LLM has Ollama load the model first, saying
`loading <model> into Ollama at <address>` while it waits; a scan with nothing for the LLM loads
nothing. `OLLAMA_CONTEXT_LENGTH` sets the context Ollama's server loads a model with by default,
and a larger one means fewer calls.

A server that says no size gets chunks of 400 lines and no cap on its replies, and the scan warns
once, as it starts, here for an entry `lan` with the default 2 jobs:

```
warning: lan did not say its context size; set chunk_lines if it holds under 38k tokens
```

38k is the context that holds a 400-line chunk for each of the 2 calls in flight; with
`shared_context = false` it would be 19k, one chunk's. A recheck (`c`) gives the warning on the
status line. For `ollama:<model>` it names `--chunk-lines`.

A chunk can be too big anyway. It is halved when the server refuses it for the context, as
llama-server does with `500 Context size has been exceeded.` when the calls in flight outgrow the
cache they share, or when its prompt took 95% of a call's share of the context or more, and more
than the room left for the prompt, so the server may have cut it. Each half goes in turn, halved
again the same way. A reply cut off at its cap or the server's length limit halves its chunk once.
A single line the server refuses twice fails its chunk, as does a half that fails.

`ollama:<model>` calls Ollama's own API (`/api/chat`), which refuses a prompt too big for the
context, so its chunk is halved. An entry whose `url` is Ollama's `/v1` goes through Ollama's
OpenAI API, which cuts such a prompt to fit without saying so and answers for what is left; fitting
the chunks to the context guards against that, and a prompt it cut comes to 95% of a call's share
of the context or more, so its chunk is halved too.

`scan --dry-run` prints each chunk as the scan would send it. It asks the server for its models and
its context but loads no model, so for an Ollama model not loaded yet its chunks are 400 lines, or
the lines `--chunk-lines` or `chunk_lines` sets, which a scan cuts to what fits once the model is
loaded, and it says so:

```
dry run: ollama:gemma4's model is not loaded, so these chunks are 400 lines; a scan loads it and fits them to its context
```

### Keys

A key is never in the file: `api_key` is refused. `api_key_env` names a variable. `api_key_cmd`
runs through `sh -c` with no terminal, within 2 minutes, and prints the key alone on one line. The
key is kept while the server takes it, so a passphrase is usually asked once a session. When a
server answers 401 to a key that had worked (a call got an answer with it since the command
printed it), as an hour-long token does when it runs out mid-scan, subcheck runs the command
again, once: a new key carries the scan on, and the same key again stops its calls, each remaining
file failing with the server's refusal. A key that never worked is not fetched again, and neither
is a variable's. A 403 fails its call alone, since a server can refuse one request that way; the
next scan or recheck runs the command again, as after any refusal.

A prompt in the terminal is not supported. The command's stdin is empty and it runs in a session
of its own, so a script that opens `/dev/tty` to ask fails at once. `GPG_TTY` is unset, but
gpg-agent can still show `pinentry-curses` on the terminal the agent started from, which can be
the review screen's. A graphical pinentry, KWallet, GNOME Keyring, the 1Password app, the macOS
Keychain or an unlocked agent works.

A key sent over plain `http://` to another machine warns. A server on this machine is never
called through a proxy.

### Servers, by example

Each command below starts a server on this machine with a context of 16384 tokens, and the entry
after it is the one for that server. A larger context sends more lines in each call, up to 400
([Fitting the context](#fitting-the-context)).

llama-server's default port differs between builds, so the command names one:

```sh
llama-server -m <model>.gguf --alias local -c 16384 --parallel 2 --port 8080
```

```toml
[llm.local]
url = "http://127.0.0.1:8080/v1"
jobs = 2

[llm.local.request]
temperature = 1.0
top_k = 64
top_p = 0.95
```

`--alias local` has `/models` list `local` in place of the file's path, so a run records
`local@local`. `--parallel` sets the server's slots, and `jobs` is at most that many: a call
beyond them waits for a slot. The slots share the context, so `shared_context` stays `true`, which
fits each call to half of it here. The `request` table sets the sampling of every call in place of
the server's defaults, with the values the model's card gives.

vLLM:

```sh
vllm serve <org>/<model> --max-model-len 16384 --port 8000
```

```toml
[llm.vllm]
url = "http://127.0.0.1:8000/v1"
shared_context = false
jobs = 4
```

vLLM gives each call in flight all of `--max-model-len`, hence `shared_context = false`, and runs
the calls in flight as one batch, so four at once finish a scan sooner than two.

`ollama:<model>` needs no entry. The context is `OLLAMA_CONTEXT_LENGTH`
([Fitting the context](#fitting-the-context)), set where the server starts, or in its service's
environment where Ollama runs as one:

```sh
OLLAMA_CONTEXT_LENGTH=16384 ollama serve
subcheck scan --llm ollama:<model> <path>
```

An entry whose `url` is Ollama's `/v1` goes through Ollama's OpenAI API instead, for a `request`
table of your own. Ollama lists every model pulled, so the entry names one, and
`shared_context = false` gives each call the whole context, as `ollama:<model>` does:

```toml
[llm.ollama-v1]
url = "http://127.0.0.1:11434/v1"
model = "<model>"
shared_context = false

[llm.ollama-v1.request]
temperature = 0.5
```

A hosted API needs only its entry. `api_key_env` names the variable that holds its key; the
`openrouter` entry above gets its key from a command instead, with `api_key_cmd` ([Keys](#keys)).
`thinking = "server"` is for an API that refuses the switches that turn thinking off:

```toml
[llm.hosted]
url = "https://openrouter.ai/api/v1"
model = "<org>/<model>"
api_key_env = "OPENROUTER_API_KEY"
thinking = "server"
```

A command entry reads the prompt on stdin and prints the reply, and `output` says how to read what
it prints, one entry here for each:

```toml
[llm.ask]
command = "llm -m <model>"

[llm.post]
command = "post-chat <model>"
output = "openai"

[llm.claude-cmd]
command = "claude -p --output-format json --model <model>"
output = "claude"

[llm.codex-cmd]
command = "codex exec --json --skip-git-repo-check --model <model>"
output = "codex"
```

`ask` keeps the default `output`, `"text"`, for a command that prints the reply alone, as
[llm](https://llm.datasette.io) does. `post-chat` stands for a script of your own that posts the
prompt to a chat API and prints the JSON the API returns. `claude-cmd` and `codex-cmd` run claude
and Codex with flags of your own, here `--model`. A command entry runs its command as written,
without the other flags the `claude` and `gpt` presets pass, such as those that keep each call from
loading your hooks or saving a session. Codex refuses to run outside a git repository without
`--skip-git-repo-check`, and the command runs in the directory subcheck was started in.

### Measuring a model

From a checkout, the bench scans an invented episode with each LLM named and scores its findings
against the episode's answer key:

```sh
cargo run -p subcheck-core --example bench -- [-v] <llm>...
```

Each `<llm>` is a name `--llm` takes, a preset or an entry in the settings file `scan` reads
(`SUBCHECK_CONFIG` names another). The episode is `core/examples/bench/script.ass`: dialogue, an
opening, an insert song, an ending and signs, with typos planted in it. Its key, `answers.toml`
beside it, lists each planted typo, with the fixes that count as right, and each trap: a line with
nothing to fix that looks as if it needs one, such as a name, an honorific, slang, a stutter or a
lyric. Each LLM scans it into a store of its own in a scratch directory, which the bench deletes
when it ends, by Ctrl+C too. A second Ctrl+C can end the bench while it deletes, and leaves what
remains in `$TMPDIR` or `/tmp`: a `.tmp…` directory, its name ending in `.removing-<pid>` when a
Ctrl+C began the deletion. Your store is never touched, and an LLM named twice is scanned twice,
not skipped as checked.

The first line it prints counts what the key holds, `bench.mkv: <n> planted typos, <n> traps`,
and a table follows, with a row for each LLM, such as this one for a llama-server entry:

```
llm          jobs  lines/call  right  other fix  missed  false alarms  other   time  calls                tokens
local@local     2         155     27          0       3             3      0  21.8s      3  12.9k in / 1.12k out
```

The columns:

- `llm` is the LLM as its run records it, `<entry>@<model>` for a server or `ollama:<model>` as
  named, or as named when it failed before that.
- `jobs` is the calls in flight, and `lines/call` the lines sent in each, as fitted to the context.
- `right` is the typos whose corrected line is one the key lists.
- `other fix` is the typos found but corrected some other way. A curly apostrophe where the key has
  a straight one counts here, as `apply` would write it.
- `missed` is the typos with no finding.
- `false alarms` is the traps flagged, one for each line however many findings it has.
- `other` is the findings on lines the key does not name. Those lines have nothing to fix, so these
  are false alarms too, on plain lines; a name or honorific flagged in a line that is not a trap
  counts here.
- `time` is how long the scan took from start to end. It leaves out the server check and the load
  subcheck has Ollama make (`loading <model> into Ollama at <address>`). A server that loads its
  model on the first call counts that load in the first row of its LLM.
- `calls` and `tokens` are the calls made and the tokens in and out, as [LLM costs](#llm-costs)
  counts them, with `-` for an LLM that reports no tokens.

A row whose LLM failed ends after `lines/call` with `failed: <why>`, and has 0 for a column it
failed before learning. The other LLMs still run, and the bench exits with 1.

Two of the planted typos, `befor` and `trough`, are the examples the scan's prompt gives, so every
model is shown those two. Four are a missing apostrophe alone (`Thats`, `dont`, `its`, `were`),
which a model that takes the prompt's rule against reporting punctuation literally may skip, and
a model that obeys its rule against reporting names may skip `Kurumya`, the bakery `Kurumiya`
misspelled. A model samples at random, so its rows differ from one run to the next; name an LLM
several times (`local local local`) to see by how much. An LLM's first row may run with the
server's cache cold, where later rows find the same prompts cached, and may hold the load of a
server that loads its model on the first call. So compare first rows only between servers that load
the same way, or name the LLM once more and leave its first row out, which works when that LLM's
rows run back to back.

Warnings, such as the one for a server that says no context size, go to stderr, as do the lines
naming a wait that lasts ([LLM settings](#llm-settings)): a key command, a server's check, Ollama
loading a model. `-v` also shows on stderr what the scans say of each file as they run, and after
the table, under each row's number and LLM, a line for each typo it missed or fixed another way,
each trap it flagged and each other finding:

```
1. <llm>
  missed [<kind>] <line>
  other fix [<kind>] <line> -> <fix> (<reason>)
  false alarm [<kind>] <line> -> <fix> (<reason>)
  other <line> -> <fix> (<reason>)
```

`<kind>` is the key's, such as `misspelling`, `apostrophe` or `honorific`; `<fix>` and
`<reason>` are the LLM's. A line break in a failed row's reason, or in an LLM's label, line, fix or
reason, shows as `; `, so each row and each of these lines stays one line.

When a real scan finds a kind of typo the episode lacks, or a model flags a line it should not, an
invented line of the same pattern joins `script.ass`, never the real line: no line of the episode
comes from a real show. Its entry in `answers.toml` is a `[[typo]]`, with its `kind`, its `line`
and each `fixed` line that counts as right, or a `[[trap]]`, with its `kind` and `line`.
`dev/make-fixtures.sh` builds `bench.mkv` from the script, and every other fixture with it, which
another version of mkvmerge or ffmpeg can make differently from the committed ones. So build them
into a scratch directory, `<dir>` here, and copy back only the bench's two files, from the
checkout's root:

```sh
dev/make-fixtures.sh <dir>
cp <dir>/bench.mkv core/tests/fixtures/
cp <dir>/expected/bench.track0.ass core/tests/fixtures/expected/
```

The tests check that each answer is the text of exactly one line, with no markup in it, that no two
lines read the same, and that the fixture holds the script as it is.

## LLM costs

A scan records what each LLM call used, retries and failed calls too, and after its summary says
what its calls cost. `list` says it for the whole run under its first line (for the files under
some paths, the calls of the scans that made their current LLM checks), and
review in `?`'s box and on the status line as it opens, until the first key or click (as much as
fits beside `? help`: the tokens go first, then the calls, keeping the price):

```
LLM: 98 calls, 1.23M in / 31.2k out tokens, $3.21 at API prices
```

- `claude` reports tokens and a price. The price is what the calls would cost at Anthropic's API
  rates, not what a Claude subscription bills.
- `gpt` (Codex) reports tokens only, so no price is shown: subcheck keeps no price list of its own
  to go stale.
- `--llm-cmd` and entries that print text report nothing, and nothing is shown; nor for a run made
  before calls were recorded.
- An entry with a `url`, and `ollama:<model>`, report tokens, and no price.
- An entry with `output = "openai"`, `"claude"` or `"codex"` reports what its JSON says: tokens,
  and for `"claude"` a price too.

The tokens in are all of each call's input, read from the prompt cache or not.

Every call claude or codex started is counted, failed ones too. One that said nothing of what it
used (killed at its time limit, failing with nothing on stdout, printing something other
than its JSON, or JSON with no usage in it) is counted without numbers, and the sums leave it out;
any call without a price makes the price a floor:

```
LLM: 99 calls (1 reported no usage), 1.21M in / 30.5k out tokens, at least $3.15 at API prices
LLM: 200 calls (none reported usage)
```

A failed call's error is the exit status and stderr, then what the backend's JSON says of it:
`claude exited with exit status: 1; claude said: You've hit your session limit`. A server's is
`HTTP 401: Incorrect API key provided; check the entry's key`. A call that failed on a refused or
unresolvable connection is not counted.

What a call used is recorded as its answer comes. When another subcheck holds the database longer
than the 5 s a write waits, the scan goes on, and records the call with the next one's. Should the
database stay busy to the scan's end, the scan's own summary still counts every call, and it warns
of those `list` and review will not show, in review's screen and the desktop windows on the status
line:

```
warning: the database stayed busy: what 2 LLM calls used is not recorded
```

## Where findings are kept

Everything subcheck records is in one SQLite database: `~/.local/state/subcheck/subcheck.db`
(under `$XDG_STATE_HOME` when that is set, `~/Library/Application Support/subcheck/` on macOS), or
the absolute path in `SUBCHECK_DB`; `subcheck --help` ends with the path it uses, and the settings
file's. Findings and decisions belong to files: each file has at most
one current LLM check and one current timing check, and a check made again (the file changed, or
`--force`) replaces the one before, whichever scan made it. A decision carries over to each finding
that comes back as the same fix. For a typo, that is the same line and the same correction: a typo
you rejected stays rejected when the file is checked again after `apply` fixed other lines.
A timing fix is the same fix when it moves the same track's stretches by the same frames: timing
rules that change what a finding rests on keep your decision on it.

A run is the record of one scan, and a view of the files it named as they are now: two runs that
share a file show it the same. `review`, `list` and `apply` take a run name, or files and
directories instead, for every file recorded under them:

```
subcheck list ~/Videos/K-On!
subcheck review 2026-10-28T19-04-11
```

With neither, they take the folders that hold the newest run's files: after
`subcheck scan --force E04.mkv`, the whole season E04 is in.

An argument with a `/` in it is a path, whether or not it is on disk: the files recorded under a
share that is not mounted, or a folder since deleted, can still be listed and reviewed. One that is
not on disk and has nothing recorded is an error, beside other paths too
(`nothing recorded under …`). An argument without a `/`, and not on disk, is a run name.

A scan with nothing to check makes no run. On a terminal it opens the screen on its files; in a
pipe it says how to (`Nothing to check: 12 unchanged (subcheck review '/m/K-On!')`).

A file is recorded by its path, as text. A file whose path is not valid UTF-8 (a name in an older
encoding, on Linux) cannot be recorded that way, so a scan leaves it out with a warning, or one for
all the files of such a folder, and sends nothing of it to the LLM:

```
warning: /m/Show/ep�02.mkv: skipped: its name is not valid UTF-8, so its findings could not be reviewed or applied; rename it to check it
```

`timing`, `audio`, `retime` and `extract` record nothing, and read such a file as any other.

A control character in a name, a subtitle or a record is printed as its code (`\u{1b}`), and left out
of the review's screen, so nothing in a file can make the terminal act on it.

The database is in WAL mode, so to back it up use `subcheck export <file>`
([Moving records](#moving-records)), not `cp`, which can miss what is still in `subcheck.db-wal`.

To look inside, `sqlite3 ~/.local/state/subcheck/subcheck.db`: `scans` and `scan_files` are the
runs, `checks` each attempt to check a file (the current one has no `replaced_by` and no `error`),
then `findings`, `decisions` (a finding's latest is its current one), `applied` and `usage`.

Run files from before the database (`runs/` and `cache.jsonl` in the state directory) are no longer
read, and can be deleted.

### Moving records

`subcheck export <file>` writes the whole database, every run, finding and decision, to one file, and
`subcheck import <file>` takes such a file in. The web app has both under Records, so the same file
goes from a computer to a browser, from a browser to a computer, or between two computers:

```
subcheck export records.db
subcheck import records.db ~/Videos
```

An import adds to what is there. A finding both have is one finding, and where both have decided
it the later decision counts, by each computer's clock, so a file can be imported twice, or taken
back and forth. Setting a finding back to undecided is a decision too. Of two made at the same moment
the one that approves less counts. The two desktop apps use the command's database, so they show an
import too, once the review is opened again.

Records go to the file they were made of, which can have another path on another computer, and in a
browser, which knows a path only from the folder that was opened (`/Show/E01.mkv`). `import`
looks for it at its path, under the paths you give and among the files already recorded: one with the
same name and size, or one whose records here share a check with it, as after an earlier import, even
if `apply` has changed its size since. Of several it takes the one with the most of the path in
common. It prints each file it found at another path, and names each it left out. The web app looks
among the files that are open instead of under paths, and again as you open more:

- `it is not here`: give the folder it is in, and import again.
- `a file of its name is here with another size`: often the file was fixed there, and the one here
  was not. Copy the fixed file over, keeping its time (`cp -p`), and import again, or scan the one
  here. It can also be another file that has the same name.
- `more than one file here could be it`: two copies have as much of the path in common. Import again
  with only one of them there.

Where the file is here, a check of it as it is now stays its current check, even if the other
computer has a later one of a copy that has changed. A fix that was applied there is marked as
applied here only when the file here has that fixed file's size and time, or cannot be read.
A retime that is applied keeps the skipped cues it was applied with.

An import comes in whole or not at all: a file with a record subcheck cannot read is refused, as is
one that is damaged or has more in it than subcheck's own tables, and nothing is written. One of many
hundreds of megabytes can be too large for the web app, which then says so: use the command for it.
The fixes accepted there are accepted here, so look through a file from someone else before `apply`.
Nothing in it is run. A run made with `--llm-cmd` names a command of the computer it was made on, so
to add to such a run, or to check its files again, give an LLM of your own:
`subcheck scan --run <run> --llm-cmd <command> <paths>`, or `--llm`, with `--force` to check
files again that are unchanged. `c` in the review says so.

An export is a SQLite database like the one it came from, so it is a backup too. The settings file is
not in it, nor the keys it names. The `--llm-cmd` each run was given is, as it was typed: a key
written in one goes to whoever gets the file.

## Files subcheck writes

Nothing installs subcheck but the commands in [Install](#install), and nothing uninstalls it:
removing it is removing the command (the link, `cargo uninstall subcheck`, or `Subcheck.app`) and
what is listed here. An absolute `XDG_STATE_HOME`, `XDG_CONFIG_HOME` or `XDG_DATA_HOME` moves the
directory it stands for below, on macOS too; an empty or relative one is ignored.

- The state directory, `~/.local/state/subcheck/`: the database, with `subcheck.db-wal` and
  `subcheck.db-shm` beside it ([Where findings are kept](#where-findings-are-kept)), and `apply/`,
  where apply stages the tracks it writes, each file's removed once the file is done.
- mpv's socket for the terminal's `o`: `subcheck-mpv.sock` in `XDG_RUNTIME_DIR` when that is an
  absolute path, else `mpv.sock` in the state directory, as on macOS.
- In the config directory, `~/.config/subcheck/`: the settings file, which subcheck reads and never
  writes ([LLM settings](#llm-settings)), and the Qt window's `subcheck-qt.conf`
  ([Development](#development)).
- The Qt window's caches, which Qt makes and can make again: `~/.cache/subcheck/subcheck-qt/` (an
  absolute `XDG_CACHE_HOME` moves it).
- In the data directory, `~/.local/share/subcheck/`: `models/`, what `asr fetch-models` downloads
  ([Models](#models)).
- On macOS the three are one directory, `~/Library/Application Support/subcheck/`, where `mpv/` is
  also the window's `mpv.conf`, if you gave it one: `SUBCHECK_MPV_CONFIG_DIR` names another
  directory for that, and no `XDG_` variable moves it. The window keeps its settings in the app's
  preferences: `defaults delete com.daveyhughes.subcheck` removes them.
- Beside each video apply changed, its original as `<name>.mkv.orig` ([Apply](#apply)): the only
  copy of the file as it was, and as large. The remux in the making, `.<name>.mkv.subcheck`, is
  removed as apply ends; one found later was left by an apply that was killed, or made by hand
  after `--tracks-only`.
- The file `subcheck export` was given. While it is written it is in a hidden folder beside it,
  `.subcheck-export-…`: one found later was left by an export that was killed.
- Nothing outside the browser from [the web app](#the-web-app) but the files you have it save.
- From building: `target/` in the checkout, and for the web app `web/target/`, `web/dist/` and
  `web/end2end/node_modules/`, with Playwright's browsers under `~/.cache/ms-playwright`;
  `dev/check-gui.sh`'s build directories under
  `~/.cache/subcheck-check-gui/` (`XDG_CACHE_HOME` moves them, and its header says how they are
  named); and whichever directory the Qt build's commands were given, `~/.cache/subcheck-qt-build`
  as [Development](#development) has them. On a Mac, `~/.cache/subcheck-libmpv` (the patched
  libmpv), `~/.cache/subcheck-macos-app` (the finished app, as those commands have it), and in the
  checkout `gui/macos/build/`, `gui/macos/Subcheck.xcodeproj`, `gui/macos/Core/Generated/` and
  `gui/macos/bindgen/target/`, with what Xcode keeps of its own under
  `~/Library/Developer/Xcode/DerivedData/`.

## Keeping focus in the terminal

The first `o` starts mpv, and a new window usually takes focus. Later ones load into the same
window and leave focus alone. The ways below rest on two mpv options, `--focus-on` and
`--wayland-app-id`, that an older mpv may lack: one that exits on them is started again without
`--focus-on`, then without both, and without them its window takes focus.

- macOS: nothing to do; subcheck starts mpv with `--focus-on=never`.
- KDE Plasma: mpv's window has the app id `subcheck-mpv`, so a KWin rule can keep focus off it.
  Add this to `~/.config/kwinrulesrc`, then run `qdbus6 org.kde.KWin /KWin reconfigure`:

  ```ini
  [General]
  count=1
  rules=subcheck-mpv

  [subcheck-mpv]
  Description=subcheck mpv: never take focus
  wmclass=subcheck-mpv
  wmclassmatch=1
  acceptfocus=false
  acceptfocusrule=2
  above=true
  aboverule=3
  ```

  If the file already has rules, add `subcheck-mpv` to the end of its `rules=` list and 1 to
  `count=` instead of replacing them. To undo, remove the group and its entry in `rules=`, lower
  `count=`, and reconfigure.

  The rule stops this one window from ever taking keyboard focus. Review's playback keys control
  it; mpv's own keys (`f`, `q`, …) do not reach it. The window closes when the review that started
  it quits or its terminal closes; close one left by any other way from its title bar.
  (KWin's focus stealing prevention would be gentler, but KWin 6.8 on Wayland ignores it per
  window when a window opens.) It also turns Keep Above on when the window opens, because a
  window that is refused focus opens behind the active one, so a maximized terminal would hide
  it. Alt+F3 → More Actions → Keep Above turns that off.

## Audio

`subcheck audio <files or directories>` decodes every audio track with ffmpeg in ten-second
windows spread over each file (0:30, 20, 40, 60 and 80 % in, and a minute before the end) and
cross-correlates every pair of tracks in each. It is for one audio in two codecs (a TrueHD and
its AC-3, a FLAC and an AAC of it), not a dub against its original. Two tracks hold the same
sound when they match in every window, or all but one in four; tracks in different languages
only when every window with sound in both scores 0.5 or more (see below). Each track is
reported against the lower-numbered track it matches best:

```
FMAB - E16.mkv
  track 1  Japanese FLAC 2.0   no other track holds this audio
  track 2  English TrueHD 5.1  reference
  track 3  English AC-3 5.1    34.2 ms late against track 2
           fix: mkvmerge --sync 3:-34, or --sync 2:34 if track 2 is the one off
```

- `in sync`: within 1 ms. Matroska keeps times to the millisecond, so a window can read that much
  off for tracks that are in step.
- `N ms late` (or early): the same in every window, within 3 ms (a lossy track's lag wanders
  that much with its codec).
- `drifts`: the windows disagree, so no one `--sync` fixes it; each window's lag is printed. A sync
  step partway through a track reads like this.
- `no other track holds this audio`: no track matches it; `track N holds this audio too, but goes
  with another track`: track N matches it, but another better (a copy of a copy, say).

A `fix` moves a track onto the one it is reported against. The sound alone cannot say which of
the two is off, so when that one is the top of its group (reported against none), no other
track holds its sound and none is reported against the track to move, moving it instead is given
too. A track in sync with one that has a fix gets the same move. One late or early against a
track that is itself off gets no fix: it names the track to fix first, and `audio` says the rest
once that is done. No `--sync` moves a drift, so a track steady against one is fixed against it,
as against the top of a group.

Measured as ffmpeg plays a file, which is how mpv and Plex do: an AC-3 or AAC whose encoder
priming the file does not record plays late by it, and is reported late (an AC-3 ffmpeg made, by
5.3 ms; an AAC, by about 21). Samples are placed by their timestamps, so a track with frames
missing reads in sync around the gap, not shifted.

A dub shares its original's music and effects, and its dialogue windows tell them apart; but an
episode of action can carry it through every window. So tracks in different languages hold the
same sound only when every window with sound in both scores 0.5 or more, as a clean copy does
(FMAB's dubs reached 0.37 at worst, its AC-3 copies 0.88 or more). A clean copy tagged with the
wrong language still matches, with the two languages said; a poor one does not (K-On's AAC copies
scored 0.26 at worst). Two tracks' languages compare in BCP 47 when both have it (`zh-yue` and
`zh-Hans` differ, `en-US` and `en-GB` do not), else in ISO 639-2 when both have it (`fre` is
`fra`, case aside), and the line names them in that kind, as tagged. A track with no Language
element is `eng`, Matroska's default, unless it has a BCP 47 tag. One tagged only in BCP 47 and
one only in ISO 639-2 count as different languages, as does `und` against any other: nothing says
they are the same, so they need the same 0.5.

`-v` prints every pair's lag and score in every window. The exit status is 1 only when a file or
a window cannot be read; `--ffmpeg` names the program.

## ASR retiming

`subcheck retime <files or directories>` previews per-line ASR retiming on dub-transcript SRT
(`S_TEXT/UTF8`) and ASS/SSA (`S_TEXT/ASS`, `S_TEXT/SSA`) tracks without changing files or writing
to the database. It decodes the matching language audio track to 16 kHz mono via ffmpeg, aligns
subtitle words to ASR word timestamps, snaps dialogue starts to VAD speech onsets, and prints
per-track placement statistics. Unsupported subtitle formats (such as image tracks or WebVTT) and
ASS/SSA tracks with no retimable dialogue are skipped with a note; `--lang` narrows which subtitle
languages are inspected, `--ffmpeg` overrides `[asr].ffmpeg`, and `-v` lists each flagged cue with
old and new times (`H:MM:SS.mmm` for SRT, `H:MM:SS.cc` for ASS/SSA) and its reason. When one audio
track cannot be decoded or transcribed, the subtitle tracks that needed it are skipped with a note
naming it and the file's other tracks are still analyzed; the file fails only when none of its
audio went through.

- **ASS/SSA dialogue isolation:** Drawings (`\p1`+), positioned or moving typesetting (`\pos`,
  `\move`, `\org`), karaoke (`\k`/`\K`/`\kf`/`\ko` and single-token fragment karaoke styles),
  non-dialogue styles (signs, titles, captions, OP/ED lyrics, songs, credits, eyecatches, banners,
  notes), and secondary styles with ≥ 5 cues and < 25% ASR word match when a primary dialogue style
  qualifies are left completely untouched at their original timestamps (reported as
  `N non-dialogue untouched` when non-zero). Override tags on kept dialogue are stripped from cue
  text previews.
- **Centisecond grid, phase, and overlap preservation:** ASS/SSA cues snap onto the 10 ms
  centisecond grid plus any track-wide sub-centisecond `--sync 0:N` phase (`1–9 ms`) with 0 ms
  back-to-back handovers, and simultaneous overlapping speakers keep overlapping durations rather
  than being clamped apart. An SRT cue ends before the next one starts; one that loses more than
  half of its time that way (a sound label that ran on over the dialogue, say) is among the flagged
  cues, as `short`.
- **Qualification:** Tracks need at least 80% word match (configurable via `min_match_percent`) and
  at least 20 matched words against same-language audio (skipping commentary and audio-description
  tracks, preferring default), so translations against foreign-language audio are skipped cleanly.
  A file whose only audio track has no language (`und`) has that track tried for each subtitle
  language, with no language given to the ASR backend, and the same threshold decides. Such a file
  that is already checked, with no matching audio track found, needs a scan with `--force`.
- **Track pairing:** Same-language tracks of the same format (and matching ASS/SSA phase) sharing at
  least 90% of filtered dialogue cues at matching times (an SDH superset and its plain subset, say)
  are grouped together; placement runs once on the superset and derives subset times from it, while
  each distinct audio stream is decoded and transcribed at most once per file even across formats.
  A subset cue with no same-time twin in the superset keeps its duration and moves by as much as
  the nearest superset cue did (onto that cue's new start when the two carry the same line), or
  stays where it is when no superset cue started within 5 s of it. On SRT, of several subset cues
  at one time that have the same twin, the first takes its times and the others follow it. If the
  subset's cues cannot then be kept in order with at least 300 ms between starts, that paired track
  is left at its original times, which the finding's details in review and `subcheck apply`'s report
  both say.
- **Scan and apply:** `subcheck scan` runs ASR retiming alongside LLM proofreading when `[asr]` has
  `enabled = true` (default when `[asr]` is configured). Use `--asr` to enable it when
  `enabled = false`, `--no-asr` to skip it, `--asr-only` to run ASR and timing without an LLM, and
  `--ffmpeg` to override `[asr].ffmpeg`. In the desktop window's Check a Folder… dialog, the same
  options appear as **Run ASR subtitle retiming** and **ASR + timing only (skip LLM)** whenever
  `[asr]` is configured. A file whose ASR check fails keeps the other checks the scan makes of it:
  the scan says `skipped ASR retime: <why>; the next scan makes the check again` under the file, and
  the next scan makes that check alone, without asking the LLM again. The scan's summary counts such
  files (`2 without an ASR check`), and they do not make it exit with 1. A file with no other check
  to make fails for it (`FAILED: ASR: <why>`), as does any file of an `--asr-only` scan, whose timing
  check is then made again too. A file of which one audio track failed and another went through
  counts as checked: a note names each subtitle track that was skipped for it, and only a scan with
  `--force` tries that track again. Accepted ASR findings are applied by `subcheck apply` atomically
  across the primary and the paired subset tracks whose cues fit, compose with accepted wording and
  line-break fixes (including text fixes on untouched sign lines) in any order, and refuse to apply
  alongside an accepted frame-shift timing fix on the same track.
- **Review:** Retime findings show word-match rate, move statistics, confidence breakdown (plus any
  untouched non-dialogue count), and flagged cues for spot-checking. In the terminal TUI, `{` and
  `}` step through flagged cues, `o` opens the focused flagged cue in mpv, and `s` toggles skipping
  that cue; in the desktop window, each flagged cue has a **Play** button and a **Skip** checkbox. Skips
  that would break cue ordering (allowing equal starts on originally-overlapping ASS/SSA cues while
  still refusing start-order inversions) are refused, and skips lock once the retime has been
  applied (restore `.orig` or recheck to change them).
- **Off by default:** Zero Python, no downloads at run time, and completely inactive when `[asr]`
  is absent from `config.toml` (`subcheck` behaves identically to before; `subcheck retime`,
  `--asr`, and `--asr-only` error naming `config.toml`).

### Models

Download and SHA-256 verify the default GGML Whisper (`ggml-small.en-q5_1.bin`) and Silero VAD
(`ggml-silero-v6.2.0.bin`) models with:

```sh
subcheck asr fetch-models
```

Models are downloaded to a temporary file and atomically renamed into place only after their
SHA-256 digests match; a temporary file left behind by a download that was killed is removed the
next time one starts. By default they go into `$XDG_DATA_HOME/subcheck/models` (or
`~/.local/share/subcheck/models` on Linux, `~/Library/Application Support/subcheck/models` on
macOS), and stdout prints a ready-to-paste `[asr]` snippet for `config.toml`:

- `--vad-only`: download only `ggml-silero-v6.2.0.bin` (for external `command` or HTTP `url` ASR
  servers that omit `"speech"`).
- `--dir <PATH>`: install into a custom directory instead of the default path.
- `--force`: re-download and overwrite existing model files (without `--force`, already-valid
  files are skipped and corrupt or mismatched files fail with an error).

Or download the files manually into `~/.local/share/subcheck/models/` (or any local path):

```sh
mkdir -p ~/.local/share/subcheck/models
curl -fsSL -o ~/.local/share/subcheck/models/ggml-small.en-q5_1.bin \
  https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.en-q5_1.bin
curl -fsSL -o ~/.local/share/subcheck/models/ggml-silero-v6.2.0.bin \
  https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin
```

### `[asr]` configuration

Configure one of three backends under `[asr]` in `config.toml` ([LLM settings](#llm-settings)):

1. **Local `whisper-rs`:**

   ```toml
   [asr]
   enabled = true
   model = "/home/<you>/.local/share/subcheck/models/ggml-small.en-q5_1.bin"
   vad_model = "/home/<you>/.local/share/subcheck/models/ggml-silero-v6.2.0.bin"
   threads = 8              # optional; default min(8, cores)
   dtw_preset = "small.en"  # optional; inferred from model filename when omitted
   # use_gpu = true         # optional; defaults to true when built with a GPU feature
   # gpu_device = 0         # optional; 0-based GPU index (default 0)
   ```

   Known `dtw_preset` values are `tiny.en`, `tiny`, `base.en`, `base`, `small.en`, `small`,
   `medium.en`, `medium`, `large-v1`, `large-v2`, `large-v3`, `large-v3-turbo`, and `top-most`.

   When compiled with a GPU feature (`asr-vulkan`, `asr-metal`, or `asr-cuda`), `use_gpu` defaults
   to `true` and `gpu_device` selects the 0-based GPU index (default `0`); set `use_gpu = false`
   to force CPU execution (`gpu_device` cannot be set when `use_gpu = false`). On a CPU-only
   build, `use_gpu = true` or setting `gpu_device` returns an error pointing to the GPU features.
   Silero VAD always runs on CPU, and flash attention stays off so DTW word timestamps remain
   available.

2. **External `command`:**

   ```toml
   [asr]
   command = "my-asr-wrapper"
   # vad_command = "my-vad-wrapper"                  # optional if command omits "speech"
   # vad_model = "/path/to/ggml-silero-v6.2.0.bin"   # optional when built with `asr`
   ```

   `subcheck` writes a temporary 16 kHz mono PCM WAV file and executes
   `sh -c <command> subcheck-asr <wav_path> <lang>` with `SUBCHECK_ASR_AUDIO` and `SUBCHECK_ASR_LANG`
   set in the environment. Shell snippets can use `$1` / `$2` or `$SUBCHECK_ASR_AUDIO` /
   `$SUBCHECK_ASR_LANG`, while a bare wrapper binary name reads `$SUBCHECK_ASR_AUDIO` /
   `$SUBCHECK_ASR_LANG` (or forward `"$1" "$2"` in `command`). The language is empty when it is not
   known: the file's one audio track is tagged `und`. Print one JSON object to stdout:

   ```json
   {"words": [[start_ms, end_ms, word, prob?], ...], "speech": [[start_ms, end_ms], ...]}
   ```

   `prob` defaults to `1.0` when omitted; `"speech"` is optional (falling back to `vad_command`,
   `vad_model`, or word-only placement). When configured, `vad_command` runs as
   `sh -c <vad_command> subcheck-asr-vad <wav_path>` (with `SUBCHECK_ASR_AUDIO` set) and prints
   `[[start_ms, end_ms], ...]` or `{"speech": [[start_ms, end_ms], ...]}`.

3. **OpenAI-compatible HTTP `url`:**

   ```toml
   [asr]
   url = "http://127.0.0.1:8000/v1"
   model = "Systran/faster-whisper-small.en"
   api_key_env = "ASR_API_KEY"   # or api_key_cmd; plaintext api_key is refused
   # vad_model = "/home/<you>/.local/share/subcheck/models/ggml-silero-v6.2.0.bin"
   # vad_command = "my-vad-wrapper"
   # timeout_minutes = 10
   ```

   Uploads the 16 kHz WAV via `POST <url>/audio/transcriptions` (`multipart/form-data`,
   `response_format=verbose_json`, `timestamp_granularities[]=word`), reading `words` or
   `segments[].words` and combining with optional `vad_model` or `vad_command`.

Optional tuning keys under `[asr]`:

```toml
lead_ms = 150           # 0..=500 ms lead before speech onset
min_match_percent = 80  # 1..=100% word-match threshold
ffmpeg = "ffmpeg"       # overridden by --ffmpeg
```

Building with `cargo build --release --no-default-features` omits `whisper-rs` (so local `model` and
`vad_model` report a clear error pointing to `--features asr`), while `command` and `url` backends
(with or without `vad_command`) work normally.

### Evaluating retiming

From a checkout, `asr_eval` measures model-free speech-band (`250–3500 Hz`) onset energy
tightening and optional two-model placement stability across MKV episodes without modifying files:

```sh
cargo run --release -p subcheck-core --features asr --example asr_eval -- <paths...> \
  [--compare-model <PATH> | --compare-config <TOML>] [--cache <DIR>] [-v]
```

Use `--lang <LANG>` (repeatable, ISO 639-2 code) to filter subtitle tracks, `--lead-ms`,
`--min-match-percent`, and `--ffmpeg` to override `[asr]` defaults, `--cache <DIR>` to reuse
per-episode `AsrOutput` JSON across tuning sweeps, and `-v` to list the top 20 per-cue
disagreements when comparing two models.

## Apply

`subcheck apply` takes the accepted fixes of the newest run's folders (or those of the run named,
or of the files under some paths), with your wording where you reworded one, and makes them in each
file:

1. It finds the events each fix was made from and changes just the words that differ, keeping the
   tags around them (`{\i1}Ihave{\i0}` becomes `{\i1}I have{\i0}`).
2. mkvmerge writes `.<name>.mkv.subcheck` beside the file: the same file with the fixed tracks
   replaced, each in its place, with its name, language, flags and compression.
3. That remux is checked against the original: titles, chapters, attachments, every track's
   header, frame counts, every subtitle event, and the times of the audio frames in up to six
   5-second spans (the head, 20 to 80 % in, a minute before the end): a frame moved more than 2 ms
   fails it. With `--full` (or `--no-backup`), every frame of every track too, which reads both
   files end to end.
4. The original becomes `<name>.mkv.orig` and the remux takes its name. The original is linked to
   that name first, so the file is never missing on the way; a filesystem without hard links
   needs `--no-backup`. The remux is flushed to the disk before it takes the name, and the folder
   after, so a power cut leaves the name on the original or on the whole remux, never on part of
   one. A remux that cannot be flushed fails the file; a folder that cannot is said in the output,
   and a filesystem with no flush to make goes on without.
   The remux takes the original's permissions, and its owner and group where apply may set them:
   both as root (`sudo subcheck apply` leaves a library's files their owner), the group alone as
   the file's owner in that group. An owner it could not keep is said in the output and fails
   nothing; the fixed file is then left without the original's setuid and setgid bits. Extended
   attributes and ACLs are not carried over. Apply sets these on the file it made and no other:
   a remux whose name leads to another file by the time of the swap (a link put there, say) fails
   the file, with nothing swapped.

A file apply swaps keeps its checks: they move to the swapped file, so the next scan leaves it
alone rather than sending its lines to the LLM again. A remux swapped in by hand (after
`--tracks-only` or `--check`) is checked again.

A file that is a symlink is not followed: the remux is written beside the link and takes the
link's place, so the fixed file is a copy there, the link is kept as `<name>.mkv.orig`, and the
file it led to stays as it was. The output says so for each such file, the dry run's too.

An existing `<name>.mkv.orig` stops a later apply of that file, since an earlier backup is never
overwritten, and the screen always keeps one. Move or delete the old `.orig`, or use `subcheck
apply --no-backup`. One `.orig` is no earlier backup: the original itself under that second name
(a hard link to it), which an apply killed in the middle of its swap leaves. The next apply of the
file keeps it as its backup.

A fixed track's own tags (a `Source` note, say) are carried over to its replacement. The check does
not compare tags. Any that may not come over exactly are noted in the output, the dry run's too:
a value that is not plain UTF-8 text, a tag that also targets something else (another track, a
chapter, an edition), or an element mkvmerge's tags XML cannot hold.

mkvmerge leaves a text subtitle track's default duration out of any remux and gives each event a
duration of its own instead, rounded to the millisecond. The check expects that rounding, so a file
whose events take their duration from the track's header passes, without the header field.

mkvmerge writes a track's language its own way too: Language lowercase and bibliographic (`fra`,
`Fre` and `fr` as `fre`), and a BCP 47 tag in canonical form (`iw` as `he`, `zh-yue` as `yue`);
one it does not know (`xyz`) as `und`. So the check takes each track's language as mkvmerge reads
the original (`mkvmerge -J`) and expects that in the remux: the tag when there is one (Language
beside it is written from the tag), else Language (the tag mkvmerge adds is no difference).
A fixed track goes into the remux in that language too, so mkvmerge takes it where it would refuse
the file's own (`xyz`). mkvmerge also trims spaces and tabs from a track name it is given, and
leaves an empty one out, which the check expects too.

The frame counts are the statistics tags mkvmerge writes, taken only from the program that wrote
the file. ffmpeg keeps the tags of a file it rewrites, so a track it re-encoded can still carry
mkvmerge's counts of what it was before. A track that lacks them in either file has its frames
compared by hash instead, which reads both files end to end.

mkvmerge writes some of what ffmpeg writes its own way, which the check expects too: an attachment's
UID in fewer bytes, an EditionUID for an edition that had none, and a chapter's language in its own
form (`fre` and a BCP 47 `fr` for `fra`). So it compares each chapter's languages as players read
them: its BCP 47 tags, else its language codes, else English. mkvmerge also gives new UIDs to the
editions and chapters of a file another program wrote (any whose WritingApp does not start
`mkvmerge` or `no_variable_data`, in any case), so the check compares those chapters without their
UIDs. In the track headers it expects an audio default duration where the original had none, a
FlagInterlaced of 2 (progressive) left out, and on either side, a value left out or written where
Matroska takes it as said (one channel, 8000 Hz, a display size of the picture's own).

A fixed track normally goes through its text format: milliseconds for SRT, centiseconds for ASS
and SSA. If every time is the same whole milliseconds past the centisecond (a mux 7 ms late,
say), apply writes the `.ass` or `.ssa` that much early and the remux puts the times back with
`--sync`. The output says when it does this.

If ASS needs mixed millisecond times, apply can write a single ASS track in Matroska (`.mks`)
instead, for either timing or wording edits. That remux needs mkvmerge 84.0 or later (for
`--regenerate-track-uids`), where any other needs 65.0 (for `--default-track-flag`); an older
mkvmerge is refused by its version, before the run or at that file. This needs an intact UTF-8 ASS header and valid
UTF-8 events with unique ReadOrder values, in chronological order. The source needs an
unambiguous Matroska TimestampScale. An ASS track that uses CodecState, the Matroska Invisible
block flag, or nonneutral or ambiguous track timing modifiers cannot use this replacement.
Every start must be nonnegative, and every start and duration must be a whole millisecond.
An event that uses the track's default duration needs an unambiguous default. Fixes that would
have to invent event numbers, such as inserting a per-letter karaoke event with a duplicate
ReadOrder, are left for a hand fix. Dry runs name the
`.mks` choice and show exact times for edited events. Both quick and full checks compare the
entire replacement against the plan, including ordered times, header and event bytes. Each exact
replacement is limited to 20,000 events and 4 MiB of decoded event data.

Other unrepresentable times are left for a hand fix with the reason: for example, events that
last a 23.976 fps default duration (41.708 ms), sub-millisecond times, or SSA without a common
offset. A timing fix that brings every such event onto the format's precision can still be made.

A timing fix moves each line by whole frames on the frame grid the video's keyframes (its Cues)
give, each time to the same place in its new frame. Some muxes store a frame exactly half a
millisecond past one at either millisecond, both ways in one file. Where a line's move turns on
such a frame, apply takes its time from the Cues if it is a keyframe, and otherwise reads it from
the video around it; video there that does not read fails the file. A line still left a
millisecond unsure leaves its fix for a hand fix, and so does a typo on it once the fix is in.
A line the shift would leave on no frame leaves the fix for a hand fix too, naming it, and so does a
line with no duration of its own, from its block or its track (such as an SRT line shown until the
next), whose start it moves onto a frame before 0:00: apply leaves no line out. Any other line whose
start it moves onto a frame before 0:00 starts at 0:00, and the output names it
(`cut short at 0:00`). A line of duration 0 is on no frame wherever it is, and neither rule applies
to it.

`--no-backup` keeps no original. `--dry-run` shows each changed event before and after, and writes
nothing. It also checks what stops apply before it writes, an earlier `.orig` in the way, too
little free space, or a file name too long for the remux's (`.<name>.subcheck` is 10 bytes longer,
and most filesystems take 255), and fails such a file as apply would (in review, `D` marks its
fixes `would fail`). Running apply again is safe: a fix already in its file is reported and left alone.

Canceling an apply (a GUI's Cancel Job) stops it between files, and also while a file is being
remuxed or checked: mkvmerge is ended, the remux removed, and that file is reported as failed with
`canceled: the file is as it was`. A swap that has begun is finished first. Quitting while an apply
runs (the terminal's quit question, a GUI's Stop and Quit) waits for no swap: mkvmerge is ended, the
remux removed, and a file not yet swapped in is as it was. The next apply makes what is left.

If apply's output goes away while it runs (a pager that quit, `| head`, a dropped ssh session),
a file it has just swapped still has its fixes recorded, and apply stops there, before the next
file, with an error that names the file.

An apply that is killed outright (`kill -9`, a crash, the power) can leave its hidden
`.<name>.mkv.subcheck` beside the file. The next apply of that file removes it and counts the
space it holds as free; when there is still too little, the error names it.

One apply works on a file at a time. A second apply of the same file while the first is at it
(the command beside a GUI, say) fails that file with `another apply is working on this file` and
touches nothing of the first one's. The lock is a small file of subcheck's own in its state
directory, `locks/<hash>.lock`, removed when the file is done (one that a killed apply left is
empty, and locks nothing). Nothing is locked in the library, and no file is made there for it, so
it holds between applies that share a state directory: one by another user, or from another machine
that has the folder mounted, is not kept out. mkvmerge holds the lock too, so after a `kill -9` of
subcheck the file stays locked until the mkvmerge it leaves behind is done. A folder apply makes in
the state directory as root takes the owner of the folder it is in, so a `sudo` apply that uses your
state directory does not stop your next one.

Some fixes are left for a hand fix, with the reason: per-letter karaoke (one event per letter)
without `--karaoke`, signs set letter by letter (three characters or more besides spaces, half or
more of them right after a tag), a change across a tag or a line break, two fixes on one line, a
track whose times cannot be preserved or whose header is not all UTF-8, every fix in a file
with any text track (ASS, SSA, SRT, WebVTT, USF, ASCII) whose lines are not all UTF-8 (mkvmerge
replaces those bytes in any remux), and a line that is not there any more.

Ordinary apply can insert a single missing letter between two compatible static `\fax` blocks in
a static ASS text sign without animation, karaoke tags, or drawing-mode controls. It gives the
new letter the midpoint of the two shears and keeps the original tags. Other edits to signs set
letter by letter are left for a hand fix.

`--karaoke` makes per-letter karaoke fixes too. Each changed letter keeps its event (tags,
colors, animation), and a new one is a copy of the letter beside it. The row is then re-spaced
by each letter's width, measured from where the style's other rows put their letters, and stays
anchored as the style aligns it: a centered row grows both ways. A letter the style never shows
gets a typical width, and the output says so. Look at each one afterward (`subcheck review`,
then `o`). It leaves for a hand fix a row whose letters are timed one by one (`\k` or `\t`
times that differ from letter to letter; the same `\k` on every letter is fine), drawn at
different sizes, or not centered on their `\pos`.

A file in a directory you cannot write to (a library share, say) can be remuxed elsewhere:
`--tracks-only DIR` writes its fixed tracks to DIR and prints the mkvmerge command that remuxes
it to `.<name>.mkv.subcheck` beside the original; `--check` then checks that remux against the
original (with `--karaoke` too when the tracks were written with it; `--tracks-only` prints the
command), which takes mkvmerge here too, to read the original's languages: a remux made by an
mkvmerge that writes them another way fails the check. The swap is yours. Afterward `subcheck
apply` finds the fixes in place and records them.

## License

GPL-3.0-or-later: the text is in [LICENSE](LICENSE).
