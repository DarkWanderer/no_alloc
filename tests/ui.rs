//! Drives the built `cargo-no-alloc` binary against every fixture crate in
//! `tests/ui/<case>/`. Two assertions per case:
//!
//! - `expected.json`: the primary assertion. A normalized projection of
//!   `report.json` (spans stripped — a rendered span embeds an absolute
//!   toolchain path, which isn't portable across machines; the chain of
//!   `def_path`s plus the verdict kind/reason is the stable, meaningful
//!   part). This is what should catch a real regression.
//! - `expected.stderr`: a snapshot of the full rendered diagnostic output,
//!   including real spans. rustc renders stdlib notes with an absolute
//!   sysroot path, which varies by machine (`/home/you/.rustup/...` locally
//!   vs. `/home/runner/.rustup/...` on CI); [`diagnostic_only`] replaces the
//!   active `rustc --print sysroot` with a `<sysroot>` placeholder so the
//!   snapshot is portable. Re-bless with `NO_ALLOC_BLESS=1` when the
//!   toolchain changes and the rendered diagnostics genuinely differ.
//!
//! A case may also carry a `checker-args` file — checker flags, one per
//! line, prepended to the invocation — for a fixture whose subject is a
//! non-default checker configuration (see `strict_iterator`), and a
//! `checker-env` file — `NAME=value` per line, set after the harness's own
//! scrubbing — for a fixture whose subject is a refusal caused by the
//! caller's environment (see `refused_rustc_wrapper`). The exit code must be
//! 0 for a passing report and 1 otherwise, unless an `expected-exit` file
//! names another (a refusal or a failed build exits 2).
//!
//! Requires `cargo build --workspace` to have already produced
//! `cargo-no-alloc`/`no-alloc-driver` in `target/<profile>/` — a plain
//! `cargo test --workspace` does not build those binaries. Located via
//! `CARGO_MANIFEST_DIR` (this package *is* the workspace root) rather than
//! a `current_exe()` sibling-walk: some sandboxes place test binaries under
//! `target/<profile>/build/<pkg>/<hash>/out/`, not the usual
//! `target/<profile>/deps/`, which breaks a fixed "walk up two directories"
//! assumption.

#[path = "support/hermetic.rs"]
mod hermetic;

use hermetic::hermetic_checker;
use no_alloc_report::{Report, Verdict};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

static CHECKER_TEST_LOCK: Mutex<()> = Mutex::new(());

/// The active toolchain's sysroot (e.g.
/// `/home/you/.rustup/toolchains/nightly-2026-12-20-x86_64-unknown-linux-gnu`),
/// used to scrub machine-specific rustlib source paths out of diagnostic
/// snapshots. `rust-toolchain.toml` at the workspace root pins the channel,
/// so this resolves to the same toolchain `cargo-no-alloc` itself invokes.
fn sysroot() -> &'static str {
    static SYSROOT: OnceLock<String> = OnceLock::new();
    SYSROOT.get_or_init(|| {
        let output = Command::new("rustc")
            .arg("--print")
            .arg("sysroot")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .expect("run rustc --print sysroot");
        assert!(output.status.success(), "rustc --print sysroot failed");
        String::from_utf8(output.stdout)
            .expect("rustc sysroot output is UTF-8")
            .trim()
            .to_owned()
    })
}

/// Resolved relative to this test binary's own location first, because that
/// is the only thing that tracks whichever target directory actually built
/// the current run. `cargo llvm-cov` builds into `target/llvm-cov-target/`
/// but does not export a matching `CARGO_TARGET_DIR` to the test process, so
/// resolving from the env var alone silently picks up the stale,
/// uninstrumented copy an earlier `cargo build --workspace` left in plain
/// `target/debug/` — the fixtures then pass while exercising the wrong
/// binary and contributing no coverage at all.
///
/// Every ancestor is searched rather than a fixed number of levels, since
/// some sandboxes place test binaries under
/// `target/<profile>/build/<pkg>/<hash>/out/` instead of `target/<profile>/deps/`.
fn cargo_no_alloc_bin() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors() {
            let candidate = ancestor.join("cargo-no-alloc");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    // `PROFILE` is only available to build scripts, not regular crates, so
    // `debug_assertions` is the standard stand-in for "debug vs release".
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    target_dir().join(profile).join("cargo-no-alloc")
}

fn target_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("CARGO_TARGET_DIR") {
        return PathBuf::from(dir);
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("target")
}

