//! The binary builds, runs, knows its name and version, and says where its files are.

use std::process::Command;

/// The commit checked out where this was built, in full, as cli/build.rs asks git for it: when
/// this package is `cli/` of a repository git can read. `None` in a source tree without one.
fn checked_out() -> Option<String> {
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .ok()?;
        let said = String::from_utf8(out.stdout).ok()?;
        out.status.success().then(|| said.trim_end().to_string())
    };
    (git(&["rev-parse", "--show-prefix"])? == "cli/").then(|| git(&["rev-parse", "HEAD"]))?
}

#[test]
fn prints_its_version_and_in_a_checkout_the_commit_it_was_built_from() {
    let out = Command::new(env!("CARGO_BIN_EXE_subcheck"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success());
    let said = String::from_utf8_lossy(&out.stdout);
    let version = format!("subcheck {}", env!("CARGO_PKG_VERSION"));
    let Some(commit) = checked_out() else {
        assert_eq!(said, format!("{version}\n"));
        return;
    };
    // The commit's short name, as long as git made it: 7 characters or more of the full one.
    let short = said
        .strip_prefix(&format!("{version} ("))
        .and_then(|rest| rest.strip_suffix(")\n"))
        .unwrap_or_else(|| panic!("{said:?} names no commit; {commit} is checked out"));
    assert!(short.len() >= 7 && commit.starts_with(short), "{said:?}");
}

/// The last lines of `subcheck --help` in the environment `vars` and no other, but for where a
/// build under coverage writes its counts: with that unset they would land in the source tree.
fn files_help(vars: &[(&str, &str)]) -> String {
    let profile = std::env::var_os("LLVM_PROFILE_FILE").map(|file| ("LLVM_PROFILE_FILE", file));
    let out = Command::new(env!("CARGO_BIN_EXE_subcheck"))
        .arg("--help")
        .env_clear()
        .envs(profile)
        .envs(vars.iter().copied())
        .output()
        .unwrap();
    assert!(out.status.success());
    let help = String::from_utf8_lossy(&out.stdout);
    let (_, files) = help.split_once("\nFiles:\n").expect("a Files section");
    files.to_string()
}

#[test]
fn help_ends_with_where_the_database_and_the_settings_file_are() {
    // By core's rule: under an absolute XDG_* directory when there is one.
    assert_eq!(
        files_help(&[
            ("HOME", "/h"),
            ("XDG_STATE_HOME", "/x/state"),
            ("XDG_CONFIG_HOME", "/x/config"),
        ]),
        "  The database is /x/state/subcheck/subcheck.db; SUBCHECK_DB names another.\n  \
         The settings file is /x/config/subcheck/config.toml; SUBCHECK_CONFIG names another.\n"
    );
    // Named by its variable, each says so.
    assert_eq!(
        files_help(&[
            ("HOME", "/h"),
            ("SUBCHECK_DB", "/d/findings.db"),
            ("SUBCHECK_CONFIG", "/d/settings.toml"),
        ]),
        "  The database is /d/findings.db, as SUBCHECK_DB says.\n  \
         The settings file is /d/settings.toml, as SUBCHECK_CONFIG says.\n"
    );
    // With nowhere to look, help is still help.
    assert_eq!(
        files_help(&[("SUBCHECK_DB", "relative.db")]),
        "  The database is nowhere: SUBCHECK_DB must be an absolute path.\n  \
         The settings file is nowhere: HOME is not set to an absolute path.\n"
    );
}
