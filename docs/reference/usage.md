# Usage

## Marker attribute

Setup is in the [README](../../README.md#install-and-use). The macro takes no
arguments. It rejects async functions, trait methods without bodies, and
non-function items, whose executable body cannot be selected soundly. It also
rejects a second marker on the same item; a duplicate spelled through a
renamed import is caught only under the checker.

## Command line

```text
cargo no-alloc [--all-crates] [--build-std] [--strict]
               [--warn-only] [--root PATH]... -- [build|test] [CARGO_ARGS...]
```

The checker runs under `nightly-2026-10-31`, installed with the `rustc-dev`
and `rust-src` components (`llvm-tools-preview` is not needed). Select it with
`cargo +nightly-2026-10-31 no-alloc ...` or the project's
`rust-toolchain.toml`; on a mismatch the error prints the `rustup` command
that installs it.

`build` is the default. `check` is rejected because it does not produce the
monomorphized graph. `test` checks the code as compiled for tests (always
`panic=unwind`) and cannot be combined with `--strict`
([Guarantee and limitations](../architecture/guarantees.md)). The checker owns
its target and target directory, so user-supplied `--target` and
`--target-dir` are rejected. `--root` selects an unannotated function by
canonical path across the complete build; it accepts a comma-separated list
and may be repeated (`--root a,b --root c`). A malformed command line, such
as `--root a,,b`, is an argument error and writes no report.

## Instrumentation scope

By default only workspace members are instrumented (`RUSTC_WORKSPACE_WRAPPER`).
A `#[no_alloc]` marker on a non-generic function in a registry or path
dependency outside the workspace is therefore silently never analyzed: the
function does not appear in the report, unlike an unmatched `--root`, which
is reported as a selection error. A marked *generic*
function is checked wherever a workspace crate's mono graph reaches an
instantiation, including one a dependency already emitted and the workspace
crate links to under share-generics
([upstream-shared instantiations](../architecture/design.md#upstream-shared-generic-instantiations)). Pass
`--all-crates` to instrument every crate in the build (`RUSTC_WRAPPER`)
instead.

## Cargo configuration

Unless `RUSTFLAGS` or `CARGO_ENCODED_RUSTFLAGS` is set, the checked build uses
the `build.rustflags` / `target.<host>.rustflags` from your Cargo config, as a
plain `cargo build` would; `target.'cfg(...)'.rustflags` is not supported and
the run is refused (put those flags in `RUSTFLAGS`). A `rustc-wrapper` or
`rustc-workspace-wrapper` in Cargo config (or its `CARGO_BUILD_*` environment
form) is ignored for the run with a warning, because the driver must be the
only wrapper; the `RUSTC_WRAPPER` and `RUSTC_WORKSPACE_WRAPPER` environment
variables are refused (unset them for the run, e.g.
`env -u RUSTC_WRAPPER cargo no-alloc ...`). The checker compiles with the
`rustc` found on `PATH`, so a configured `build.rustc` is refused (a substitute compiler could add
`--cfg` flags the checked build would not see), as are the `RUSTC` and
`CARGO_BUILD_RUSTC` variables. A configured
`build.target` (`[build] target`, `CARGO_BUILD_TARGET`, `--config`) is
refused, since the checker always builds for the host; so is a workspace
member's `default-target` / `forced-target` (`per-package-target`). Keys starting
`NO_ALLOC_` in Cargo's `[env]` table are refused.

A non-UTF-8 `RUSTFLAGS` or `CARGO_ENCODED_RUSTFLAGS` is refused. These
configuration refusals (rustc override, `RUSTC_WRAPPER`, ambient
immediate-abort without `--build-std`, non-UTF-8 flags) persist a failing
`report.json`; operational errors and argument errors do not.

### Why configuration is imported or refused

The checked build must be the build Cargo would make. The checker exports
`RUSTFLAGS`/`CARGO_ENCODED_RUSTFLAGS`, which Cargo prefers over config
rustflags, so when the caller sets neither it reads the effective
`build.rustflags` / `target.<host>.rustflags` with `cargo config get` and
exports them ahead of its own flags, using Cargo's precedence (a non-empty
target list shadows `build`; an empty one does not; they never merge). When
the caller sets a variable, Cargo would ignore config, so nothing is
imported. The driver links its own rustc and ignores the binary Cargo passes
it, so a substitute compiler would shape the shipped build and not the
checked one; hence the `build.rustc`/`RUSTC` refusal and the driver's argv[1]
check. The checker always builds `--target <host>`, hence the target
refusals. Cargo's `[env]` table fills any variable a spawned process leaves
unset, hence the `NO_ALLOC_` refusal; the checker also sets every
`NO_ALLOC_*` variable it uses explicitly.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Checked, no findings. Includes findings downgraded by `--warn-only`, and a run that checked zero roots (see `warnings` below). |
| 1 | Findings: a root reaches the allocator, a root is rejected, or a requested root is rejected or matched nothing. |
| 2 | The check did not complete: argument error, refused toolchain, environment or configuration, a build that failed for a reason other than findings (compile error, build script, failing test under `-- test`), a mixed-sysroot rejection, or a report that could not be read or written. |

A build Cargo fails is exit 1 only when the driver had a failing verdict to
stop it on; under `--warn-only` the driver never stops the build, so a failed
build is always 2. When findings and an unrelated compile error occur in
different crates of one build, the exit code is 1.

A run that produced a report ends with one line naming it:

```text
no_alloc: 1 finding(s) in 1 checked root instance(s); report: /path/to/target/no-alloc/report.json
```

## Report

The final deterministic report is written to `no-alloc/report.json` in
Cargo's target directory (the workspace's `target/` unless
`CARGO_TARGET_DIR` or `build.target-dir` says otherwise), found with
`cargo metadata`; the lock is `no-alloc.lock` beside it.
Its `warnings` list (omitted when empty) holds conditions that leave the exit
code at 0 but are not a verified pass: a run that checked zero roots,
including one where every root was `not_instantiated`, and one entry per
marked generic root that no crate in the build instantiated. Each is also
printed on stderr.

Each checked root carries a versioned `environment` block with its typed
panic strategy, optimization and MIR optimization levels, overflow-checks
and debug-assertions settings, target triple, rustc version, the
`--all-crates`/`--build-std` settings, and `panic_paths`: `"out_of_scope"`
in the default mode, `"checked"` under `--strict`
([why](../architecture/guarantees.md#why-panic-paths-are-out-of-scope-by-default)). A `Pass`
means something different in each, so read it together with `panic_paths`.
Recording the environment per root preserves the real configuration when one
Cargo build contains both host and target artifacts. The report-level
`panic_strategy` is omitted when those artifacts disagree.

## Logging

`NO_ALLOC_LOG` is a `tracing` env-filter (for example `NO_ALLOC_LOG=debug`).
It applies to both `cargo-no-alloc` and the driver. Logging is off by
default and goes to stderr.

## Clean rebuild on every run

Every invocation runs `cargo clean --quiet` on the checker's target first,
so every run is a from-scratch rebuild. This keeps Cargo's build cache from hiding a
checker configuration change ([`design.md`](../architecture/design.md#invocation)), at the
cost of full compile time on every run.

## Strict mode

By default panic paths are out of scope: the guarantee is "no allocation on
any non-panicking path"
([why](../architecture/guarantees.md#why-panic-paths-are-out-of-scope-by-default)). `--strict` checks
them too. It rebuilds the crate and the standard library with
`-Zunstable-options -Cpanic=immediate-abort` (implying `--build-std`, and
incompatible with `-- test`, `--tests` and `--all-targets`, which rustc will
not build under an abort strategy), so every panic lowers to a bare `abort()`
the traversal walks to. The sysroot rebuild makes each run take minutes.

The checker supplies the strategy rather than the crate's manifest because
the manifest spelling (`[profile.dev] panic = "immediate-abort"`) needs
`cargo-features = ["panic-immediate-abort"]`, which makes the whole manifest
nightly-only and breaks the crate's stable build. `--build-std` is implied
because the precompiled sysroot was built with a different strategy.

### Mixed-sysroot guards

An immediate-abort crate built against a sysroot that was not rebuilt to
match would claim a guarantee the build did not earn. Plain `--build-std` with
a hand-set strategy is coherent, since Cargo rebuilds the sysroot under the
same profile and flags; only the precompiled sysroot is a mix.

- Before the build, `-Cpanic=immediate-abort` in `RUSTFLAGS`,
  `CARGO_ENCODED_RUSTFLAGS` or imported config rustflags (in any spelling
  rustc accepts, resolved by the last `-C panic=...`, the one rustc uses) is
  refused unless `--build-std` is passed. Under `--strict`, `--tests`,
  `--all-targets` and `-- test` are refused before paying for a sysroot
  rebuild rustc would refuse anyway. `--test`, `--bench` and `--benches` are
  not: they may name a `harness = false` target that builds fine, and telling
  those apart would need Cargo's target metadata.
- After the build, any verdict-bearing fragment reporting `immediate_abort`
  without `--build-std` is rejected. This catches the routes the pre-flight
  check cannot see (the manifest, a `[profile.*] panic` key in config,
  `--profile`). It reads the raw fragments, because the merged
  `panic_strategy` is omitted when a host unit disagrees with the target.
  The rejection goes into `selection_errors` in `report.json` itself, so a
  consumer reading the file sees a failure, not a bare `Pass`.

## Examples

[`examples/basic`](../../examples/basic) is a runnable example;
[`examples/iterators`](../../examples/iterators) holds the 35 iterator patterns
behind [`iterator-subset.md`](iterator-subset.md).
