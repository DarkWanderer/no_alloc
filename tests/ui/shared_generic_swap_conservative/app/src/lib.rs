// KNOWN FALSE REJECTION, pinned so a change is noticed, not endorsed as
// desirable. With share-generics on at opt-level 0, `dep` (also opt-level 0)
// exports `mem::swap::<[u64; 16]>`, so `should_codegen_locally` reports the
// instance as upstream-shared and the checker walks the fallback body even
// though `dep` lowered the swap in place. Conservative: reject, don't assume.
//
// The fallback's only rejecting edge, its UB-check panic, is out of scope
// in the default mode, so this root passes and the false rejection is not
// visible here; the conservative walk itself still happens
// (docs/architecture/traversal.md, 'Intrinsic fallback bodies').
//
// The re-export is what links `dep` into the artifact; without it no upstream
// instantiation is linked and this root passes.
pub use shared_swap_dep::swap_big;

#[no_alloc_check::no_alloc]
pub fn local_swap(a: &mut [u64; 16], b: &mut [u64; 16]) {
    core::mem::swap(a, b)
}
