use serde::{Deserialize, Serialize};

pub const CURRENT_SCHEMA_VERSION: u32 = 3;

fn legacy_schema_version() -> u32 {
    1
}

/// Reports before schema version 3 had no mode without panic paths: every
/// `Pass` they hold was established with panic paths walked (subject to the
/// terminator-shaped exclusions in docs/architecture/traversal.md, 'Terminator classification',
/// which `panic_strategy` already records). Reading them back as `Checked` is
/// therefore what they meant.
fn legacy_panic_paths() -> PanicPaths {
    PanicPaths::Checked
}

/// Whether the traversal that produced a verdict walked panic paths
/// (docs/architecture/guarantees.md, 'Why panic paths are out of scope by default'). This is
/// both the checker's per-run configuration, handed to the traversal, and what
/// each root's `environment` records, so the two cannot disagree: a `Pass`
/// under `OutOfScope` says nothing about what a panic does, one under `Checked`
/// does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanicPaths {
    /// The default: the walk stops at a standard-library panic entry point
    /// (`is_panic_entry_point`) and at an `Assert` terminator, whatever the
    /// panic strategy. The guarantee is "no allocation on any non-panicking
    /// path".
    OutOfScope,
    /// `--strict`: panic entry points are walked like any other callee, and
    /// `Assert` is classified per panic strategy
    /// (docs/architecture/traversal.md, 'Terminator classification').
    Checked,
}

/// Build settings that can affect the MIR graph and therefore the verdict.
/// This stays free of rustc-internal types so `no_alloc_report` remains a
/// stable-toolchain crate.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Environment {
    pub panic_strategy: PanicStrategy,
    /// Whether panic paths were in scope for this verdict. Defaulted on read
    /// for a schema-2 report, which only ever had the `Checked` behaviour.
    #[serde(default = "legacy_panic_paths")]
    pub panic_paths: PanicPaths,
    pub opt_level: String,
    pub mir_opt_level: u32,
    /// `-C overflow-checks`, resolved the way rustc resolves it: the
    /// explicit flag if set, else `-C debug-assertions`. It gates `Assert`
    /// terminators for integer arithmetic, so two builds can share every
    /// other field here and still disagree on whether an arithmetic root stays
    /// `Pass` or turns `Rejected` under `panic=unwind` (docs/architecture/traversal.md,
    /// 'Terminator classification').
    pub overflow_checks: bool,
    /// `-C debug-assertions` (`cfg(debug_assertions)`, the same knob
    /// `debug_assert!`/`debug_assert_eq!` expand against). Unlike
    /// `overflow_checks`, this doesn't add terminators to a fixed MIR body —
    /// it decides which body macro expansion produces in the first place, so
    /// a root gated behind `#[cfg(debug_assertions)]` can add or remove an
    /// allocating call path entirely between two builds that would otherwise
    /// record an identical `Environment`.
    pub debug_assertions: bool,
    pub target_triple: String,
    pub rustc_version: String,
    pub all_crates: bool,
    pub build_std: bool,
}