fn ui_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ui")
}

/// Keeps only the rustc-emitted diagnostic text. Raw stderr also carries
/// cargo's own build-progress lines (`Compiling`/`Updating crates.io
/// index`/`Locking N packages`/`Finished`), which vary with local registry
/// cache state and would make the snapshot flaky for reasons that have
/// nothing to do with this tool's own output.
fn diagnostic_only(stderr: &str, case_dir: &Path) -> String {
    const CARGO_NOISE_PREFIXES: &[&str] = &[
        "Compiling",
        "Updating",
        "Locking",
        "Finished",
        "Adding",
        "Downloading",
        "Downloaded",
        "Fresh",
        "Blocking",
        "Removed",
        // Printed only when another job was still running at the moment a
        // multi-crate build failed, so it comes and goes with scheduling.
        "warning: build failed, waiting for other jobs to finish",
    ];
    let filtered = stderr
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !CARGO_NOISE_PREFIXES
                .iter()
                .any(|prefix| trimmed.starts_with(prefix))
                // The summary line names the absolute report path; its
                // content is asserted by `summary_line_ends_the_run`.
                && !is_summary_line(trimmed)
        })
        .collect::<Vec<_>>()
        .join("\n");
    scrub_case_dir(&filtered.replace(sysroot(), "<sysroot>"), case_dir)
}

fn is_summary_line(line: &str) -> bool {
    line.starts_with("no_alloc: ") && line.contains("; report: ")
}

/// Checker messages about the case's own configuration (a `.cargo/config.toml`
/// path, say) are absolute; like the sysroot, that prefix is machine-specific.
fn scrub_case_dir(text: &str, case_dir: &Path) -> String {
    let scrubbed = text.replace(&*case_dir.to_string_lossy(), "<case>");
    // Cargo's `--show-origin` prints the physical path, so a checkout reached
    // through a symlink would otherwise leave the real path in the snapshot.
    match case_dir.canonicalize() {
        Ok(real) if real != case_dir => scrubbed.replace(&*real.to_string_lossy(), "<case>"),
        _ => scrubbed,
    }
}

/// Stand-in for whatever host triple actually built this fixture.
/// `cargo-no-alloc` reads it from `rustc` and forces the checked build to
/// that target, so the raw value flips between an x86-64 and an AArch64
/// runner; the checker's own verdicts don't depend on it, so it's normalized
/// away here rather than pinned to one architecture.
const HOST_PLACEHOLDER: &str = "<host>";

/// Strips spans and the host-dependent target triple (see module doc) and
/// keeps `expected.json` deterministic regardless of iteration order.
fn normalize(mut report: Report, case_dir: &Path) -> Report {
    for error in &mut report.selection_errors {
        *error = scrub_case_dir(error, case_dir);
    }
    for root in &mut report.roots {
        match &mut root.verdict {
            Verdict::Violation { chain } | Verdict::Rejected { chain, .. } => {
                for frame in chain {
                    frame.span = None;
                }
            }
            Verdict::Pass | Verdict::NotInstantiated => {}
        }
        if let Some(environment) = &mut root.environment {
            environment.target_triple = HOST_PLACEHOLDER.to_owned();
        }
    }
    report
        .roots
        .sort_by(|a, b| (&a.root, &a.instance).cmp(&(&b.root, &b.instance)));
    report
}

/// Per-case checker flags, one per line, from an optional `checker-args`
/// file in the case directory. Every fixture runs under the checker's
/// default configuration unless it says otherwise — a case that needs a
/// non-default one (`--strict`, which rebuilds std) is stating
/// that as part of what it asserts, not as harness trivia.
fn checker_args(case_dir: &Path) -> Vec<String> {
    let path = case_dir.join("checker-args");
    let Ok(contents) = fs::read_to_string(path) else {
        return Vec::new();
    };
    contents
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Per-case environment, `NAME=value` per line, from an optional
/// `checker-env` file. For a case whose subject is a refusal caused by the
/// caller's environment (`RUSTC_WRAPPER`, ambient `RUSTFLAGS`): everything the
/// harness scrubs is scrubbed first, then these are set.
fn checker_env(case_dir: &Path) -> Vec<(String, String)> {
    let Ok(contents) = fs::read_to_string(case_dir.join("checker-env")) else {
        return Vec::new();
    };
    contents
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let (name, value) = line
                .split_once('=')
                .unwrap_or_else(|| panic!("checker-env line without `=`: {line}"));
            (name.trim().to_owned(), value.to_owned())
        })
        .collect()
}

