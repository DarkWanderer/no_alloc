//! Turning fragments into a report, tainting it when the run cannot be
//! trusted, saying so on stderr, and deciding how the run ends.

use crate::cli::{StdMode, GUARANTEES_URL};
use anyhow::{bail, Context, Result};
use no_alloc_report::{PanicStrategy, Report, ReportFragment, Verdict};
use std::collections::{BTreeSet, HashSet};
use std::fs::{self, File};
use std::path::Path;
use std::process::{ExitCode, ExitStatus};

/// How a run ended, as CI sees it. Each variant is exactly one exit code
/// (docs/reference/usage.md, 'Exit codes'), so a script can tell "the code
/// allocates" from "the tool could not run".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Checked; no findings, or findings downgraded by `--warn-only`.
    Clean,
    /// A root reaches the allocator, or a root was rejected.
    Findings,
    /// The check did not complete: usage error, refused environment or
    /// configuration, a build that failed for another reason, or a report
    /// that could not be read or written.
    Incomplete,
}

impl Outcome {
    /// The only place an outcome becomes a number.
    pub const fn exit_code(self) -> u8 {
        match self {
            Self::Clean => 0,
            Self::Findings => 1,
            Self::Incomplete => 2,
        }
    }
}

impl From<Outcome> for ExitCode {
    fn from(outcome: Outcome) -> Self {
        Self::from(outcome.exit_code())
    }
}

/// How a run that reached the report ended, with what the summary line
/// needs to say about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Finish {
    Clean,
    Findings,
    /// Cargo failed for a reason other than the driver's own findings.
    BuildFailed(ExitStatus),
    MixedSysroot,
}

impl Finish {
    pub(crate) fn outcome(self) -> Outcome {
        match self {
            Self::Clean => Outcome::Clean,
            Self::Findings => Outcome::Findings,
            Self::BuildFailed(_) | Self::MixedSysroot => Outcome::Incomplete,
        }
    }
}

/// Root instances with a `Violation` or `Rejected` verdict: the only thing
/// the driver turns into a compile error (outside `--warn-only`).
fn failing_instances(report: &Report) -> usize {
    report
        .roots
        .iter()
        .filter(|root| {
            matches!(
                root.verdict,
                Verdict::Violation { .. } | Verdict::Rejected { .. }
            )
        })
        .count()
}

/// Decides the finish from the merged report *before* any taint is added,
/// so the wrapper's own taints are not mistaken for findings.
///
/// A failed Cargo run is attributed to findings only when the driver had a
/// failing verdict to stop the build on, which it does only outside
/// `--warn-only`. Anything else (a compile error, a failing build script or
/// test, a link error) left the check unfinished, even when other roots
/// already have verdicts: a build that failed for another reason must never
/// read as "no findings".
pub(crate) fn classify(
    report: &Report,
    cargo_status: ExitStatus,
    mixed_sysroot: bool,
    warn_only: bool,
) -> Finish {
    if mixed_sysroot {
        Finish::MixedSysroot
    } else if !cargo_status.success() {
        if !warn_only && failing_instances(report) > 0 {
            Finish::Findings
        } else {
            Finish::BuildFailed(cargo_status)
        }
    } else if warn_only || report.is_success() {
        Finish::Clean
    } else {
        Finish::Findings
    }
}

/// The counts the summary line states, taken before any taint so a taint is
/// not counted as a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tally {
    /// Failing root instances plus rejected root selections.
    findings: usize,
    /// Root instances that received a verdict.
    checked: usize,
}

impl Tally {
    pub(crate) fn of(report: &Report) -> Self {
        Self {
            findings: failing_instances(report) + report.selection_errors.len(),
            checked: report
                .roots
                .iter()
                .filter(|root| !matches!(root.verdict, Verdict::NotInstantiated))
                .count(),
        }
    }
}

/// The last line of every run that produced a report.
pub(crate) fn summary_line(finish: Finish, tally: Tally, report_path: &Path) -> String {
    let Tally { findings, checked } = tally;
    let counts = format!("{findings} finding(s) in {checked} checked root instance(s)");
    let path = report_path.display();
    match finish {
        Finish::Clean | Finish::Findings => format!("no_alloc: {counts}; report: {path}"),
        Finish::BuildFailed(status) => format!(
            "no_alloc: check incomplete, Cargo exited with {status}; {counts}; report: {path}"
        ),
        Finish::MixedSysroot => format!(
            "no_alloc: check incomplete, mixed-sysroot panic strategy; {counts}; report: {path}"
        ),
    }
}