/// One stack frame in a violation chain, root-to-terminal order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Frame {
    /// `def_path_str` of the instance at this frame — the definition-level
    /// grouping key (generic parameters, not the concrete arguments).
    pub def_path: String,
    /// The monomorphized rendering (`instance.to_string()`), e.g.
    /// `std::boxed::Box::<i32>::new`. Kept alongside `def_path` because the
    /// analysis is per-instantiation (see docs/architecture/traversal.md, 'Why per instance,
    /// not per definition'): a chain over a generic function needs the concrete
    /// type arguments to be meaningful. The stderr `via `{instance}`` notes
    /// render the same string, minus a `virtual#N` slot
    /// (`human_instance`), so the JSON and the diagnostic agree.
    pub instance: String,
    /// Rendered span, e.g. `src/lib.rs:12:5`; tests may normalize it to `None`.
    pub span: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Verdict {
    /// Every reachable instance bottomed out without touching the allocator.
    Pass,
    /// The chain reached an allocator terminal.
    Violation { chain: Vec<Frame> },
    /// The chain reached an edge that cannot be statically resolved
    /// (`dyn` dispatch, fn pointer, inline asm, or a MIR-less callee).
    Rejected { chain: Vec<Frame>, reason: String },
    /// A generic root has no instantiation in this crate; not a failure.
    NotInstantiated,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RootVerdict {
    /// `def_path_str` of the root definition (may have several instances).
    pub root: String,
    /// Rendered instance, e.g. `foo::bar::<u32>`.
    pub instance: String,
    pub verdict: Verdict,
    /// The exact compiler and checker settings under which this instance's
    /// verdict was established. `NotInstantiated` has no verdict to qualify,
    /// and reports written before schema version 2 omit this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<Environment>,
}

/// The panic strategy the checked build was compiled under.
///
/// A `Pass` means something different in each of these, so a report that
/// does not record it cannot be read back correctly once the invocation that
/// produced it is gone (docs/architecture/design.md, 'Roots and reports'). This is the
/// strategy rustc actually compiled with, not the flag the user typed:
/// `RUSTFLAGS` can set it too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanicStrategy {
    /// `Assert` rejects outright; nothing panic-adjacent is checkable.
    Unwind,
    /// `Assert` is out of the guarantee's scope — not proven free of
    /// allocation, since a panic still calls the handler (docs/architecture/traversal.md,
    /// 'Terminator classification').
    Abort,
    /// Panic paths lower to a bare `abort()` and are traversed like any
    /// other edge, so a `Pass` covers them too.
    ImmediateAbort,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub roots: Vec<RootVerdict>,
    /// `None` when nothing recorded one (an empty run), or when fragments
    /// disagreed — which one build should never produce, and is reported as
    /// "unknown" rather than by picking a winner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panic_strategy: Option<PanicStrategy>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selection_errors: Vec<String>,
    /// Conditions that leave the run's exit status alone but that a reader
    /// of the persisted file must not mistake for a clean pass: a run that
    /// checked no root at all (`roots: []` is vacuously a success, see
    /// `is_success`), and each marked generic root left `NotInstantiated`
    /// after merging. Unlike `selection_errors` these never fail the
    /// report. Absent when empty, so reports written before the field
    /// existed still deserialize and clean reports are byte-identical; that
    /// additive, skipped-when-empty shape is why the schema version is not
    /// bumped for it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default = "legacy_schema_version")]
    pub schema_version: u32,
}

impl Default for Report {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            panic_strategy: None,
            selection_errors: Vec::new(),
            warnings: Vec::new(),
            schema_version: CURRENT_SCHEMA_VERSION,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReportFragment {
    pub report: Report,
    pub matched_root_specs: Vec<String>,
}

impl Report {
    /// Whether at least one root in this report was actually checked — that
    /// is, has a verdict other than `NotInstantiated`. Used to decide
    /// whether a report has anything to say about the panic strategy it was
    /// compiled under: a fragment holding only `NotInstantiated` markers (a
    /// cross-crate generic's defining crate, or a wrapped host unit that
    /// merely rediscovered an uninstantiated root) checked nothing, so it
    /// cannot confirm or contradict a sibling's claim either way.
    pub fn checked_an_instance(&self) -> bool {
        self.roots
            .iter()
            .any(|root| !matches!(root.verdict, Verdict::NotInstantiated))
    }

    pub fn is_success(&self) -> bool {
        self.selection_errors.is_empty()
            && self.roots.iter().all(|r| match r.verdict {
                // A `Pass` proves nothing without knowing the settings it was
                // proven under (docs/architecture/design.md, 'Roots and reports') — a
                // legacy, environment-less report must not read back as a
                // success just because nobody routed it through `Report::merge`
                // first.
                Verdict::Pass => r.environment.is_some(),
                Verdict::NotInstantiated => true,
                Verdict::Violation { .. } | Verdict::Rejected { .. } => false,
            })
    }