/// The exit code a case must end with: from `expected-exit` if present, else
/// 0 for a passing report and 1 (findings) for a failing one.
fn expected_exit(case_dir: &Path, report: &Report) -> Result<i32, String> {
    match fs::read_to_string(case_dir.join("expected-exit")) {
        Ok(contents) => contents
            .trim()
            .parse()
            .map_err(|e| format!("expected-exit is not a number: {e}")),
        Err(_) => Ok(if report.is_success() { 0 } else { 1 }),
    }
}

fn run_case(bin: &Path, case_dir: &Path, bless: bool) -> Result<(), String> {
    let target_dir = case_dir.join("target/no-alloc");
    let _ = fs::remove_dir_all(&target_dir);

    let output = hermetic_checker(bin)
        .args(checker_args(case_dir))
        .arg("build")
        .current_dir(case_dir)
        // After the scrub in `hermetic_checker`, so a case that deliberately
        // sets one of the scrubbed variables (to exercise a refusal) is not
        // undone by it.
        .envs(checker_env(case_dir))
        .output()
        .map_err(|e| format!("failed to spawn cargo-no-alloc: {e}"))?;
    let stderr = diagnostic_only(&String::from_utf8_lossy(&output.stderr), case_dir);

    let report_path = target_dir.join("report.json");
    // A bless run must never manufacture expectations from a checker that
    // never ran. Without this guard a checker that aborts before producing a
    // report blesses every fixture to an empty verdict set plus the abort
    // message — which has happened: a `RUSTC_WRAPPER` collision made all 20
    // cases bail at once and the bless silently destroyed the whole suite.
    if bless && !report_path.is_file() {
        return Err(format!(
            "refusing to bless: the checker produced no {} (exit status {:?}); \
             fix the invocation before blessing.\n--- stderr ---\n{stderr}",
            report_path.display(),
            output.status.code(),
        ));
    }

    let expected_stderr_path = case_dir.join("expected.stderr");
    if bless {
        fs::write(&expected_stderr_path, &stderr)
            .map_err(|e| format!("writing expected.stderr: {e}"))?;
    } else if expected_stderr_path.is_file() {
        let expected = fs::read_to_string(&expected_stderr_path)
            .map_err(|e| format!("reading expected.stderr: {e}"))?;
        if expected.trim_end() != stderr.trim_end() {
            return Err(format!(
                "stderr mismatch (NO_ALLOC_BLESS=1 to update)\n--- expected ---\n{expected}\n--- actual ---\n{stderr}"
            ));
        }
    }

    let report = if report_path.is_file() {
        let raw =
            fs::read_to_string(&report_path).map_err(|e| format!("reading report.json: {e}"))?;
        serde_json::from_str(&raw).map_err(|e| format!("parsing report.json: {e}"))?
    } else {
        Report::default()
    };
    let expected_code = expected_exit(case_dir, &report)?;
    let normalized = normalize(report, case_dir);

    let expected_json_path = case_dir.join("expected.json");
    if bless {
        let mut json = serde_json::to_string_pretty(&normalized).map_err(|e| e.to_string())?;
        json.push('\n');
        fs::write(&expected_json_path, json).map_err(|e| format!("writing expected.json: {e}"))?;
    } else {
        let raw = fs::read_to_string(&expected_json_path).map_err(|e| {
            format!("missing expected.json ({e}); run with NO_ALLOC_BLESS=1 to create it")
        })?;
        let expected: Report =
            serde_json::from_str(&raw).map_err(|e| format!("parsing expected.json: {e}"))?;
        if expected != normalized {
            return Err(format!(
                "report.json mismatch (NO_ALLOC_BLESS=1 to update)\n--- expected ---\n{expected:#?}\n--- actual ---\n{normalized:#?}"
            ));
        }
    }

    if output.status.code() != Some(expected_code) {
        return Err(format!(
            "exit status {:?} doesn't match the expected exit code {expected_code}",
            output.status
        ));
    }

    Ok(())
}

