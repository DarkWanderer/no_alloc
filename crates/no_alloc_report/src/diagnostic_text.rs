//! Human-facing wording for stderr diagnostics. `report.json` keeps the
//! stable `RejectReason` text and full instance strings; these functions
//! rephrase them in the terms the user wrote, from facts the analysis
//! resolves at the rustc boundary.

use crate::RejectReason;

/// What a [`RejectReason::NoMirBody`] rejection stopped at, as far as the
/// user can act on it. Ignored for every other reason, whose text already
/// names the construct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RejectedCallee {
    /// A method call through a trait object (`InstanceKind::Virtual`);
    /// `trait_object` is the receiver type, e.g. `dyn Filter`.
    DynDispatch { trait_object: String },
    /// A function declared in an `extern` block.
    Foreign,
    /// A function of a precompiled standard-library crate (`krate`), which
    /// ships bodies only for generic and inline items.
    PrecompiledStd { krate: String },
    /// None of the above.
    Other,
}

/// The parenthesised explanation in the rejection headline.
pub fn rejection_detail(reason: &RejectReason, callee: &RejectedCallee) -> String {
    match (reason, callee) {
        (RejectReason::NoMirBody, RejectedCallee::DynDispatch { trait_object }) => format!(
            "dynamic dispatch through `{trait_object}`: which implementation runs is not known statically"
        ),
        (RejectReason::NoMirBody, RejectedCallee::Foreign) => {
            "call to a foreign (`extern`) function, which has no Rust body to check".to_string()
        }
        (RejectReason::NoMirBody, RejectedCallee::PrecompiledStd { krate }) => format!(
            "the precompiled `{krate}` ships no body for this callee, so it cannot be followed"
        ),
        _ => reason.to_string(),
    }
}

/// A `help:` line naming what would let the checker see further, if
/// anything would. `build_std` is whether the run already rebuilds the
/// standard library (`--build-std`, or `--strict`, which implies it).
pub fn rejection_help(
    reason: &RejectReason,
    callee: &RejectedCallee,
    build_std: bool,
) -> Option<String> {
    match (reason, callee) {
        // `--build-std` rebuilds the standard library with the driver's
        // `-Zalways-encode-mir`; `--strict` implies it but also changes the
        // panic strategy, so it is not the flag to suggest for this. With it
        // already on, a precompiled callee means a host unit (build script,
        // proc macro), which always links the precompiled library.
        (RejectReason::NoMirBody, RejectedCallee::PrecompiledStd { .. }) if !build_std => Some(
            "pass `--build-std` to rebuild the standard library with every body available to the checker"
                .to_string(),
        ),
        _ => None,
    }
}

/// Note attached to the place in the body where an unresolved edge sits.
/// `None` for reasons whose rejection is a callee, not a site: the chain's
/// last frame already points at the call.
pub fn site_note(reason: &RejectReason) -> Option<&'static str> {
    match reason {
        RejectReason::FunctionPointerCallee => Some("called through a function pointer here"),
        RejectReason::CalleeUnresolved { .. } | RejectReason::CalleeHasBoundVars { .. } => {
            Some("unresolved call here")
        }
        RejectReason::DropThroughVtable => Some("`dyn` value dropped here"),
        RejectReason::InlineAsm => Some("inline assembly here"),
        RejectReason::ThreadLocalAccess => Some("thread-local access here"),
        RejectReason::AssertUnderUnwind | RejectReason::LangItemUndefined { .. } => {
            Some("assertion here")
        }
        RejectReason::PreLoweringTerminator => Some("rejected here"),
        RejectReason::IntrinsicNotInTable { .. }
        | RejectReason::UnidentifiableIntrinsic
        | RejectReason::ValidityAssertionFails { .. }
        | RejectReason::ExternTailProjection
        | RejectReason::NoMirBody
        | RejectReason::ExplicitLinkage
        | RejectReason::CoroutineClosureShim
        | RejectReason::AsyncDropGlue
        | RejectReason::UnauditedShim { .. } => None,
    }
}