    pub fn merge(reports: impl IntoIterator<Item = Self>) -> Self {
        let mut merged = Self::default();
        let mut strategies = std::collections::BTreeSet::new();
        // A report that carries verdicts but no strategy makes the result
        // unknowable, and must not be quietly relabelled by a sibling that
        // does carry one — that would put a strategy on roots whose panic
        // semantics nobody recorded (a legacy report, or an earlier merge
        // that already found a conflict). Keeping it also makes `merge`
        // associative: nested merges give the same answer as one flat one.
        //
        // "Carries verdicts" means a root that was actually checked, the
        // same test the driver applies before claiming a strategy at all. A
        // `NotInstantiated` root records a marker nobody checked here, so a
        // fragment holding only those has nothing to say about the strategy
        // in either direction — and a cross-crate generic produces exactly
        // such a fragment in the defining crate on every ordinary build.
        let mut unknown_over_verdicts = false;
        for report in reports {
            let checked_an_instance = report.checked_an_instance();
            if report.panic_strategy.is_none() && checked_an_instance {
                unknown_over_verdicts = true;
            }
            merged.roots.extend(report.roots);
            merged.selection_errors.extend(report.selection_errors);
            merged.warnings.extend(report.warnings);
            strategies.extend(report.panic_strategy);
        }
        // Every fragment of one build sees the same flags, so anything other
        // than exactly one answer means the report cannot claim a strategy.
        let mut found = strategies.into_iter();
        merged.panic_strategy = match (found.next(), found.next()) {
            (single, None) if !unknown_over_verdicts => single,
            _ => None,
        };
        for root in &merged.roots {
            if !matches!(root.verdict, Verdict::NotInstantiated) && root.environment.is_none() {
                merged.selection_errors.push(format!(
                    "checked root instance `{}` does not record its build environment",
                    root.instance
                ));
            }
        }
        merged.roots.sort_by(|a, b| {
            (&a.root, &a.instance, &a.verdict, &a.environment).cmp(&(
                &b.root,
                &b.instance,
                &b.verdict,
                &b.environment,
            ))
        });
        merged.roots.dedup();
        let instantiated: std::collections::HashSet<_> = merged
            .roots
            .iter()
            .filter(|root| !matches!(root.verdict, Verdict::NotInstantiated))
            .map(|root| root.root.clone())
            .collect();
        merged.roots.retain(|root| {
            !matches!(root.verdict, Verdict::NotInstantiated) || !instantiated.contains(&root.root)
        });
        // Only after the retain above: a generic root instantiated in a
        // downstream crate is reported `NotInstantiated` by its defining crate
        // on every ordinary build, and must not warn.
        merged.warnings.extend(
            merged
                .roots
                .iter()
                .filter(|root| matches!(root.verdict, Verdict::NotInstantiated))
                .map(|root| crate::not_instantiated_warning(&root.root)),
        );
        merged.selection_errors.sort();
        merged.selection_errors.dedup();
        merged.warnings.sort();
        merged.warnings.dedup();
        merged
    }