#[test]
fn ui_matrix() {
    let _guard = CHECKER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let bin = cargo_no_alloc_bin();
    assert!(
        bin.is_file(),
        "cargo-no-alloc not found at {}; run `cargo build --workspace` first",
        bin.display()
    );

    let bless = std::env::var_os("NO_ALLOC_BLESS").is_some();
    let mut cases: Vec<PathBuf> = fs::read_dir(ui_dir())
        .expect("read tests/ui")
        .map(|e| e.expect("dir entry").path())
        .filter(|p| p.is_dir())
        .collect();
    cases.sort();
    assert!(!cases.is_empty(), "no fixtures found under tests/ui");

    let mut failures = Vec::new();
    for case_dir in cases {
        let name = case_dir.file_name().unwrap().to_string_lossy().into_owned();
        if let Err(msg) = run_case(&bin, &case_dir, bless) {
            failures.push(format!("[{name}] {msg}"));
        }
    }

    assert!(failures.is_empty(), "\n\n{}\n", failures.join("\n\n"));
}

/// The zero-footprint claim (docs/architecture/design.md, 'Why a cfg-gated tool attribute'):
/// `#[no_alloc_check::no_alloc]` on stable, with no checker involved at all,
/// must compile clean — no `feature(register_tool)` residue, no restriction on
/// what the function actually does. Uses `direct_alloc` deliberately: a
/// function the checker *would* flag, to prove the marker imposes nothing
/// outside the checker build.
#[test]
fn stable_build_has_zero_footprint() {
    let case_dir = ui_dir().join("direct_alloc");
    let target_dir = case_dir.join("target/stable-check");
    let _ = fs::remove_dir_all(&target_dir);

    let output = Command::new("cargo")
        .arg("+stable")
        .arg("build")
        .arg("--target-dir")
        .arg(&target_dir)
        .current_dir(&case_dir)
        // Under `cargo llvm-cov` these carry `-Cinstrument-coverage`, so the
        // stable toolchain's build scripts would write raw profiles in its
        // own LLVM's format, which the pinned nightly's `llvm-profdata`
        // cannot merge once stable moves to a newer LLVM. The check is about
        // an ordinary stable build, which has none of them.
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("LLVM_PROFILE_FILE")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .output();

    let output = match output {
        Ok(o) => o,
        Err(e) => {
            eprintln!(
                "skipping stable_build_has_zero_footprint: failed to spawn `cargo +stable`: {e}"
            );
            return;
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("toolchain 'stable") {
            eprintln!("skipping stable_build_has_zero_footprint: no stable toolchain installed");
            return;
        }
        panic!(
            "cargo +stable build failed for an annotated crate; the marker should be zero-footprint on stable:\n{stderr}"
        );
    }

    let _ = fs::remove_dir_all(&target_dir);
}

fn checker(case: &str, args: &[&str]) -> std::process::Output {
    hermetic_checker(cargo_no_alloc_bin())
        .args(args)
        .current_dir(ui_dir().join(case))
        .output()
        .expect("run cargo-no-alloc")
}

#[test]
fn cached_warn_only_does_not_hide_strict_failure() {
    let _guard = CHECKER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let warning = checker("direct_alloc", &["--warn-only", "--", "build"]);
    assert!(
        warning.status.success(),
        "{}",
        String::from_utf8_lossy(&warning.stderr)
    );
    let report_path = ui_dir().join("direct_alloc/target/no-alloc/report.json");
    let warning_report = fs::read(&report_path).unwrap();
    let strict = checker("direct_alloc", &["--", "build"]);
    assert_eq!(strict.status.code(), Some(1));
    assert_eq!(warning_report, fs::read(&report_path).unwrap());
    let report: Report = serde_json::from_reader(fs::File::open(report_path).unwrap()).unwrap();
    assert!(!report.is_success());
}

/// A second run must not find its workspace units fresh: the driver would
/// never run on them, and their roots would silently drop out of a report
/// that still exits 0. `cargo clean --workspace` alone only clears the dev
/// profile, so this pins the non-default profiles too.
#[test]
fn rerun_rechecks_non_default_profiles() {
    let _guard = CHECKER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let report_path = ui_dir().join("pure_arith/target/no-alloc/report.json");
    for profile in [&["--release"][..], &["--profile", "release"][..]] {
        for _ in 0..2 {
            let mut args = vec!["--", "build"];
            args.extend_from_slice(profile);
            let output = checker("pure_arith", &args);
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let report: Report =
                serde_json::from_reader(fs::File::open(&report_path).unwrap()).unwrap();
            assert!(
                !report.roots.is_empty(),
                "{profile:?}: a rerun reported no roots, so the driver did not run"
            );
        }
    }
}

#[test]
fn unmatched_and_non_function_roots_are_reported() {
    let _guard = CHECKER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let selected = checker(
        "pure_arith",
        &["--root", "pure_arith::selected", "--", "build"],
    );
    assert!(selected.status.success());
    let selected_report: Report = serde_json::from_reader(
        fs::File::open(ui_dir().join("pure_arith/target/no-alloc/report.json")).unwrap(),
    )
    .unwrap();
    assert!(selected_report
        .roots
        .iter()
        .any(|root| root.root == "pure_arith::selected"));

    let unmatched = checker("pure_arith", &["--root", "missing::root", "--", "build"]);
    assert_eq!(unmatched.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&unmatched.stderr).contains("did not match any item"));

    let non_function = checker(
        "pure_arith",
        &["--root", "pure_arith::VALUE", "--", "build"],
    );
    assert_eq!(non_function.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&non_function.stderr).contains("is not a function"));

    let warning = checker(
        "pure_arith",
        &["--warn-only", "--root", "missing::root", "--", "build"],
    );
    assert!(warning.status.success());
}