/// An instance string with rustc's ` - virtual#N` vtable-slot suffix
/// removed: the slot number means nothing to the user, and the
/// `<dyn T as T>::method` path before it already says it is dynamic.
pub fn human_instance(rendered: &str) -> &str {
    rendered
        .rsplit_once(" - virtual#")
        .filter(|(_, slot)| !slot.is_empty() && slot.bytes().all(|b| b.is_ascii_digit()))
        .map_or(rendered, |(path, _)| path)
}

/// The warning for a marked generic root that no crate in the build
/// instantiated, so nothing about it was checked.
pub fn not_instantiated_warning(root: &str) -> String {
    format!(
        "no_alloc: generic root `{root}` was never instantiated, so it was not checked; \
         it is checked where code in the build calls it with concrete types"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dyn_dispatch_names_the_trait_object() {
        let callee = RejectedCallee::DynDispatch {
            trait_object: "dyn Filter".into(),
        };
        assert_eq!(
            rejection_detail(&RejectReason::NoMirBody, &callee),
            "dynamic dispatch through `dyn Filter`: which implementation runs is not known statically"
        );
        assert_eq!(
            rejection_help(&RejectReason::NoMirBody, &callee, false),
            None
        );
    }

    #[test]
    fn precompiled_std_suggests_build_std() {
        let callee = RejectedCallee::PrecompiledStd {
            krate: "alloc".into(),
        };
        assert_eq!(
            rejection_detail(&RejectReason::NoMirBody, &callee),
            "the precompiled `alloc` ships no body for this callee, so it cannot be followed"
        );
        let help = rejection_help(&RejectReason::NoMirBody, &callee, false);
        assert!(help.is_some_and(|help| help.contains("`--build-std`")));
        // Already rebuilding std: the callee is in a host unit, which the
        // flag cannot reach.
        assert_eq!(
            rejection_help(&RejectReason::NoMirBody, &callee, true),
            None
        );
    }

    #[test]
    fn foreign_callee_says_extern() {
        assert!(
            rejection_detail(&RejectReason::NoMirBody, &RejectedCallee::Foreign)
                .contains("`extern`")
        );
    }

    #[test]
    fn callee_is_ignored_for_other_reasons() {
        let callee = RejectedCallee::PrecompiledStd {
            krate: "alloc".into(),
        };
        let reason = RejectReason::FunctionPointerCallee;
        assert_eq!(rejection_detail(&reason, &callee), reason.to_string());
        assert_eq!(rejection_help(&reason, &callee, false), None);
    }

    #[test]
    fn unknown_missing_body_keeps_the_report_text() {
        let reason = RejectReason::NoMirBody;
        assert_eq!(
            rejection_detail(&reason, &RejectedCallee::Other),
            reason.to_string()
        );
    }

    #[test]
    fn site_notes_cover_edge_reasons_only() {
        assert_eq!(
            site_note(&RejectReason::FunctionPointerCallee),
            Some("called through a function pointer here")
        );
        assert_eq!(site_note(&RejectReason::NoMirBody), None);
    }

    #[test]
    fn virtual_slot_suffix_is_hidden() {
        assert_eq!(
            human_instance("<dyn Greet as Greet>::greet - virtual#3"),
            "<dyn Greet as Greet>::greet"
        );
        for unchanged in [
            "root",
            "std::boxed::Box::<i32>::new",
            "<T as Clone>::clone - shim(Some(T))",
            "f - virtual#",
            "f - virtual#x",
        ] {
            assert_eq!(human_instance(unchanged), unchanged);
        }
    }

    #[test]
    fn not_instantiated_warning_names_the_root() {
        let warning = not_instantiated_warning("app::never_inst");
        assert!(warning.contains("`app::never_inst`"));
        assert!(warning.contains("never instantiated"));
    }
}
