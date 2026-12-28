# Layout

- `core/` (`subcheck-core`) is the library: MKV reading, scan, the store,
  review, apply, timing, audio and ASR. `cli/` (`subcheck`) is the command
  and the terminal review screen. `ffi/` (`subcheck-ffi`) hands review and
  the tools to the GUIs through UniFFI.
- `gui/qt/` is the Qt/QML app (`subcheck-qt`, Linux); `gui/macos/` is the
  native Swift/AppKit app (`subcheck-macos`), whose Xcode project and Swift
  bindings are generated and gitignored.
- `web/` is the web app (`subcheck-web`, Leptos), `core` compiled to
  WebAssembly: a page, and a worker that holds the library, the opened files
  and the store. It is a Cargo workspace of its own with its own lockfile.
- `core/tests/fixtures/` holds small synthetic MKVs, with mkvextract's output
  under `expected/` as the oracle; `dev/make-fixtures.sh` rebuilds them.
  `core/tests/fake-llm.sh` stands in for an LLM.

# Gates and CI

- Before pushing, run `dev/check-all.sh`, plus `dev/check-gui.sh` when `gui/`
  or any Rust changed, `dev/check-web.sh` when `web/`, `core/` or the colour
  table in `gui/qt/src/words.cpp` changed (`web/tests/palettes.rs` compares the
  page's palettes with it), and `dev/check-macos.sh` on a Mac for `gui/macos/`.
  README, Development, lists what each needs.
- `check-all.sh` mirrors the `subcheck` and `scripts` jobs and `check-gui.sh`
  the `gui` job in `.forgejo/workflows/ci.yml`, whose `web` job runs
  `check-web.sh` itself; `check-macos.sh` mirrors
  `gui-macos` in `.github/workflows/ci.yml`, whose `check` job repeats
  `subcheck`'s cargo steps. Change a step everywhere it appears. The coverage
  floors (`floor=`, `cpp_floor=`, `swift_floor=`) live only in the
  workflows, and `web_floor=` and `js_floor=` only in `check-web.sh`; a new
  language in a GUI gets a floor of its own.
- Forgejo gates the merge. The GitHub mirror runs the macOS jobs on every
  branch, but its result never reaches the PR: look at the branch's runs
  there before merging (the Forgejo ci.yml's header). Only those runs cover
  macOS, so code that reads `/proc` or uses a Linux-only call or GNU flag
  needs a non-Linux path.

# Pull requests

- Titles take a `type(scope): summary` prefix, as `git log` shows (`feat`,
  `fix`, `ci`, `test`, `build`; scopes such as `gui`, `macos`, `asr`,
  `apply`). Width and description format: README, Development.
- Keep the description short: end state only, no list of commits. Name
  follow-ups there; the project files no forge issues for them.
- Push and merge a stack one PR at a time, in order: each push starts a CI
  run of its own.

# Standing decisions

- Concurrency is plain threads and blocking `ureq`, no async runtime, until
  something needs hundreds of connections or an async-only dependency. A
  browser has neither, so core's LLM calls are `async` over a `Wire`: a
  blocking one that is always ready natively (`llm::wire::now` runs it), and
  `fetch` in `web/`, whose worker polls the scan on its one thread.
- Core reads files through `disk`, which in a browser is the files the person
  opened: `std::fs` directly in code a scan or apply reaches fails there.
- The store is rusqlite with SQLite bundled; libsql and Turso were declined
  (scan and review share the store from separate processes).
- A file core or the CLI writes takes its directory by core's XDG rule
  (`store::state_dir_from`, `settings`, `asr::models`): an absolute `XDG_*`
  value wins, on macOS too, and an empty or relative one is ignored. Test
  it with the variable set.
- No real subtitle text goes in the repository: fixtures and the benchmark
  (`core/examples/bench`) use invented lines (README, Measuring a model).

# Known traps

- mpv's socket is `$XDG_RUNTIME_DIR/subcheck-mpv.sock`, so two builds run at
  once drive each other's mpv: give each its own `XDG_RUNTIME_DIR`, and a
  scratch store through `SUBCHECK_DB` or `XDG_STATE_HOME`.
- A test that mixes a tempdir's paths with fixed absolute ones depends on
  where `TMPDIR` sorts: put every path under the test's own directory.
- CI's fonts differ from a desktop's (the gui job installs DejaVu, macOS has
  its own): a GUI test that needs text to fit must make room, not assume it.

# README and docs

- `README.md` is the one committed doc. It opens with the commands; Install,
  Which one to use, The web app and the sections from Review through Apply
  are the user manual. A feature one program gets and another lacks goes in
  Which one to use's tables.
  Development holds the gates, the GUIs' guide, build and macOS download,
  and the merge rules; other contributor material goes there too.
- A workflow, script or config file gives its own why in its header, and the
  README points there rather than repeating it: one place per fact.
- `docs/` is gitignored, so nothing committed points into it.
- A change to a command, option, key, setting, output or build step updates
  the README section that describes it in the same PR. New material goes in
  its section, or a new one the command list links to, never a new doc file.

# Comments

- A comment may point at a README section or a PR number (`#N` here,
  `daveyutils#N` for work from before the repo split).
