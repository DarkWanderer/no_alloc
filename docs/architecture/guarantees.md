# Guarantees

Analysis starts from each selected monomorphized `Instance`, follows resolved
calls, tail calls, compiler-generated shims, and drop glue, and detects
allocator, deallocator, reallocator, and zeroed-allocator terminals.
Function pointers, virtual dispatch, foreign calls without MIR, inline
assembly, and intrinsics outside the non-allocating intrinsic table are
rejected ([design](traversal.md#why-unresolved-edges-reject)). A
`Violation` chain names *a* reachable allocator path, the first the DFS
finds, not necessarily the one taken at runtime. Do not read it as "this is
the line that allocates" without checking.

For a `mem::swap` of a non-SSA type in a local root, the intrinsic's fallback
body is walked conservatively when a linked dependency built at the same
opt-level instantiates the same `mem::swap::<T>` (share-generics makes it
upstream-shared), even if that dependency lowered the swap in place
([fallback bodies](traversal.md#intrinsic-fallback-bodies)). On the pinned
sysroot the only edge in that body that can reject is its UB-check panic, so
this is a visible false rejection only where that panic is both in scope and
unresolvable: a host unit (build script) under `--strict`. In the default
mode the panic is out of scope, and on the target under `--strict` it ends
in `abort`, so the root passes either way.

**Panic paths are out of scope by default.** The default guarantee is *no
allocation on any non-panicking path*, under the build's own panic strategy
(`unwind` included) and recorded as `panic_paths: "out_of_scope"` on each
root's `environment` ([why](#why-panic-paths-are-out-of-scope-by-default)).
Two things end the walk without being followed:

- a call to a standard-library panic entry point named in the audited panic
  table (`crates/no_alloc_report/src/panic_table.rs`: `panic_fmt`,
  `unwrap_failed`, `expect_failed`, `slice_index_fail`, the `panic_const_*`
  overflow lang items, `begin_panic`, ...), matched by defining path;
- an `Assert` terminator (the implicit check for array bounds, arithmetic
  overflow, division by zero), whatever the panic strategy.

So `.unwrap()`, `.expect()`, indexing, `panic!()` and iterator chains pass
when nothing else in them allocates or rejects. This is a scope exclusion,
not a proof: with `std`, the `#[panic_handler]` formats and prints,
`begin_panic` boxes its payload, and none of that is examined. What *is* still examined on a
panicking path: everything the walked code does before calling the entry
point (a `String` built for a panic message is a violation), and the
unwinding cleanup of every walked body, the root's and every callee's —
the traversal visits every basic block of each body it walks, cleanup
blocks and their drop glue included. Catching a panic needs `catch_unwind`,
which rejects. Also excluded, because it only runs inside a panic: user
code that the panic machinery calls, such as a `no_std` crate's own
`#[panic_handler]` or a hook installed with `std::panic::set_hook`. A
diverging function that is not a panic (`process::abort`, `process::exit`,
`handle_alloc_error`) is not in the table and is walked or rejected like any
other call ([why](traversal.md#why-panic-entry-points-are-an-allowlist)).

`UnwindResume` and `UnwindTerminate` have no MIR callee to follow, so the
traversal treats them as terminal control flow rather than calls, but each
lowers to a call during codegen (a foreign `_Unwind_Resume`, or a
nounwind panic-handler call) that the traversal never walks. `Unreachable`
codegens to a bare LLVM `unreachable` and contains no code at all. These are
out of scope in both modes
([classification](traversal.md#terminator-classification)).

The carve-out covers a panic on one *branch* of an executable path, not a
construct whose *only* lowering is a panic. A failing validity assertion
(`mem::zeroed::<&T>()`, undefined behaviour on every call that reaches it)
and a field projection into an extern-type tail therefore reject in every
mode, by design ([why](#why-unconditional-panics-are-not-carved-out)).

**`--strict` checks panic paths too.** It compiles the crate and the standard
library with `-Cpanic=immediate-abort`, where every panic — including the
panic lang item a failing `Assert` calls — lowers to a bare `abort()` with no
handler call. The panic table is not consulted: the traversal walks panic
paths, `Assert`'s included, as ordinary edges and finds
`core::intrinsics::abort_immediate` at the end of them, so in that mode
there is no panic-path carve-out at all (`panic_paths: "checked"`). It
costs a full sysroot rebuild per run, and it cannot be combined with
`-- test` ([`usage.md`](../reference/usage.md#strict-mode)). Its verdict is
about the build the checker made: a crate shipped with `panic = "unwind"` and
checked with `--strict` still has an allocating panic runtime in its shipped
binary.

Measured over the 35 iterator patterns in `examples/iterators`, the default
mode passes 33 under both `panic = "unwind"` and `panic = "abort"`, and
`--strict` passes the same 33; the other two are a real allocation and a real
function pointer ([`iterator-subset.md`](../reference/iterator-subset.md)).

**The boundary is MIR, not the machine code.** The analysis follows the
calls the compiler puts in MIR; it does not see the ones the backend
synthesizes from it. A large struct move becomes a `memcpy` call, `f32::powf`
becomes a `powf` call, `f128` arithmetic becomes a `compiler_builtins` call;
none of these appear as MIR terminators. Those symbols are assumed to be the
platform's. A program that defines one of them itself, in Rust, and
allocates there (`#[no_mangle] extern "C" fn powf`) defeats the analysis, and
it does so whether or not any intrinsic is involved
([why not reject the intrinsics](#why-not-reject-libcall-backed-intrinsics)).

**`cargo no-alloc -- test` checks the code as compiled for tests.** Cargo
builds tests under `panic=unwind` whatever the profile says, which the
default mode handles like any other build. `--strict` cannot be combined
with `-- test` (or `--tests`/`--all-targets`), because rustc refuses to
build a libtest harness under an abort panic strategy. Under `--strict`, a
build script or proc-macro still compiles under `unwind`
([why that is not a gap](#why-host-units-under-unwind-are-not-a-gap)).

Cross-crate generic roots are checked at downstream monomorphization sites
([why](design.md#why-roots-are-discovered-at-mono-sites)).
Per-rustc fragments are merged deterministically, and unmatched or non-function
`--root` specifications are reported rather than silently disappearing. A
`#[no_alloc]` marker on a non-generic function in a non-workspace dependency
is a different case: see [`--all-crates`](../reference/usage.md#instrumentation-scope).
`async fn` roots (marked or `--root`) are a selection error, since only the
future constructor has MIR.

**Further limitations, not closed by the checker:**

- The guarantee is about the `__rust_alloc`-family entry points (the
  allocator, deallocator, reallocator, and zeroed-allocator codegen
  attributes). A direct method call on a user `#[global_allocator]` static's
  `GlobalAlloc` impl, or on an allocator crate's API, is ordinary code and is
  followed like any other call: it is a violation only if that code reaches
  the entry points.
- The checked build is not the shipped build. It uses the pinned nightly's
  standard library and compiler, sets `--cfg no_alloc_check`, and the marker
  adds `rustc_no_mir_inline` to roots. Code that differs under
  `cfg(no_alloc_check)` or under another toolchain is checked as built here.
- `--root` on an unmarked generic function can still be MIR-inlined into all
  its callers and reported `NotInstantiated`, which counts as success. The
  marker prevents this for marked roots.
- A callee with explicit linkage (`#[linkage = "weak"]` and similar) is
  rejected: the linker may bind the symbol to a different definition than the
  MIR checked. A field projection into a type with an extern-type tail is
  rejected too, in every mode: codegen lowers it to an unconditional panic
  call that no MIR edge names
  ([classification](traversal.md#terminator-classification),
  [why](#why-unconditional-panics-are-not-carved-out)).

Design rationale and operational details: [`design.md`](design.md).

## Why panic paths are out of scope by default

What most users of a no-allocation checker ask is whether the code that runs
when nothing goes wrong allocates. In a real-time or embedded context a panic
is already a failure; whether the failure path allocates is a separate,
stronger question, which `--strict` answers.

Without `--strict`, panic paths cannot be followed: every explicit panic
(`.unwrap()`, `panic!()`, the UB-check precondition inside
`slice::Iter::next`) is a call into a sysroot function the precompiled
standard library ships no MIR for, and an `Assert` under `unwind` has no
walkable callee. With those paths in scope, any root that indexes, unwraps or
iterates would reject inside the panic machinery, never at anything that
allocates, and `-- test` (always `unwind`) would be unusable. A failing assertion is a panic by
construction, so whatever it calls is on a panicking path; the default
extends that reasoning to the definition of the guarantee.

## Why unconditional panics are not carved out

The carve-out covers a panic that is one branch of an otherwise-executable
path. Two constructs lower *only* to a panic and reject in every mode:

- a failing validity assertion (`mem::zeroed::<&u8>()` and similar): codegen
  emits an unconditional `panic_nounwind`, and the program is undefined
  behaviour on every call that reaches it. The guarantee would hold only
  vacuously, so a `Pass` would certify a root that cannot run without UB;
- a field projection into an extern-type tail: the tail has no size or
  alignment, so codegen lowers the projection itself to an unconditional
  `panic_nounwind`.

Neither is a candidate for the panic table or for an out-of-scope
classification.

## Why host units under `unwind` are not a gap

A build script or proc-macro is a host artifact: Cargo always compiles it
under `unwind`, independently of `[profile.*] panic` and of
`RUSTFLAGS`/`CARGO_ENCODED_RUSTFLAGS`, which apply only to the target once
`--target` is explicit. Under `--strict` its root's `environment` therefore
says `unwind`, and the report-level `panic_strategy` is omitted because the
fragments disagree; read each root's `environment`.

This does not weaken a host root's verdict. Under `--strict`, `unwind` is the
strictest strategy for this traversal: an `Assert` rejects rather than being
excluded or walked, so a host root that passes reaches no assertion's panic
machinery at all. `UnwindResume`, `UnwindTerminate` and `Unreachable` are
handled identically in every mode and strategy, so reaching one is the same
documented exclusion on the host as on the target.

## Why not reject libcall-backed intrinsics

Rejecting the float and bulk-memory intrinsics (`sqrt`, `powf`,
`compare_bytes`, ...) would not restore soundness against a hostile
`#[no_mangle]` symbol. On the pinned toolchain, a `#[no_alloc]` function
whose entire body is `*big` for a 512-byte struct compiles to a call to
`llvm.memcpy`: the same interposable symbol, reached from a function with no
intrinsic and no `Call` terminator. Rejecting the intrinsics would reject
`x.sqrt()` while still passing the struct move next to it, and would make
DSP-shaped code uncheckable. Choosing that trade is mechanical: delete
`is_float_arithmetic` and the bulk-memory names from the intrinsic table.
