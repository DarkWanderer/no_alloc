# Design

## Packages

- `no_alloc_check` is the stable-compatible proc macro. Its marker is inert
  unless the checker supplies `cfg(no_alloc_check)` and registers the
  `no_alloc_tool` attribute namespace; under the cfg it also adds
  `rustc_no_mir_inline` ([why](#why-a-cfg-gated-tool-attribute)).
- `no_alloc_report`: stable serde/report and root-spec logic.
- `no_alloc_analysis`: rustc-private root discovery and traversal.
- `cargo-no-alloc` installs both `cargo-no-alloc` and `no-alloc-driver`.

The macro and report crates have no rustc-private dependency. The driver and
analysis require exactly `nightly-2026-10-31` and Linux.

### Why a cfg-gated tool attribute

A root marker must work on stable, leave no trace in a normal build, and be
readable by the nightly driver. `#[no_alloc_check::no_alloc]` expands to the
item unchanged with one attribute prepended:

```rust
#[cfg_attr(no_alloc_check, no_alloc_tool::root, rustc_no_mir_inline)]
```

`cfg_attr` is evaluated in the user's crate, so in a normal build it
disappears: no nightly features, no codegen difference, no metadata residue.
The checker passes `--cfg no_alloc_check` and
`-Zcrate-attr=feature(register_tool)`, `-Zcrate-attr=register_tool(no_alloc_tool)`,
`-Zcrate-attr=feature(rustc_attrs)` and `-Zcrate-attr=allow(internal_features)`,
so the surviving `#[no_alloc_tool::root]` is a registered, codegen-inert tool
attribute. Rustc encodes it in cross-crate metadata, so roots are discovered
by reading the attribute and no sidecar index exists. `rustc_no_mir_inline`
stops a marked generic root from being MIR-inlined into every caller, which
would leave no mono item and a `NotInstantiated` report that counts as
success (`tests/ui/inlined_generic_root`). The tool namespace,
`no_alloc_tool`, is distinct from the crate name. The one cost to users is
the `unexpected_cfgs` lint entry in the [README](../README.md#install-and-use).

Why not:

- an unconditional tool attribute: it forces `#![feature(register_tool)]`
  and nightly on every build;
- a marker trait or const: it has codegen presence (a symbol, a vtable
  entry) and does not attach to `fn` items the way an attribute does;
- a doc-comment or naming convention: stringly typed, with no compiler check
  that the marker is on the item the user means.

## Invocation

Cargo external subcommands receive `no-alloc` as their first forwarded
argument; the wrapper removes it before parsing checker flags. Only `build`
and `test` are accepted because `check` does not populate the codegen mono
graph. Forced `--target`, `--target-dir`, and `-Zbuild-std` options are placed
before a test-runner `--` separator. `--strict` implies
`-Zbuild-std`, adds `-Zunstable-options -Cpanic=immediate-abort` to the
injected rustc flags (so the checked crate's manifest needs no nightly-only
keys), and sets `NO_ALLOC_STRICT=1` so the driver walks panic
paths instead of stopping at them
([`guarantees.md`](guarantees.md#why-panic-paths-are-out-of-scope-by-default)).
`NO_ALLOC_STRICT` is set on every run, derived from the same value that
injects the panic strategy, so checking panic paths over a sysroot that still
has its panic runtime is not a representable invocation.

The wrapper uses the executable named by `CARGO`, preserves existing Rust
flags, and ignores (with a warning) rustc-wrapper configuration, since the
driver must be the only wrapper. It resolves `rustc` from `PATH`, hands that
path to Cargo as `RUSTC`, and the driver refuses to run if its argv[1] is any
other compiler; `RUSTC`/`CARGO_BUILD_RUSTC`, a configured `build.rustc` or
`build.target`, a member's `default-target`/`forced-target`, and
`NO_ALLOC_*` keys in Cargo's `[env]` table are refused
([why](usage.md#why-configuration-is-imported-or-refused)), as is a non-UTF-8
`RUSTFLAGS`/`CARGO_ENCODED_RUSTFLAGS`. Such configuration refusals (and an
ambient immediate-abort without `--build-std`) persist a failing
`report.json`; a malformed command line (e.g. `--root a,,b`) is an argument
error that writes nothing. Option semantics are in [`usage.md`](usage.md). An
exclusive `target/no-alloc.lock` prevents concurrent checker runs in one
workspace. Normal mode cleans workspace-member artifacts in the dedicated
target; `--all-crates` cleans the complete checker target, so checker
configuration or binary changes cannot be hidden by Cargo's cache.

## Roots and reports

The driver scans `collect_and_partition_mono_items` for local and foreign
annotated function `Instance`s. This discovers generic dependency roots at the
downstream crate where each concrete instantiation exists. Uncalled,
non-generic local roots are seeded directly; uncalled generic definitions are
reported as `NotInstantiated` unless another fragment contains an instance.
Generic instantiations that an upstream crate emitted (share-generics) are
absent from that set, so a second walk over resolved callees not codegened
locally adopts marked generic roots found there
([details](#upstream-shared-generic-instantiations)); a fn
pointer reachable only from a `static` initializer, local or upstream, is not
covered. `async fn` roots, including ones found by that walk, are selection
errors: only the future constructor has MIR, and the body that runs is a
separate coroutine (`tests/ui/async_root_reject`).

Every rustc process atomically writes a uniquely named report fragment. Each
checked root records the `Environment` (panic strategy, opt-level,
mir-opt-level, overflow-checks, debug-assertions, target triple, rustc
version, `--all-crates`/`--build-std`, `panic_paths`) its verdict was proven
under; `NotInstantiated` markers have no verdict and no environment.
Recording it per root preserves legitimate differences between host and
target artifacts in one Cargo build. The panic strategy is the one rustc
used (`tcx.sess.panic_strategy()`), not the flag the user typed, since
`RUSTFLAGS` can set it too. A checked root from a
legacy fragment with no recorded environment becomes a `selection_error`
rather than being silently relabelled. The wrapper merges fragments
deterministically, removes duplicates and superseded `NotInstantiated`
entries, validates every requested root across the complete build, and
atomically writes `target/no-alloc/report.json`. Concurrent compiler processes
never share an output filename. A top-level `warnings` list (omitted when
empty, merged as a sorted union) records non-failing conditions such as a run
that checked zero roots.
Report write failures are operational errors even under `--warn-only`.

### Why roots are discovered at mono sites

A generic root defined in a dependency has no concrete body there; its
behaviour depends on downstream substitutions. Each analyzed crate therefore
scans its own mono item set, and cross-crate metadata supplies the marker.
Process-unique fragments plus one locked merge mean parallel rustc processes
cannot lose reports to last-writer-wins races, and an unmatched `--root` is
reported rather than disappearing. This does not extend to markers: without
`--all-crates`, a marked non-generic function in a non-workspace dependency
is never instrumented and never appears in the report
([`usage.md`](usage.md#instrumentation-scope)).

### Upstream-shared generic instantiations

Under `-Zshare-generics` (the default at opt-level 0, and always for
`#[inline(never)]`), a generic instantiation an upstream crate already
emitted is linked to rather than codegened locally, so it is absent from the
local mono item set. `discover_upstream_shared` repeats the collector's walk
from every local mono item with its per-instance query `items_of_instance`
(`UsedItems`), so calls, drops, reify and unsize casts, and fn items in
consts all count. It recurses into every `Fn` neighbour that is not itself a
local mono item, including bodies the local collector never walks, and adopts
any marked *generic* root it meets. The query drops neighbours
`should_codegen_locally` rejects, which are exactly the shared ones, so the
driver wraps that hook (`override_providers`) and the walk calls the query's
provider directly with the wrapper widened to upstream instances whose MIR is
available; every other query sees the real hook. Not covered: a shared
generic fn pointer stored only in a `static` initializer (the walk is seeded
with `MonoItem::Fn`s only, and the hook wrapper excludes statics). Restricting
adoption to generic roots keeps the rule above: a marked non-generic function
in a non-workspace dependency still needs `--all-crates`. Pinned by
`tests/ui/cross_crate_shared_generic`, `_release` and `_fnptr`.

`--root`-selected unmarked generic functions have no `rustc_no_mir_inline`
and can still be MIR-inlined away
([`guarantees.md`](guarantees.md)).

## Traversal

Traversal is per monomorphized `Instance`, with cycle detection keyed by the
instance (plus whether the caller is codegened locally, see
[fallback bodies](#intrinsic-fallback-bodies)) rather than `DefId`. Allocator
leaf detection precedes MIR-availability checks because allocator shims are
declarations without ordinary MIR. Leaves are identified by
`CodegenFnAttrFlags`, never by symbol name.

Resolved calls, tail calls, compiler-generated shims, and required drop glue
are traversed. A call edge resolves from the callee operand's type, so a
function item passed as a callback is followed like any other callee
([why](#why-call-edges-resolve-from-the-operand-type)). Function pointers,
virtual dispatch, MIR-less foreign calls, and inline assembly reject.
Intrinsics are classified against the non-allocating intrinsic table in
`no_alloc_report` rather than rejected wholesale
([why](#why-intrinsics-are-classified-not-rejected)); an intrinsic not
in the table rejects, named. Callees with explicit linkage, and field
projections into extern-type tails, also reject
([classification](#callee-body-classification)). All edges in a body are
considered; allocation violations take priority over rejections.

Terminal unwind control flow is not a call
([classification](#terminator-classification)). By default panic paths are
out of scope
([why](guarantees.md#why-panic-paths-are-out-of-scope-by-default)): an
assertion is not followed, and a call to a sysroot panic entry point in the
audited panic table (`no_alloc_report::is_panic_entry_point`, keyed by
defining path) ends the walk. That is a scope exclusion, not a proof
([`guarantees.md`](guarantees.md)). Under `--strict`, which rebuilds
std with `-Cpanic=immediate-abort`, the table is not consulted: panic paths,
including the lang item an assertion calls, are real, walkable edges ending
in `intrinsics::abort_immediate` and need no exclusion. Measured
consequences: [`iterators.md`](iterators.md).

### Why per instance, not per definition

Whether a generic function allocates can depend on its type arguments: trait
dispatch, drop glue and specialization resolve differently per
instantiation. Analysis therefore runs on `Instance` nodes from
`collect_and_partition_mono_items`, and a verdict is per instantiation; two
instantiations of one generic root can differ (`tests/ui/generic_split`). In
an `Instance` all type parameters are concrete, so `Instance::try_resolve`
follows trait calls to their impl without trait resolution of our own. A
generic root with no instantiation has no MIR to walk and is reported
`NotInstantiated`, not a failure. The analysis runs only where codegen
happens, because the mono item graph is a codegen artifact.

Why not definition-site analysis with a signature contract ("allocates iff
`T::method` allocates"): it needs trait bounds strong enough to make the
contract sound, which most code lacks and the tool cannot infer, or it
degrades to the same rejection of anything non-concrete while being harder
to implement and explain.

### Why unresolved edges reject

An edge that represents a possible call but cannot be resolved to one
concrete MIR body is rejected, never assumed benign. Rejection is not
path-sensitive: it fires even in a branch that can never execute. False
positives from opaque calls are accepted in preference to a false proof.
Every match below is exhaustive, so a new `TerminatorKind`, `InstanceKind` or
`ShimKind` in a future toolchain fails to compile until it is classified.
A rejection that looks wrong is a bug to fix soundly or a scope exclusion to
document in [`guarantees.md`](guarantees.md), never a special case.

### Terminator classification

Terminators that call nothing in MIR are "safe" in the sense of out of scope
for the guarantee, not proven allocation-free.

| Terminator | Classification |
|---|---|
| `Call`, `TailCall` | Traverse a resolved instance, otherwise reject. A callee whose operand type is `FnDef` is resolved; an intrinsic is classified against the intrinsic table; a panic entry point ends the walk by default |
| `Drop` | Traverse required drop glue; a no-op drop is safe; a `dyn` place rejects |
| `InlineAsm` | Reject as opaque |
| `Assert` | Default mode: out of scope under every panic strategy. `--strict`: rejects under `unwind`, out of scope under `abort`, traversed into the panic lang item codegen calls (chosen as `codegen_assert_terminator` chooses it) under `immediate-abort` |
| `Goto`, `SwitchInt`, `Return` | Safe control flow |
| `Unreachable` | Safe: codegens to a bare LLVM `unreachable`, no code |
| `UnwindResume`, `UnwindTerminate`, terminate-on-unwind | Out of scope: no MIR callee, but each lowers to a codegen-time call (a foreign unwind routine, or a nounwind panic-handler call) that is not followed |
| pre-lowering coroutine and false-edge forms | Reject as unexpected at this stage |

A `Drop` of a `dyn` place rejects before glue is built: the glue's body is
another `Drop` of the same place, which would resolve to the same instance
and pass as a completed cycle, while codegen calls the concrete destructor
through the vtable. An explicit `ptr::drop_in_place::<dyn T>` does build the
glue and rejects on its residual `Drop` (`tests/ui/drop_dyn_arena`).

Statements are audited too. `Rvalue::ThreadLocalRef` rejects: rustc
documents it as a runtime operation that executes code, and on some TLS
models it lowers to `__tls_get_addr` with no MIR callee. A
`ProjectionElem::Field` into a type whose `struct_tail_for_codegen` is
`ty::Foreign` rejects: codegen computes the tail's size through
`size_and_align_of_dst`, whose `Foreign` arm emits a `panic_nounwind` call no
MIR names. The rule does not mirror the offset condition under which codegen
takes that path; any such projection rejects, recorded as pending so an
allocator violation elsewhere in the body still wins. Every other `Rvalue`
and statement is call-free.

### Callee body classification

Whether a callee has a walkable body is decided by its `InstanceKind`, not by
`is_mir_available(instance.def_id())`, which answers the wrong question for a
shim: its `DefId` is the trait method it stands for, while its MIR is built on
demand.

| `InstanceKind` / `ShimKind` | Classification |
|---|---|
| `Item` | Traverse if MIR is available and the item is not foreign, otherwise reject. Reject an item with `linkage`/`import_linkage` attributes: the linker may bind the symbol to another definition |
| `Intrinsic` | Classify against the intrinsic table, walking its fallback body whenever codegen may call it; reject an unlisted intrinsic |
| `LlvmIntrinsic` | Reject: no callable MIR |
| `Virtual` | Reject: the vtable callee is not statically known |
| `Shim(VTable)`, `Shim(Reify)`, `Shim(FnPtr)`, `Shim(ClosureOnce)` | Traverse: the body exposes its call to the call-edge classifier |
| `Shim(DropGlue)` | Traverse for concrete types; `dyn` as above |
| `Shim(Clone)` | Traverse: a trivial copy or the per-field clone calls |
| `Shim(FnPtrAddr)` | Traverse: a call-free pointer cast |
| `Shim(ThreadLocal)` | Reject: TLS access can lower to a runtime call with no MIR callee |
| `Shim(ConstructCoroutineInClosure)`, `Shim(FutureDropPoll)`, `Shim(AsyncDropGlue)`, `Shim(AsyncDropGlueCtor)` | Reject: not audited |

Every shim arm was checked against `rustc_mir_transform::shim::make_shim` on
the pinned nightly.

### Why call edges resolve from the operand type

A callback that reaches its call site as a function item rather than a
closure is common in std (`Iterator::max` is `max_by(Ord::cmp)`). Shim bodies
call the function they wrap by moving it out of a local, so asking whether the
callee is a MIR constant of `FnDef` type would reject it as a function
pointer. Instead, a callee operand whose type is `ty::FnDef` names one
function and resolves; anything else is a function pointer and rejects.
Generic arguments that still carry bound variables reject rather than being
unwrapped: that cannot happen from a monomorphized root, and if it does it
should be a finding, not an ICE. This widens what is followed, not what is
assumed: a shim wrapping a virtual call still lands on `Virtual` and rejects.

### Why intrinsics are classified, not rejected

A foreign callee is unresolved: the traversal does not know what runs. An
intrinsic is fully resolved; it lacks MIR because its body is what the
backend emits. Rejecting it made every iterator uncheckable, rejecting at
`intrinsics::abort` and `cold_path`, never at anything that allocates.

`crates/no_alloc_report/src/intrinsic_table.rs` lists intrinsics whose
lowering contains no call into Rust code; they are terminal.

- It is an allowlist and a soundness surface: each entry asserts that the
  compiler's lowering cannot reach the allocator or emit a Rust call. An
  unlisted intrinsic rejects, named, so a new one rejects until classified.
- Entries match `ty::IntrinsicDef::name`, the compiler's own dispatch key,
  not a linker symbol.
- Never listed: intrinsics that run a caller-supplied function
  (`catch_unwind`, `const_eval_select`, `contract_check_requires`,
  `contract_check_ensures`, `autodiff`, `offload`). Not audited, so absent:
  `const_allocate`, `const_deallocate`, `const_make_global`, and the SIMD,
  GPU, `va_*` and `rustc_peek` families.
- The validity assertions (`assert_inhabited`, `assert_zero_valid`,
  `assert_mem_uninitialized_valid`) compile to nothing for a type that meets
  the requirement and to a `panic_nounwind` call for one that does not, a
  function synthesized after MIR. They are absent from the table and
  classified per instantiation with codegen's own
  `check_validity_requirement`: requirement holds, terminal; fails or layout
  unknown, reject (`tests/ui/validity_assert`).

The allocator leaf check runs before the intrinsic check, so a
classification can never mask an allocator terminal. The table is keyed on
names from the pinned nightly, so a toolchain bump must re-check it: a
renamed intrinsic becomes unlisted (safe: it rejects), but a reused name
whose lowering changed would not be caught.

### Intrinsic fallback bodies

The table vouches for the backend's lowering, and the backend does not always
lower: an intrinsic with a Rust fallback body is codegened as a call to that
body when the backend has no arm for it, and `typed_swap_nonoverlapping`
(`mem::swap`) is deliberately lowered that way for a non-SSA type when
optimizing. The traversal walks a listed intrinsic's fallback body whenever
rustc's mono collector would emit it: a fallback exists and the backend has
not declared the intrinsic in `replaced_intrinsics`, unless
`-Zforce-intrinsic-fallback` is set.

The one per-instantiation choice in `codegen_intrinsic_call`, swapping in
place for an SSA-standalone type or at `opt-level = 0`, is mirrored so
`mem::swap` is not rejected for a body codegen never calls. Opt-level belongs
to the session that codegens the caller, so the `opt-level = 0` shortcut
applies only to a caller codegened in this crate: a root is local if
`should_codegen_locally` holds for it (every local definition, reachable or
not); a callee is local only if its caller is and
`should_codegen_locally(callee)` holds, which is false for an upstream
non-generic and an upstream-shared generic. The SSA-standalone test is
layout-based and applies everywhere.

The cost is a conservative false rejection, described in
[`guarantees.md`](guarantees.md), when a linked dependency at the same
opt-level instantiates the same `mem::swap::<T>`. On the pinned sysroot the
fallback's only rejecting edge is its UB-check panic, so the walk and the
per-caller rule are observable only in a host unit under `--strict`
(`tests/ui/strict_host_panic_reject`, `strict_host_fallback_upstream_opt`).

### Why panic entry points are an allowlist

`crates/no_alloc_report/src/panic_table.rs` names each sysroot function
every path through which ends in a panic (`core::panicking::panic_fmt`,
`core::option::unwrap_failed`, `core::panicking::panic_const::*`,
`alloc::raw_vec::capacity_overflow`, `std::panicking::begin_panic`, ...),
checked against the pinned sysroot's source. Each entry is a soundness claim;
a toolchain bump must re-check them, because a renamed function silently
leaves the table (safe: it is walked or rejects) while a function whose body
stops panicking on some path would not be caught. Only a plain
`InstanceKind::Item` matches, checked after the allocator leaf and before
body resolution.

The key is the crate-qualified defining path built from the `DefPath`, not
`def_path_str`, which prints the visible re-export, omits the crate for a
local item, and varies with printing context. A crate counts as `core`,
`alloc` or `std` only if it defines that library's anchor lang item
(`panic_fmt`, `owned_box`, `begin_panic`), so a user module path cannot
impersonate one (`tests/ui/panic_table_user_path`). The residual is a crate
that *is* the anchor: with no real `std`/`alloc` in the graph, a crate named
`std` or `alloc` (or a `#![no_core]` crate named `core`) defining the anchor
lang item itself would be accepted. That needs `#![feature(lang_items)]` and
a crate name Cargo normally refuses, so it is deliberate, not accidental.

Why not:

- panic lang items only: they cover what codegen calls for an `Assert`, but
  not `unwrap_failed`, `expect_failed`, `slice_index_fail` or the `RefCell`
  borrow failures, which are ordinary functions;
- any diverging sysroot function: `process::abort`, `process::exit` and
  `handle_alloc_error` diverge without panicking. A path that allocates and
  then aborts is a non-panicking path, and `handle_alloc_error` is what an
  allocation failure calls, so excusing it would excuse the allocator.
  Divergence is a type-level fact; "is a panic" is a claim about the body.

A `-> !` function not in the table is walked or rejected like any other
callee (`tests/ui/panic_table_unknown_rejects`).

## Verification

Unit tests cover macro shapes, CLI parsing, report merging, and stable report
logic. Full toy crates under `tests/ui/` are authoritative for rustc-private
behavior, including cross-crate roots and multi-crate aggregation. The
throughput harness performs five real checker rebuilds and reports the
median instances/second. The number is machine-dependent; run `cargo bench`
locally.