/// The last line of a run refused after it recorded the refusal.
pub(crate) fn refused_summary_line(report_path: &Path) -> String {
    format!(
        "no_alloc: check incomplete, run refused; report: {}",
        report_path.display()
    )
}

// Printed unconditionally (not just under --warn-only) because a clean exit
// with zero roots checked is not a passing result, just an unverified one —
// see `docs/reference/usage.md`'s "By default only workspace members are instrumented".
// Also the message when roots were found but none was instantiated: those
// report `not_instantiated`, which is success without a verdict.
pub(crate) const ZERO_ROOTS_WARNING: &str = "no_alloc checked 0 root instances \
— nothing was analyzed. This usually means either no `#[no_alloc]` marker \
was reached while building, every marked generic function was never \
instantiated (reported `not_instantiated`), or the marker lives in a crate \
outside the workspace (pass --all-crates to instrument it).";

/// Records why the run is being refused in `report.json`, then returns the
/// error to bail with. The stale report is already gone by the time any
/// refusal can happen, so without this a consumer reading the file would find
/// either nothing or, worse, nothing distinguishing "refused" from "never
/// ran"; the persisted report is what keeps every refusal path consistent
/// with the configuration refusals.
pub(crate) fn refuse(report_path: &Path, reason: String) -> anyhow::Error {
    match rejected_report(vec![reason.clone()]).write_to_file(report_path) {
        Ok(()) => anyhow::anyhow!(reason),
        Err(error) => anyhow::Error::new(error).context(format!(
            "failed to record the refusal in report.json: {reason}"
        )),
    }
}

/// Whether the build the driver just ran mixes an immediate-abort crate
/// with a standard library that was not rebuilt to match.
///
/// What makes an observed `ImmediateAbort` strategy safe is that the
/// sysroot was rebuilt *in this build* — which is what `--build-std` does:
/// Cargo applies the same profile and the same `RUSTFLAGS` to those units
/// too. So `--build-std` with the strategy set by hand (the manifest, a
/// `config.toml`, `--profile`) is coherent and not flagged; only an
/// immediate-abort crate built against the untouched precompiled sysroot
/// is a mix worth rejecting.
///
/// `any_immediate_abort` comes from scanning the raw fragments
/// (`aggregate`), not from `report.panic_strategy`: the merged field goes to
/// `None` on any disagreement between fragments, which would silently hide
/// exactly the mix this check exists to catch (a target-specific config
/// selecting the strategy for the checked crate while a wrapped host unit
/// compiles under something else).
pub(crate) fn mixed_sysroot_panic_strategy(std_mode: StdMode, any_immediate_abort: bool) -> bool {
    !std_mode.rebuilds_std() && any_immediate_abort
}

/// Marks a report so that `Report::is_success()` says `false` on it, the
/// instant a mixed sysroot is detected — before the report is written to
/// disk. Without this, `report.json` could show every root passing (a
/// trivial function has no reason to care what std's panic strategy is)
/// while the process that produced it exits nonzero: a tool reading the
/// file directly, rather than this process's own exit code, would see a
/// false success. `selection_errors` is the existing channel for "this
/// report should not be trusted as-is" (already used for an unmatched
/// `--root`), so this reuses it rather than adding a second one.
pub(crate) fn taint_report_for_mixed_sysroot(report: &mut Report, mixed_sysroot: bool) {
    if mixed_sysroot {
        report.selection_errors.push(
            "this build compiled under `-Cpanic=immediate-abort` without rebuilding the \
             standard library (`--build-std`); every verdict above was produced against a \
             sysroot whose panic runtime does not match the strategy claimed"
                .to_owned(),
        );
    }
}

/// A report that records why the run was refused, so `is_success()` is
/// false for anyone reading the persisted file.
pub(crate) fn rejected_report(mut reasons: Vec<String>) -> Report {
    reasons.sort();
    reasons.dedup();
    Report {
        selection_errors: reasons,
        ..Report::default()
    }
}

