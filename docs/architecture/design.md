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
the `unexpected_cfgs` lint entry in the [README](../../README.md#install-and-use).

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
([why](../reference/usage.md#why-configuration-is-imported-or-refused)), as is a non-UTF-8
`RUSTFLAGS`/`CARGO_ENCODED_RUSTFLAGS`. Such configuration refusals (and an
ambient immediate-abort without `--build-std`) persist a failing
`report.json`; a malformed command line (e.g. `--root a,,b`) is an argument
error that writes nothing. Option semantics are in [`usage.md`](../reference/usage.md). An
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
empty, merged as a sorted union) records non-failing conditions: a run that
checked zero roots, and each `NotInstantiated` root left after merging.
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
([`usage.md`](../reference/usage.md#instrumentation-scope)).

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

## Verification

Unit tests cover macro shapes, CLI parsing, report merging, and stable report
logic. Full toy crates under `tests/ui/` are authoritative for rustc-private
behavior, including cross-crate roots and multi-crate aggregation. The
throughput harness performs five real checker rebuilds and reports the
median instances/second. The number is machine-dependent; run `cargo bench`
locally.