    /// Writes `target/no-alloc/report.json` for the test harness (and
    /// anyone else) to assert on. Creates parent directories as needed.
    pub fn write_to_file(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension(format!("json.tmp.{}", std::process::id()));
        let file = std::fs::File::create(&temporary)?;
        serde_json::to_writer_pretty(file, self).map_err(std::io::Error::other)?;
        std::fs::rename(temporary, path)
    }
}

impl ReportFragment {
    pub fn write_to_file(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension(format!("json.tmp.{}", std::process::id()));
        let file = std::fs::File::create(&temporary)?;
        serde_json::to_writer(file, self).map_err(std::io::Error::other)?;
        std::fs::rename(temporary, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_environment(target_triple: &str) -> Environment {
        Environment {
            panic_strategy: PanicStrategy::Unwind,
            panic_paths: PanicPaths::OutOfScope,
            opt_level: "No".to_string(),
            mir_opt_level: 1,
            overflow_checks: false,
            debug_assertions: false,
            target_triple: target_triple.to_string(),
            rustc_version: "1.101.0-nightly".to_string(),
            all_crates: false,
            build_std: false,
        }
    }

    fn checked_root(root: &str, instance: &str, verdict: Verdict) -> RootVerdict {
        RootVerdict {
            root: root.into(),
            instance: instance.into(),
            verdict,
            environment: Some(sample_environment("x86_64-unknown-linux-gnu")),
        }
    }

    #[test]
    fn success_requires_all_roots_pass_or_not_instantiated() {
        let report = Report {
            roots: vec![
                checked_root("a", "a", Verdict::Pass),
                RootVerdict {
                    root: "b".into(),
                    instance: "b::<u32>".into(),
                    verdict: Verdict::NotInstantiated,
                    environment: None,
                },
            ],
            ..Report::default()
        };
        assert!(report.is_success());
    }

    #[test]
    fn is_success_rejects_a_pass_with_no_recorded_environment() {
        // A schema-1 report deserializes a `Pass` with `environment: None`
        // (the field defaults on read). `Report::merge` catches this via a
        // `selection_error`, but `is_success` must reject it on its own too
        // — a caller that reads a report straight off disk, without routing
        // it through `merge` first, must not see this as a success.
        let report = Report {
            roots: vec![RootVerdict {
                root: "legacy::root".into(),
                instance: "legacy::root".into(),
                verdict: Verdict::Pass,
                environment: None,
            }],
            ..Report::default()
        };
        assert!(!report.is_success());
    }

    #[test]
    fn warnings_do_not_fail_the_report_and_are_skipped_when_empty() -> Result<(), serde_json::Error>
    {
        let clean = Report::default();
        assert!(!serde_json::to_string(&clean)?.contains("warnings"));

        let warned = Report {
            warnings: vec!["checked 0 roots".into()],
            ..Report::default()
        };
        // A zero-root run still exits 0, so the warning must not flip it.
        assert!(warned.is_success());
        let round_tripped: Report = serde_json::from_str(&serde_json::to_string(&warned)?)?;
        assert_eq!(round_tripped.warnings, ["checked 0 roots"]);
        // Reports written before the field existed still read back.
        let legacy: Report = serde_json::from_str(r#"{"roots":[]}"#)?;
        assert!(legacy.warnings.is_empty());
        Ok(())
    }

    #[test]
    fn merge_unions_and_deduplicates_warnings() {
        let with = |w: &str| Report {
            warnings: vec![w.into()],
            ..Report::default()
        };
        let merged = Report::merge([with("b"), with("a"), with("b")]);
        assert_eq!(merged.warnings, ["a", "b"]);
    }

    #[test]
    fn merge_warns_for_each_root_no_fragment_instantiated() {
        let not_instantiated = |root: &str| RootVerdict {
            root: root.into(),
            instance: root.into(),
            verdict: Verdict::NotInstantiated,
            environment: None,
        };
        let defining = Report {
            roots: vec![
                not_instantiated("dep::shared"),
                not_instantiated("dep::unused"),
            ],
            ..Report::default()
        };
        let downstream = Report {
            roots: vec![checked_root(
                "dep::shared",
                "dep::shared::<u8>",
                Verdict::Pass,
            )],
            ..Report::default()
        };
        let merged = Report::merge([defining, downstream]);
        assert_eq!(
            merged.warnings,
            [crate::not_instantiated_warning("dep::unused")]
        );
        assert!(merged.is_success());
    }

    #[test]
    fn violation_fails_the_report() {
        let report = Report {
            roots: vec![checked_root("a", "a", Verdict::Violation { chain: vec![] })],
            ..Report::default()
        };
        assert!(!report.is_success());
    }

    #[test]
    fn write_to_file_then_read_back() {
        let report = Report {
            roots: vec![checked_root("a", "a", Verdict::Pass)],
            ..Report::default()
        };
        let path = std::env::temp_dir().join(format!(
            "no_alloc_report_test_{}_{}.json",
            std::process::id(),
            line!()
        ));
        report.write_to_file(&path).unwrap();
        let contents = std::fs::read_to_string(&path).unwrap();
        let back: Report = serde_json::from_str(&contents).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(report.roots.len(), back.roots.len());
    }

    #[test]
    fn report_json_round_trips() {
        let report = Report {
            roots: vec![RootVerdict {
                root: "a::b".into(),
                instance: "a::b".into(),
                verdict: Verdict::Rejected {
                    chain: vec![Frame {
                        def_path: "a::b".into(),
                        instance: "a::b::<u32>".into(),
                        span: Some("src/lib.rs:1:1".into()),
                    }],
                    reason: "dyn dispatch".into(),
                },
                environment: Some(sample_environment("x86_64-unknown-linux-gnu")),
            }],
            ..Report::default()
        };
        let json = serde_json::to_string(&report).unwrap();
        let back: Report = serde_json::from_str(&json).unwrap();
        assert_eq!(report.roots.len(), back.roots.len());
        assert!(!back.is_success());
    }

    /// `instance` and `def_path` diverge for a generic frame (concrete type
    /// arguments vs. generic parameters); the round trip must keep both,
    /// distinct, through serde.
    #[test]
    fn frame_instance_round_trips_distinctly_from_def_path() {
        let frame = Frame {
            def_path: "std::boxed::Box::<T>::new".into(),
            instance: "std::boxed::Box::<i32>::new".into(),
            span: Some("src/lib.rs:1:1".into()),
        };
        let json = serde_json::to_string(&frame).unwrap();
        assert!(json.contains("\"instance\":\"std::boxed::Box::<i32>::new\""));
        let back: Frame = serde_json::from_str(&json).unwrap();
        assert_eq!(back, frame);
        assert_ne!(back.instance, back.def_path);
    }

    /// One build compiles everything with one panic strategy, so the merged
    /// report can state it. Anything else is "unknown" rather than a guess:
    /// a `Pass` read back later means different things per strategy.
    #[test]
    fn checked_an_instance_ignores_not_instantiated_markers() {
        let checked = Report {
            roots: vec![checked_root("a", "a", Verdict::Pass)],
            ..Report::default()
        };
        assert!(checked.checked_an_instance());
        let only_markers = Report {
            roots: vec![RootVerdict {
                root: "dependency::root".into(),
                instance: "dependency::root".into(),
                verdict: Verdict::NotInstantiated,
                environment: None,
            }],
            ..Report::default()
        };
        assert!(!only_markers.checked_an_instance());
        assert!(!Report::default().checked_an_instance());
    }

    #[test]
    fn merge_keeps_an_agreed_panic_strategy_and_drops_a_disagreement() {
        let with = |strategy| Report {
            panic_strategy: strategy,
            ..Report::default()
        };
        assert_eq!(
            Report::merge([
                with(Some(PanicStrategy::ImmediateAbort)),
                with(Some(PanicStrategy::ImmediateAbort)),
            ])
            .panic_strategy,
            Some(PanicStrategy::ImmediateAbort)
        );
        assert_eq!(
            Report::merge([with(Some(PanicStrategy::Abort)), with(None)]).panic_strategy,
            Some(PanicStrategy::Abort)
        );
        assert_eq!(
            Report::merge([
                with(Some(PanicStrategy::Abort)),
                with(Some(PanicStrategy::Unwind)),
            ])
            .panic_strategy,
            None
        );
        assert_eq!(Report::merge([]).panic_strategy, None);
    }

    /// A report with verdicts and no strategy is not the same as a rootless
    /// fragment: the first says "these roots' panic semantics are
    /// unrecorded", and letting a sibling supply one would put a label on
    /// verdicts that never had it. It also keeps `merge` associative.
    #[test]
    fn merge_does_not_relabel_verdicts_whose_strategy_is_unknown() {
        let root = checked_root("a", "a", Verdict::Pass);
        let known = Report {
            roots: vec![root.clone()],
            panic_strategy: Some(PanicStrategy::ImmediateAbort),
            ..Report::default()
        };
        let unknown_with_roots = Report {
            roots: vec![root],
            panic_strategy: None,
            ..Report::default()
        };
        // A legacy or already-conflicted report poisons the claim...
        assert_eq!(
            Report::merge([known.clone(), unknown_with_roots.clone()]).panic_strategy,
            None
        );
        // ...while a rootless fragment (a wrapped build script) does not.
        assert_eq!(
            Report::merge([known.clone(), Report::default()]).panic_strategy,
            Some(PanicStrategy::ImmediateAbort)
        );
        // Nor does one holding only `NotInstantiated` markers, which is what
        // the defining crate of a cross-crate generic contributes on every
        // ordinary build (`tests/ui/cross_crate_generic`).
        let only_markers = Report {
            roots: vec![RootVerdict {
                root: "dependency::root".into(),
                instance: "dependency::root".into(),
                verdict: Verdict::NotInstantiated,
                environment: None,
            }],
            panic_strategy: None,
            ..Report::default()
        };
        assert_eq!(
            Report::merge([known.clone(), only_markers]).panic_strategy,
            Some(PanicStrategy::ImmediateAbort)
        );
        // Associativity: nesting the same inputs gives the same answer.
        let nested = Report::merge([Report::merge([known.clone(), unknown_with_roots.clone()])]);
        assert_eq!(nested.panic_strategy, None);
        assert_eq!(
            nested.panic_strategy,
            Report::merge([known, unknown_with_roots]).panic_strategy
        );
    }

    /// The field is skipped when absent, so a report written before it
    /// existed still parses — and one written now round-trips its strategy.
    #[test]
    fn panic_strategy_round_trips_and_is_optional() {
        let json = serde_json::to_string(&Report {
            panic_strategy: Some(PanicStrategy::ImmediateAbort),
            ..Report::default()
        })
        .unwrap();
        assert!(json.contains("\"immediate_abort\""), "{json}");
        assert_eq!(
            serde_json::from_str::<Report>(&json)
                .unwrap()
                .panic_strategy,
            Some(PanicStrategy::ImmediateAbort)
        );
        let legacy: Report = serde_json::from_str(r#"{"roots":[]}"#).unwrap();
        assert_eq!(legacy.panic_strategy, None);
    }

    #[test]
    fn merge_keeps_environment_on_checked_roots() {
        let environment = sample_environment("x86_64-unknown-linux-gnu");
        let checked = |environment| Report {
            roots: vec![RootVerdict {
                root: "a".into(),
                instance: "a".into(),
                verdict: Verdict::Pass,
                environment,
            }],
            ..Report::default()
        };
        let merged = Report::merge([
            checked(Some(environment.clone())),
            checked(Some(environment.clone())),
        ]);
        assert_eq!(merged.roots[0].environment, Some(environment));
        assert!(merged.selection_errors.is_empty());
    }

    #[test]
    fn merge_preserves_distinct_checked_environments() {
        let checked = |environment| Report {
            roots: vec![RootVerdict {
                root: "a".into(),
                instance: "a".into(),
                verdict: Verdict::Pass,
                environment: Some(environment),
            }],
            ..Report::default()
        };
        let merged = Report::merge([
            checked(sample_environment("x86_64-unknown-linux-gnu")),
            checked(sample_environment("aarch64-unknown-linux-gnu")),
        ]);
        assert_eq!(merged.roots.len(), 2);
        assert_eq!(
            merged.roots[0].environment.as_ref().unwrap().target_triple,
            "aarch64-unknown-linux-gnu"
        );
        assert_eq!(
            merged.roots[1].environment.as_ref().unwrap().target_triple,
            "x86_64-unknown-linux-gnu"
        );
        assert!(merged.is_success());
    }

    #[test]
    fn merge_rejects_a_checked_root_without_an_environment() {
        let merged = Report::merge([Report {
            roots: vec![RootVerdict {
                root: "legacy::root".into(),
                instance: "legacy::root".into(),
                verdict: Verdict::Pass,
                environment: None,
            }],
            ..Report::default()
        }]);
        assert_eq!(merged.selection_errors.len(), 1);
        assert!(!merged.is_success());
    }

    /// A `Pass` is only interpretable with its panic-path mode, so the field
    /// is always written; a schema-2 environment, which predates the
    /// out-of-scope mode, reads back as `Checked` rather than failing.
    #[test]
    fn panic_paths_round_trips_and_defaults_to_checked_for_schema_2(
    ) -> Result<(), serde_json::Error> {
        let environment = sample_environment("x86_64-unknown-linux-gnu");
        let json = serde_json::to_string(&environment)?;
        assert!(json.contains(r#""panic_paths":"out_of_scope""#), "{json}");
        let strict = Environment {
            panic_paths: PanicPaths::Checked,
            ..environment.clone()
        };
        let json = serde_json::to_string(&strict)?;
        assert!(json.contains(r#""panic_paths":"checked""#), "{json}");
        assert_eq!(serde_json::from_str::<Environment>(&json)?, strict);

        let schema_2 = r#"{"panic_strategy":"abort","opt_level":"No","mir_opt_level":1,
            "overflow_checks":true,"debug_assertions":true,"target_triple":"t",
            "rustc_version":"v","all_crates":false,"build_std":false}"#;
        let legacy: Environment = serde_json::from_str(schema_2)?;
        assert_eq!(legacy.panic_paths, PanicPaths::Checked);
        Ok(())
    }

    /// Two verdicts on the same instance under different modes say
    /// different things, so merging must keep both rather than dedup one.
    #[test]
    fn merge_keeps_roots_checked_under_different_panic_path_modes() {
        let checked = |panic_paths| Report {
            roots: vec![RootVerdict {
                root: "a".into(),
                instance: "a".into(),
                verdict: Verdict::Pass,
                environment: Some(Environment {
                    panic_paths,
                    ..sample_environment("x86_64-unknown-linux-gnu")
                }),
            }],
            ..Report::default()
        };
        let merged = Report::merge([
            checked(PanicPaths::OutOfScope),
            checked(PanicPaths::Checked),
            checked(PanicPaths::OutOfScope),
        ]);
        let modes: Vec<_> = merged
            .roots
            .iter()
            .filter_map(|root| root.environment.as_ref().map(|e| e.panic_paths))
            .collect();
        assert_eq!(modes, [PanicPaths::OutOfScope, PanicPaths::Checked]);
    }

    #[test]
    fn fresh_report_carries_current_schema_version() {
        assert_eq!(Report::default().schema_version, CURRENT_SCHEMA_VERSION);
    }

    #[test]
    fn report_without_a_schema_version_is_legacy() {
        let legacy: Report = serde_json::from_str(r#"{"roots":[]}"#).unwrap();
        assert_eq!(legacy.schema_version, 1);
    }

    #[test]
    fn merge_is_sorted_and_deduplicated() {
        let root = checked_root("z", "z", Verdict::Pass);
        let merged = Report::merge([
            Report {
                roots: vec![root.clone()],
                selection_errors: vec!["b".into()],
                ..Report::default()
            },
            Report {
                roots: vec![root],
                selection_errors: vec!["a".into(), "b".into()],
                ..Report::default()
            },
        ]);
        assert_eq!(merged.roots.len(), 1);
        assert_eq!(merged.selection_errors, ["a", "b"]);
    }

    #[test]
    fn concrete_instance_supersedes_not_instantiated_fragment() {
        let merged = Report::merge([
            Report {
                roots: vec![RootVerdict {
                    root: "dependency::root".into(),
                    instance: "root".into(),
                    verdict: Verdict::NotInstantiated,
                    environment: None,
                }],
                ..Report::default()
            },
            Report {
                roots: vec![checked_root(
                    "dependency::root",
                    "dependency::root::<u32>",
                    Verdict::Pass,
                )],
                ..Report::default()
            },
        ]);
        assert_eq!(merged.roots.len(), 1);
        assert_eq!(merged.roots[0].instance, "dependency::root::<u32>");
    }
}