/// A Cargo failure can stop the build before every wrapped unit was
/// compiled, so the fragments on disk may cover only part of it. When
/// nothing else already marks the report as failing, say so in the
/// persisted file — not only in this process's exit code — so a consumer
/// reading `report.json` cannot take a partial run for a passing one.
pub(crate) fn taint_report_for_failed_build(report: &mut Report, cargo_succeeded: bool) {
    if !cargo_succeeded && report.is_success() {
        report.selection_errors.push(
            "Cargo did not complete the build, so some roots may never have been checked"
                .to_owned(),
        );
    }
}

/// What [`aggregate`] learned from the fragments.
pub(crate) struct Aggregated {
    pub(crate) report: Report,
    /// Whether any verdict-bearing fragment observed `ImmediateAbort`,
    /// answered from the raw fragments because the merged report cannot say.
    pub(crate) any_immediate_abort: bool,
}

/// `Report::merge`'s agreed-strategy answer is the right thing for
/// `report.json` to state (docs/reference/usage.md, 'Mixed-sysroot guards') — it is
/// silent rather than guessing when fragments disagree. It is the wrong
/// question for this wrapper's own safety net, though: a target-specific
/// `.cargo/config.toml` can compile the checked crate under `ImmediateAbort`
/// while a wrapped host unit (a build script with a checked root of its own)
/// compiles under `Unwind`, and the disagreement collapses the merged strategy
/// to `None` — silently clearing the one signal `mixed_sysroot_panic_strategy`
/// needs to catch exactly that case. So this is answered directly from the
/// fragments, before merging can lose it: "did *any* verdict-bearing fragment
/// observe `ImmediateAbort`", regardless of what the others said.
pub(crate) fn aggregate(fragment_dir: &Path, requested: &BTreeSet<String>) -> Result<Aggregated> {
    let mut reports = Vec::new();
    let mut matched = HashSet::new();
    if fragment_dir.is_dir() {
        let mut entries: Vec<_> = fs::read_dir(fragment_dir)?.collect::<std::io::Result<_>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if entry.path().extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let fragment: ReportFragment = serde_json::from_reader(File::open(entry.path())?)
                .with_context(|| format!("failed to parse {}", entry.path().display()))?;
            matched.extend(fragment.matched_root_specs);
            reports.push(fragment.report);
        }
    }
    let any_immediate_abort = reports.iter().any(|report| {
        report.checked_an_instance() && report.panic_strategy == Some(PanicStrategy::ImmediateAbort)
    });
    let mut report = Report::merge(reports);
    for root in requested {
        if !matched.contains(root) {
            report.selection_errors.push(format!(
                "requested root `{root}` did not match any item in the build"
            ));
        }
    }
    report.selection_errors.sort();
    report.selection_errors.dedup();
    Ok(Aggregated {
        report,
        any_immediate_abort,
    })
}

/// Refuses the run if configuration reported reasons it cannot be checked
/// faithfully: records them in `report.json` (not only on stderr, the same
/// way a mixed sysroot is) and bails before anything is built.
pub(crate) fn refuse_configuration(report_path: &Path, rejections: Vec<String>) -> Result<()> {
    if rejections.is_empty() {
        return Ok(());
    }
    let report = rejected_report(rejections);
    report
        .write_to_file(report_path)
        .context("failed to write final report.json")?;
    for error in &report.selection_errors {
        eprintln!("error: {error}");
    }
    bail!("this build's configuration cannot be checked faithfully; nothing was built");
}

/// Printed as the run's error, after the report is written, when a mixed
/// sysroot is detected.
const MIXED_SYSROOT_ERROR: &str = "this build compiled with `-Cpanic=immediate-abort` \
against the precompiled standard library, which carries its own panic runtime — so the \
report's verdicts would claim panic paths that lower to `abort` when std's do not. Pass \
`--strict`, which applies the strategy to both halves, or `--build-std` if you are setting \
the strategy yourself";