#[test]
fn rejects_check_and_forwards_test_runner_arguments() {
    let _guard = CHECKER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(
        checker("pure_arith", &["--", "check"]).status.code(),
        Some(2),
        "a usage error did not complete the check"
    );
    let test = checker("pure_arith", &["--", "test", "--", "--list"]);
    assert!(
        test.status.success(),
        "{}",
        String::from_utf8_lossy(&test.stderr)
    );
}

/// Tracing is off by default, so stderr is the only place the reason shows.
#[test]
fn a_bare_driver_run_says_what_is_missing() {
    let output = hermetic_checker(cargo_no_alloc_bin().with_file_name("no-alloc-driver"))
        .env("LD_LIBRARY_PATH", format!("{}/lib", sysroot()))
        .output()
        .expect("run no-alloc-driver");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("missing rustc invocation"), "{stderr}");
}

/// Cargo builds tests under `panic=unwind` whatever the profile says, which
/// used to reject every `Assert` and every unwrap. With panic paths out of
/// scope by default (docs/architecture/guarantees.md, 'Why panic paths are out of scope by
/// default'), the test build of code that indexes, unwraps and iterates is
/// checkable and passes like the ordinary build.
#[test]
fn test_mode_checks_panicking_code_by_default() {
    let _guard = CHECKER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let output = checker("panic_out_of_scope", &["--", "test", "--", "--list"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Report = serde_json::from_reader(
        fs::File::open(ui_dir().join("panic_out_of_scope/target/no-alloc/report.json")).unwrap(),
    )
    .unwrap();
    assert!(!report.roots.is_empty(), "{report:#?}");
    assert!(
        report
            .roots
            .iter()
            .all(|root| matches!(root.verdict, Verdict::Pass)),
        "{report:#?}"
    );
}

#[test]
fn cargo_external_subcommand_argv_is_supported() {
    let _guard = CHECKER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = std::env::var_os("PATH").unwrap_or_default();
    let joined = std::env::join_paths(
        std::iter::once(target_dir().join(if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }))
        .chain(std::env::split_paths(&path)),
    )
    .unwrap();
    let output = hermetic_checker(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["no-alloc", "--", "build"])
        .current_dir(ui_dir().join("pure_arith"))
        .env("PATH", joined)
        .output()
        .expect("run cargo no-alloc");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn environment_interfaces_encoded_flags_and_all_crates_work() {
    let _guard = CHECKER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // The variables below are the point of this test, so they are set after
    // the scrub (`CARGO_ENCODED_RUSTFLAGS` is one of the scrubbed ones).
    let environment = hermetic_checker(cargo_no_alloc_bin())
        .args(["--", "build"])
        .current_dir(ui_dir().join("direct_alloc"))
        .env("NO_ALLOC_WARN_ONLY", "1")
        .env("NO_ALLOC_ROOTS", "direct_alloc::root")
        .env("CARGO_ENCODED_RUSTFLAGS", "-C\x1fdebuginfo=0")
        .output()
        .expect("run cargo-no-alloc with environment interfaces");
    assert!(
        environment.status.success(),
        "{}",
        String::from_utf8_lossy(&environment.stderr)
    );

    let all_crates = checker("pure_arith", &["--all-crates", "--", "build"]);
    assert!(
        all_crates.status.success(),
        "{}",
        String::from_utf8_lossy(&all_crates.stderr)
    );
}

/// `pure_arith`'s `--all-crates` case above only proves the flag doesn't
/// *break* a build with no non-workspace markers to find — it would pass
/// identically if `--all-crates` were a silent no-op (docs/architecture/design.md, 'Why
/// roots are discovered at mono sites' flags this gap explicitly). This test
/// proves the flag actually changes what gets instrumented: `all_crates_marker`
/// depends on `all_crates_dep` (a sibling fixture, not a member of
/// `all_crates_marker`'s own single-crate workspace) whose `#[no_alloc]` marker
/// allocates. `ui_matrix` already covers the default-flags run
/// (`all_crates_marker/expected.json` records zero checked roots); this covers
/// the `--all-crates` run finding it.
#[test]
fn all_crates_flag_instruments_non_workspace_markers() {
    let _guard = CHECKER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let default_flags = checker("all_crates_marker", &["--", "build"]);
    assert!(
        default_flags.status.success(),
        "{}",
        String::from_utf8_lossy(&default_flags.stderr)
    );
    let default_report: Report = serde_json::from_reader(
        fs::File::open(ui_dir().join("all_crates_marker/target/no-alloc/report.json")).unwrap(),
    )
    .unwrap();
    assert!(
        default_report.roots.is_empty(),
        "expected the non-workspace marker to be silently unchecked without --all-crates: {default_report:#?}"
    );

    let all_crates = checker("all_crates_marker", &["--all-crates", "--", "build"]);
    assert_eq!(all_crates.status.code(), Some(1));
    let all_crates_report: Report = serde_json::from_reader(
        fs::File::open(ui_dir().join("all_crates_marker/target/no-alloc/report.json")).unwrap(),
    )
    .unwrap();
    assert!(
        all_crates_report
            .roots
            .iter()
            .any(|root| root.root == "all_crates_dep::dep_allocates"
                && matches!(root.verdict, Verdict::Violation { .. })),
        "expected --all-crates to catch the non-workspace marker: {all_crates_report:#?}"
    );
}

#[test]
fn multi_crate_report_is_deterministic() {
    let _guard = CHECKER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let first = checker("multi_crate", &["--", "build"]);
    assert!(first.status.success());
    let report_path = ui_dir().join("multi_crate/target/no-alloc/report.json");
    let first_report = fs::read(&report_path).unwrap();

    let second = checker("multi_crate", &["--", "build"]);
    assert!(second.status.success());
    assert_eq!(first_report, fs::read(report_path).unwrap());
}

/// The run ends with the checker's own summary naming the report, not with
/// Cargo's exit status, when the only failure is a finding.
#[test]
fn summary_line_ends_the_run() {
    let _guard = CHECKER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for (case, code, summary) in [
        (
            "direct_alloc",
            1,
            "no_alloc: 1 finding(s) in 1 checked root instance(s)",
        ),
        (
            "pure_arith",
            0,
            "no_alloc: 0 finding(s) in 1 checked root instance(s)",
        ),
    ] {
        let output = checker(case, &["--", "build"]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(code), "{stderr}");
        let report_path = ui_dir().join(case).join("target/no-alloc/report.json");
        assert_eq!(
            stderr.lines().last(),
            Some(&*format!("{summary}; report: {}", report_path.display())),
            "{stderr}"
        );
        assert!(!stderr.contains("exited with"), "{stderr}");
    }
}

/// Run from a member, the report goes where Cargo's own output goes: the
/// workspace's target directory, not one under the member.
#[test]
fn workspace_member_run_reports_in_the_workspace_target_dir(
) -> Result<(), Box<dyn std::error::Error>> {
    let _guard = CHECKER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let workspace = ui_dir().join("multi_crate");
    let report_path = workspace.join("target/no-alloc/report.json");
    let _ = fs::remove_file(&report_path);
    let _ = fs::remove_dir_all(workspace.join("a/target"));
    let output = hermetic_checker(cargo_no_alloc_bin())
        .args(["--", "build", "-p", "multi_a"])
        .current_dir(workspace.join("a"))
        .output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(!workspace.join("a/target").exists(), "{stderr}");
    let report: Report = serde_json::from_reader(fs::File::open(&report_path)?)?;
    assert!(
        report
            .roots
            .iter()
            .any(|root| root.root == "multi_a::root_a"),
        "{report:#?}"
    );
    assert!(
        stderr.ends_with(&format!("; report: {}\n", report_path.display())),
        "{stderr}"
    );
    Ok(())
}
