//! Turns a `Checked` result into a real rustc diagnostic — the chain
//! `root → … → __rust_alloc`, not a bare "this allocates" (path first, span
//! polish is the whole point at mono-site granularity). Errors fail the
//! build; `warn_only` (driven by `NO_ALLOC_WARN_ONLY`) downgrades to
//! warnings for exploration. Wording comes from `no_alloc_report`'s
//! `diagnostic_text`; this module only resolves the rustc facts it needs.

use crate::traversal::{Checked, Finding};
use no_alloc_report::{
    human_instance, rejection_detail, rejection_help, site_note, RejectedCallee,
};
use rustc_errors::Diag;
use rustc_hir::def_id::CrateNum;
use rustc_middle::ty::{Instance, InstanceKind, TyCtxt};
use rustc_span::Span;

/// Emits a diagnostic for a non-passing verdict and reports whether it was
/// a hard error (should fail the build — never true when `warn_only`).
/// `build_std` is the run's `--build-std` setting, which decides whether a
/// precompiled standard-library callee can be helped by passing it.
pub fn emit<'tcx>(
    tcx: TyCtxt<'tcx>,
    checked: &Checked<'tcx>,
    warn_only: bool,
    build_std: bool,
) -> bool {
    let Some(finding) = &checked.finding else {
        return false;
    };
    let rendered = render(tcx, finding, build_std);

    let Some(&(root, root_span)) = rendered.chain.first() else {
        // Shouldn't happen: a finding always has at least the root's own
        // frame. If it ever does, the finding still has to fail the build — a
        // driver run without `cargo no-alloc` has nothing else to fail it.
        if warn_only {
            tcx.dcx().warn(rendered.headline);
            return false;
        }
        tcx.dcx().err(rendered.headline);
        return true;
    };

    let mut diag = if warn_only {
        tcx.dcx()
            .struct_span_warn(root_span, rendered.headline.clone())
    } else {
        tcx.dcx()
            .struct_span_err(root_span, rendered.headline.clone())
    };
    decorate(&mut diag, root, &rendered);
    diag.emit();
    !warn_only
}

struct Rendered<'a, 'tcx> {
    chain: &'a [(Instance<'tcx>, Span)],
    headline: String,
    site: Option<(Span, &'static str)>,
    help: Option<String>,
}

fn render<'a, 'tcx>(
    tcx: TyCtxt<'tcx>,
    finding: &'a Finding<'tcx>,
    build_std: bool,
) -> Rendered<'a, 'tcx> {
    match finding {
        Finding::Violation(chain) => Rendered {
            chain,
            headline: "no_alloc: this function may reach the global allocator".to_string(),
            site: None,
            help: None,
        },
        Finding::Rejected {
            chain,
            reason,
            site,
        } => {
            let callee = chain
                .last()
                .map_or(RejectedCallee::Other, |&(instance, _)| {
                    rejected_callee(tcx, instance)
                });
            Rendered {
                chain,
                headline: format!(
                    "no_alloc: this function has an unresolved call ({})",
                    rejection_detail(reason, &callee)
                ),
                site: site.zip(site_note(reason)),
                help: rejection_help(reason, &callee, build_std),
            }
        }
    }
}

fn decorate(diag: &mut Diag<'_>, root: Instance<'_>, rendered: &Rendered<'_, '_>) {
    // The root's frame is the primary span, so a note for it would repeat
    // it; only a generic root's type arguments add anything, and they matter
    // because each instantiation has its own verdict.
    if root.args.non_erasable_generics().next().is_some() {
        diag.note(format!("in instantiation `{root}`"));
    }
    for (instance, span) in rendered.chain.iter().skip(1) {
        diag.span_note(
            *span,
            format!("via `{}`", human_instance(&instance.to_string())),
        );
    }
    if let Some((span, note)) = rendered.site {
        diag.span_note(span, note);
    }
    if let Some(help) = &rendered.help {
        diag.help(help.clone());
    }
}

/// What the chain's last frame is, in the user's terms. Only consulted for
/// a `NoMirBody` rejection, where the last frame is the callee that has no
/// walkable body.
fn rejected_callee<'tcx>(tcx: TyCtxt<'tcx>, instance: Instance<'tcx>) -> RejectedCallee {
    match instance.def {
        // A trait method's first generic argument is `Self`, the trait
        // object the call dispatches through.
        InstanceKind::Virtual(..) => RejectedCallee::DynDispatch {
            trait_object: instance.args.type_at(0).to_string(),
        },
        InstanceKind::Item(def_id) if tcx.is_foreign_item(def_id) => RejectedCallee::Foreign,
        InstanceKind::Item(def_id) if !def_id.is_local() && from_sysroot(tcx, def_id.krate) => {
            RejectedCallee::PrecompiledStd {
                krate: tcx.crate_name(def_id.krate).to_string(),
            }
        }
        _ => RejectedCallee::Other,
    }
}

/// Whether `krate` was loaded from the toolchain's own target libraries,
/// which ship MIR only for generic and inline items. Every crate Cargo
/// builds, the standard library under `--build-std` included, gets the
/// driver's `-Zalways-encode-mir` and lives under the target directory.
fn from_sysroot(tcx: TyCtxt<'_>, krate: CrateNum) -> bool {
    let sysroot_libs = &tcx.sess.target_tlib_path.dir;
    tcx.used_crate_source(krate)
        .paths()
        .any(|path| path.starts_with(sysroot_libs))
}