/// Everything after the build: classify, taint, record, report, and return
/// the outcome.
///
/// The order is load-bearing. `classify` and the tally read the report
/// before any taint, so a taint is never counted as a finding.
/// `taint_report_for_failed_build` only adds its line if the report still
/// `is_success()`, so it must run after the mixed sysroot taint; both go in
/// before the write, so the file and the exit code agree; and the write
/// precedes the stderr summary so the path it names exists.
pub(crate) fn finalize(
    mut report: Report,
    report_path: &Path,
    cargo_status: ExitStatus,
    mixed_sysroot: bool,
    warn_only: bool,
) -> Result<Outcome> {
    let finish = classify(&report, cargo_status, mixed_sysroot, warn_only);
    let tally = Tally::of(&report);
    // The pre-flight guard reads the environment, and the strategy can also
    // arrive from the manifest (`cargo-features = ["panic-immediate-abort"]`
    // plus a profile), `config.toml`, or `--profile`. The mixed-sysroot check
    // asks the build itself: the driver recorded the strategy rustc actually
    // used, so a mixed configuration is caught however it was selected.
    //
    // Recorded into `selection_errors` before the report is written, not
    // just reported on stderr: `Report::is_success()` would otherwise say
    // `true` for a persisted `report.json` whose roots all passed, even
    // though those verdicts were produced against a sysroot that was never
    // rebuilt to match. A tool reading the file directly (rather than this
    // process's own exit code) needs the taint to be in the artifact.
    taint_report_for_mixed_sysroot(&mut report, mixed_sysroot);
    taint_report_for_failed_build(&mut report, cargo_status.success());
    // Persisted like the taints above, but as a warning: the exit code stays
    // 0 (a workspace may legitimately have no markers), yet a reader of
    // `report.json` alone must not take `roots: []`, or a list of roots that
    // were never instantiated, for a verified pass. Skipped when Cargo
    // failed: the failure already explains the missing roots, and the
    // warning's guesses would point the user away from it.
    let zero_roots = !report.checked_an_instance() && cargo_status.success();
    if zero_roots {
        report.warnings.push(ZERO_ROOTS_WARNING.to_owned());
    }
    report
        .write_to_file(report_path)
        .context("failed to write final report.json")?;
    // Only a clean finish can carry selection errors that `--warn-only`
    // downgraded; every other finish fails on them.
    let severity = if finish == Finish::Clean {
        "warning"
    } else {
        "error"
    };
    for error in &report.selection_errors {
        eprintln!("{severity}: {error}");
    }
    // Every persisted warning, the zero-roots one included (pushed above
    // only when Cargo succeeded): each is a silent-pass hazard that exits 0
    // and looks identical to "everything checked out" unless called out here.
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    // A mixed sysroot invalidates the very mechanism `--warn-only` relies on
    // to interpret results, so unlike an ordinary finding it is never
    // downgraded to a warning.
    if finish == Finish::MixedSysroot {
        eprintln!("error: {MIXED_SYSROOT_ERROR} (see {GUARANTEES_URL})");
    }
    eprintln!("{}", summary_line(finish, tally, report_path));
    Ok(finish.outcome())
}

#[cfg(test)]
mod tests {
    use super::*;
    use no_alloc_report::{Environment, RootVerdict};

    #[test]
    fn aggregate_detects_immediate_abort_even_when_fragments_disagree() -> Result<()> {
        // The P1 scenario: a target-specific config selects immediate-abort
        // for the checked crate, while a wrapped host unit (a build script
        // with a checked root of its own) compiles under something else.
        // `Report::merge` correctly calls that disagreement `None` for
        // `report.json`'s own sake — but `aggregate`'s second return value
        // must still see the `ImmediateAbort` fragment, or the safety net in
        // `run` never fires.
        let directory = std::env::temp_dir().join(format!(
            "cargo_no_alloc_aggregate_conflict_{}_{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&directory)?;
        let root = |name: &str, panic_strategy| RootVerdict {
            root: name.to_owned(),
            instance: name.to_owned(),
            verdict: Verdict::Pass,
            environment: Some(Environment {
                panic_strategy,
                panic_paths: no_alloc_report::PanicPaths::Checked,
                opt_level: "No".into(),
                mir_opt_level: 1,
                overflow_checks: false,
                debug_assertions: false,
                target_triple: "x86_64-unknown-linux-gnu".into(),
                rustc_version: "1.101.0-nightly".into(),
                all_crates: false,
                build_std: true,
            }),
        };
        ReportFragment {
            report: Report {
                roots: vec![root("target::checked", PanicStrategy::ImmediateAbort)],
                panic_strategy: Some(PanicStrategy::ImmediateAbort),
                ..Report::default()
            },
            matched_root_specs: vec![],
        }
        .write_to_file(&directory.join("target.json"))?;
        ReportFragment {
            report: Report {
                roots: vec![root("build_script::checked", PanicStrategy::Unwind)],
                panic_strategy: Some(PanicStrategy::Unwind),
                ..Report::default()
            },
            matched_root_specs: vec![],
        }
        .write_to_file(&directory.join("host.json"))?;

        let Aggregated {
            report,
            any_immediate_abort,
        } = aggregate(&directory, &BTreeSet::new())?;
        // The report itself is silent about the disagreement, as designed...
        assert_eq!(report.panic_strategy, None);
        assert_eq!(report.roots.len(), 2);
        assert_ne!(report.roots[0].environment, report.roots[1].environment);
        assert!(report.selection_errors.is_empty());
        // ...but the safety-net signal still catches the mix.
        assert!(any_immediate_abort);
        assert!(mixed_sysroot_panic_strategy(
            StdMode::Precompiled,
            any_immediate_abort
        ));

        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[test]
    fn taint_report_for_mixed_sysroot_flips_is_success() {
        // The scenario this exists for: a trivial root that would pass
        // under any panic strategy, so nothing about the traversal itself
        // objects — but the sysroot claim is untrustworthy, and a reader of
        // `report.json` alone (not this process's exit code) needs that to
        // show up in the file.
        let passing = Report {
            roots: vec![RootVerdict {
                root: "a".into(),
                instance: "a".into(),
                verdict: Verdict::Pass,
                environment: Some(Environment {
                    panic_strategy: PanicStrategy::ImmediateAbort,
                    panic_paths: no_alloc_report::PanicPaths::Checked,
                    opt_level: "No".into(),
                    mir_opt_level: 1,
                    overflow_checks: false,
                    debug_assertions: false,
                    target_triple: "x86_64-unknown-linux-gnu".into(),
                    rustc_version: "1.101.0-nightly".into(),
                    all_crates: false,
                    build_std: true,
                }),
            }],
            panic_strategy: Some(PanicStrategy::ImmediateAbort),
            ..Report::default()
        };
        assert!(passing.is_success());

        let mut tainted = passing.clone();
        taint_report_for_mixed_sysroot(&mut tainted, true);
        assert!(!tainted.is_success());
        assert_eq!(tainted.selection_errors.len(), 1);

        // Not tainted when the sysroot isn't mixed: a coherent report is
        // left exactly as `aggregate` produced it.
        let mut untouched = passing.clone();
        taint_report_for_mixed_sysroot(&mut untouched, false);
        assert_eq!(untouched, passing);
    }

    #[test]
    fn mixed_sysroot_is_flagged_only_without_build_std() {
        // The dangerous case: crate compiled immediate-abort, sysroot left
        // precompiled (manifest/config selected the strategy, `--build-std`
        // was not passed).
        assert!(mixed_sysroot_panic_strategy(StdMode::Precompiled, true));
        // `--build-std` rebuilds the sysroot under the same flags, so the
        // same observation is coherent once it is set.
        assert!(!mixed_sysroot_panic_strategy(StdMode::BuildStd, true));
        assert!(!mixed_sysroot_panic_strategy(StdMode::Strict, true));
        // Nothing observed has nothing to be mixed with.
        assert!(!mixed_sysroot_panic_strategy(StdMode::Precompiled, false));
    }

    #[test]
    fn zero_roots_warning_names_the_likely_causes() {
        assert!(ZERO_ROOTS_WARNING.contains("--all-crates"));
        assert!(ZERO_ROOTS_WARNING.contains("not_instantiated"));
        assert!(ZERO_ROOTS_WARNING.contains("0 root instances"));
        // Printed with a `warning:` prefix and persisted without one.
        assert!(!ZERO_ROOTS_WARNING.starts_with("warning:"));
    }

    #[test]
    fn aggregate_ignores_non_json_and_reports_unmatched() -> Result<()> {
        let directory = std::env::temp_dir().join(format!(
            "cargo_no_alloc_aggregate_{}_{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&directory)?;
        std::fs::write(directory.join("ignore.txt"), "not json")?;
        ReportFragment {
            report: Report::default(),
            matched_root_specs: vec!["matched::root".into()],
        }
        .write_to_file(&directory.join("fragment.json"))?;

        let Aggregated {
            report,
            any_immediate_abort,
        } = aggregate(
            &directory,
            &["matched::root".to_owned(), "missing::root".to_owned()]
                .into_iter()
                .collect(),
        )?;
        assert_eq!(report.selection_errors.len(), 1);
        assert!(report.selection_errors[0].contains("missing::root"));
        assert!(!any_immediate_abort);
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[test]
    fn aggregate_accepts_missing_fragment_directory() -> Result<()> {
        let directory = std::env::temp_dir().join(format!(
            "cargo_no_alloc_missing_{}_{}",
            std::process::id(),
            line!()
        ));
        let Aggregated {
            report,
            any_immediate_abort,
        } = aggregate(&directory, &BTreeSet::new())?;
        assert_eq!(report, Report::default());
        assert!(!any_immediate_abort);
        Ok(())
    }

    #[test]
    fn failed_build_taints_an_otherwise_passing_report() {
        let mut report = Report::default();
        assert!(report.is_success());
        taint_report_for_failed_build(&mut report, true);
        assert!(report.is_success());
        taint_report_for_failed_build(&mut report, false);
        assert!(!report.is_success());
    }

    #[test]
    fn failed_build_does_not_add_noise_to_an_already_failing_report() {
        let mut report = Report {
            selection_errors: vec!["already failing".into()],
            ..Report::default()
        };
        taint_report_for_failed_build(&mut report, false);
        assert_eq!(report.selection_errors, vec!["already failing".to_owned()]);
    }

    #[test]
    fn a_refused_run_leaves_a_report_that_is_not_a_success() {
        let report = rejected_report(vec!["b".to_owned(), "a".to_owned(), "a".to_owned()]);
        assert!(!report.is_success());
        assert_eq!(report.selection_errors, ["a", "b"]);
    }

    fn status(code: i32) -> ExitStatus {
        use std::os::unix::process::ExitStatusExt;
        ExitStatus::from_raw(code << 8)
    }

    /// A report with one passing, checked root.
    fn passing_report() -> Report {
        Report {
            roots: vec![RootVerdict {
                root: "a".into(),
                instance: "a".into(),
                verdict: Verdict::Pass,
                environment: Some(Environment {
                    panic_strategy: PanicStrategy::Unwind,
                    panic_paths: no_alloc_report::PanicPaths::OutOfScope,
                    opt_level: "No".into(),
                    mir_opt_level: 1,
                    overflow_checks: true,
                    debug_assertions: true,
                    target_triple: "x86_64-unknown-linux-gnu".into(),
                    rustc_version: "1.101.0-nightly".into(),
                    all_crates: false,
                    build_std: false,
                }),
            }],
            panic_strategy: Some(PanicStrategy::Unwind),
            ..Report::default()
        }
    }

    /// Runs `finalize` and returns its outcome with the report it persisted.
    fn finalize_in_temp(
        label: &str,
        report: Report,
        cargo_exit: i32,
        mixed_sysroot: bool,
        warn_only: bool,
    ) -> Result<(Outcome, Report)> {
        let directory = std::env::temp_dir().join(format!(
            "cargo_no_alloc_finalize_{}_{label}",
            std::process::id()
        ));
        let path = directory.join("target/no-alloc/report.json");
        let outcome = finalize(report, &path, status(cargo_exit), mixed_sysroot, warn_only)?;
        let persisted = serde_json::from_reader(File::open(&path)?)?;
        fs::remove_dir_all(directory)?;
        Ok((outcome, persisted))
    }

    /// `passing_report` with its one root turned into a violation.
    fn violating_report() -> Report {
        let mut report = passing_report();
        report.roots[0].verdict = Verdict::Violation { chain: Vec::new() };
        report
    }

    #[test]
    fn each_outcome_is_exactly_one_exit_code() {
        assert_eq!(Outcome::Clean.exit_code(), 0);
        assert_eq!(Outcome::Findings.exit_code(), 1);
        assert_eq!(Outcome::Incomplete.exit_code(), 2);
    }

    #[test]
    fn findings_are_findings_whether_or_not_the_driver_stopped_cargo() {
        // The driver turns a failing verdict into a compile error, so Cargo
        // fails on findings alone; that must not read as "could not run".
        for cargo_exit in [0, 101] {
            let finish = classify(&violating_report(), status(cargo_exit), false, false);
            assert_eq!(finish, Finish::Findings, "cargo exit {cargo_exit}");
            assert_eq!(finish.outcome(), Outcome::Findings);
        }
        // A rejected root selection is a finding too; Cargo still succeeds.
        let rejected = Report {
            selection_errors: vec!["requested root `x` is an async fn".into()],
            ..Report::default()
        };
        assert_eq!(
            classify(&rejected, status(0), false, false),
            Finish::Findings
        );
    }

    #[test]
    fn a_build_that_failed_for_another_reason_never_reads_as_clean_or_findings() {
        // A plain compile error: no fragment, so nothing was checked.
        assert_eq!(
            classify(&Report::default(), status(101), false, false),
            Finish::BuildFailed(status(101))
        );
        // Passing verdicts from the crates that did compile do not make it
        // a pass.
        assert_eq!(
            classify(&passing_report(), status(101), false, false).outcome(),
            Outcome::Incomplete
        );
        // Under `--warn-only` the driver never stops the build, so a failed
        // build is not explained by findings even when some exist.
        assert_eq!(
            classify(&violating_report(), status(101), false, true),
            Finish::BuildFailed(status(101))
        );
        // A requested root that matched nothing because its crate never
        // compiled is not a finding either: the driver does not fail on it.
        let unmatched = Report {
            selection_errors: vec!["requested root `x` did not match".into()],
            ..Report::default()
        };
        assert_eq!(
            classify(&unmatched, status(101), false, false).outcome(),
            Outcome::Incomplete
        );
    }

    #[test]
    fn warn_only_downgrades_findings_but_never_a_mixed_sysroot() {
        assert_eq!(
            classify(&violating_report(), status(0), false, true),
            Finish::Clean
        );
        assert_eq!(
            classify(&passing_report(), status(0), false, false),
            Finish::Clean
        );
        for warn_only in [false, true] {
            assert_eq!(
                classify(&passing_report(), status(0), true, warn_only),
                Finish::MixedSysroot
            );
        }
        assert_eq!(Finish::MixedSysroot.outcome(), Outcome::Incomplete);
    }

    #[test]
    fn the_summary_line_states_counts_path_and_why_a_check_is_incomplete() {
        let path = Path::new("/w/target/no-alloc/report.json");
        let mut report = violating_report();
        report.roots.push(passing_report().roots[0].clone());
        report.roots.push(RootVerdict {
            verdict: Verdict::NotInstantiated,
            environment: None,
            ..passing_report().roots[0].clone()
        });
        report.selection_errors.push("rejected".into());
        let tally = Tally::of(&report);
        assert_eq!(
            summary_line(Finish::Findings, tally, path),
            "no_alloc: 2 finding(s) in 2 checked root instance(s); \
             report: /w/target/no-alloc/report.json"
        );
        assert_eq!(
            summary_line(Finish::Clean, Tally::of(&Report::default()), path),
            "no_alloc: 0 finding(s) in 0 checked root instance(s); \
             report: /w/target/no-alloc/report.json"
        );
        let failed = summary_line(Finish::BuildFailed(status(101)), tally, path);
        assert!(
            failed.starts_with("no_alloc: check incomplete, Cargo exited with exit status: 101;"),
            "{failed}"
        );
        assert!(
            failed.ends_with("; report: /w/target/no-alloc/report.json"),
            "{failed}"
        );
        let mixed = summary_line(Finish::MixedSysroot, tally, path);
        assert!(mixed.contains("check incomplete"), "{mixed}");
        assert!(refused_summary_line(path).ends_with("; report: /w/target/no-alloc/report.json"));
    }

    #[test]
    fn the_tally_does_not_count_a_taint_as_a_finding() {
        let mut report = passing_report();
        let before = Tally::of(&report);
        taint_report_for_failed_build(&mut report, false);
        assert_eq!(before.findings, 0);
        assert_ne!(Tally::of(&report), before, "the taint is a selection error");
    }

    #[test]
    fn finalize_passes_a_clean_run_and_persists_it() -> Result<()> {
        let (outcome, persisted) = finalize_in_temp("clean", passing_report(), 0, false, false)?;
        assert_eq!(outcome, Outcome::Clean);
        assert!(persisted.is_success());
        assert!(persisted.warnings.is_empty());
        Ok(())
    }

    #[test]
    fn finalize_persists_a_failed_build_as_incomplete() -> Result<()> {
        let (outcome, persisted) =
            finalize_in_temp("cargo_failed", passing_report(), 101, false, true)?;
        // Even `--warn-only` cannot excuse a build that did not finish.
        assert_eq!(outcome, Outcome::Incomplete);
        assert!(!persisted.is_success());
        Ok(())
    }

    #[test]
    fn finalize_reports_findings_that_stopped_the_build_as_findings() -> Result<()> {
        let (outcome, persisted) =
            finalize_in_temp("findings", violating_report(), 101, false, false)?;
        assert_eq!(outcome, Outcome::Findings);
        // Already failing, so the failed-build taint adds nothing.
        assert!(persisted.selection_errors.is_empty(), "{persisted:?}");
        Ok(())
    }

    #[test]
    fn finalize_taints_in_order_so_a_mixed_sysroot_is_not_double_counted() -> Result<()> {
        // Both the build and the sysroot are bad: the first taint already
        // makes the report a failure, so the second must stay silent.
        let (outcome, persisted) = finalize_in_temp("mixed", passing_report(), 101, true, true)?;
        assert_eq!(outcome, Outcome::Incomplete);
        assert_eq!(persisted.selection_errors.len(), 1, "{persisted:?}");
        assert!(persisted.selection_errors[0].contains("immediate-abort"));
        Ok(())
    }

    #[test]
    fn finalize_records_a_zero_root_run_as_a_warning_not_a_failure() -> Result<()> {
        let (outcome, persisted) =
            finalize_in_temp("zero_roots", Report::default(), 0, false, false)?;
        assert_eq!(outcome, Outcome::Clean);
        assert!(persisted.is_success());
        assert_eq!(persisted.warnings, [ZERO_ROOTS_WARNING]);
        Ok(())
    }

    #[test]
    fn finalize_omits_the_zero_root_warning_when_cargo_failed() -> Result<()> {
        let (outcome, persisted) =
            finalize_in_temp("zero_roots_failed", Report::default(), 101, false, false)?;
        assert_eq!(outcome, Outcome::Incomplete);
        assert!(persisted.warnings.is_empty(), "{persisted:?}");
        assert!(!persisted.is_success());
        Ok(())
    }

    #[test]
    fn finalize_downgrades_findings_only_under_warn_only() -> Result<()> {
        let failing = || Report {
            selection_errors: vec!["finding".into()],
            ..passing_report()
        };
        let (strict, persisted) = finalize_in_temp("strict", failing(), 0, false, false)?;
        assert_eq!(strict, Outcome::Findings);
        assert!(!persisted.is_success());
        let (lenient, persisted) = finalize_in_temp("lenient", failing(), 0, false, true)?;
        assert_eq!(lenient, Outcome::Clean);
        // The file still says what happened; only the exit code relents.
        assert!(!persisted.is_success());
        Ok(())
    }

    #[test]
    fn refuse_configuration_is_a_no_op_without_reasons_and_records_them_otherwise() -> Result<()> {
        let path = std::env::temp_dir()
            .join(format!("cargo_no_alloc_refuse_cfg_{}", std::process::id()))
            .join("target/no-alloc/report.json");
        refuse_configuration(&path, Vec::new())?;
        assert!(!path.exists());
        let error = refuse_configuration(&path, vec!["b".into(), "a".into()])
            .err()
            .context("reasons must refuse the run")?;
        assert!(error.to_string().contains("nothing was built"), "{error}");
        let persisted: Report = serde_json::from_reader(File::open(&path)?)?;
        assert_eq!(persisted.selection_errors, ["a", "b"]);
        fs::remove_dir_all(
            path.ancestors()
                .nth(3)
                .context("report path has a root directory")?,
        )?;
        Ok(())
    }
}
