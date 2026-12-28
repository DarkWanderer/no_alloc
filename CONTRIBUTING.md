# Contributing

## Toolchain

The checker and its rustc-internals crates (`rustc_middle`, `rustc_interface`,
...) are pinned to `nightly-2026-12-20` in `rust-toolchain.toml`, and the
tool is Linux-only. Do not bump the nightly casually: those crates have no
stability guarantee across nightlies, and the driver's API usage is verified
against this exact version. Why the analysis runs on rustc's monomorphized
instance graph: [`docs/architecture/traversal.md`](docs/architecture/traversal.md#why-per-instance-not-per-definition); package split:
[`docs/architecture/design.md`](docs/architecture/design.md#packages).

```bash
rustup toolchain install nightly-2026-12-20 --component rustc-dev,rust-src,llvm-tools-preview
```

`no_alloc_report` and `no_alloc_check` have no `rustc_private` dependency
and must stay buildable and testable on stable.
Keep rustc-internals types out of them; convert at the boundary in
`no_alloc_analysis`.

### Bumping the nightly

Renovate is disabled for the pin (`.github/renovate.json5`); bump it by hand:

1. Replace the date, rustc release and commit hash everywhere this lists:
   `git grep -nE 'nightly-2026-12-20|1\.103\.0|1e69bab43' -- ':!CHANGELOG.md' ':!tests/ui/'`
2. Re-audit the [intrinsic](docs/architecture/traversal.md#why-intrinsics-are-classified-not-rejected)
   and [panic](docs/architecture/traversal.md#why-panic-entry-points-are-an-allowlist)
   tables against the new sysroot.
3. [Re-bless](#regression-tests) the UI snapshots and explain any changed verdict.
4. Re-run the [iterator measurements](#iterator-measurements).
5. Add a `CHANGELOG.md` entry: users must reinstall the toolchain.

## Build and test

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace   # tests/ui.rs runs the built binaries; cargo test does not build them
cargo test --workspace
cargo llvm-cov --workspace --summary-only -- --skip ui_matrix
cargo bench
cargo audit
```

`no_alloc_analysis` sets `test = false` in `[lib]` (see its `Cargo.toml`):
the rustc-private sysroot crates it depends on ship dylib+rmeta only, no
rlib, so Cargo's unittest harness fails to link it even with zero
`#[test]` functions. `tests/ui.rs` exercises it end-to-end instead, driving
the built `cargo-no-alloc`/`no-alloc-driver` binaries against fixtures.
`cargo test --workspace <filter>` can still try to link it despite
`test = false`; on link errors, run unfiltered, or use
`cargo +stable test -p no_alloc_check -p no_alloc_report` for the
stable-only subset.

## Regression tests

Each case under `tests/ui/<case>/` is a full toy crate with:

- `expected.json`: the test; asserted against the checker's report.
- `expected.stderr`: a snapshot of compiler/checker stderr. Re-bless with
  `NO_ALLOC_BLESS=1 cargo test ...`; do not hand-edit.
- optionally `checker-args` (checker flags, one per line) for a case whose
  subject is a non-default checker configuration, and `checker-env`
  (`NAME=value` per line) for a case whose subject is a refusal caused by
  the caller's environment, and `expected-exit` (the exit code) for a case
  that should not exit 0 on a passing report or 1 on a failing one, such as
  a refusal or a build error (2). See the module docs of `tests/ui.rs`.

An edge-table rule or leaf-set change needs a new case, not an assertion
added to an existing one. Name each case for the one thing it exercises
(`dyn_reject`, `drop_field`, `panic_abort`, ...).

## Soundness

Any change to `crates/no_alloc_analysis` must preserve "reject, don't
assume" for unresolved call edges
([why](docs/architecture/traversal.md#why-unresolved-edges-reject)). Do not special-case an
edge kind into "assume safe" to make a test pass. A rejection that looks
wrong is either a bug to fix soundly or a scope exclusion to document in
[`docs/architecture/guarantees.md`](docs/architecture/guarantees.md).

Analysis runs on the monomorphized instance graph
(`collect_and_partition_mono_items`), not on function definitions
([why](docs/architecture/traversal.md#why-per-instance-not-per-definition)). A verdict is per-instantiation;
do not memoize or report results by `DefId` alone.

The intrinsic table (`crates/no_alloc_report/src/intrinsic_table.rs`) and
the panic entry-point table (`crates/no_alloc_report/src/panic_table.rs`)
are allowlists, and each entry is a soundness claim. Unknown names reject;
do not add a name, or "complete a family", to make something pass.

- Adding an intrinsic asserts that its lowering cannot call into Rust code.
  Never add one that runs a caller-supplied function (`catch_unwind`,
  `const_eval_select`, the contract checks), nor the validity assertions
  (`assert_inhabited` and friends), which are classified per instantiation
  in `traversal.rs`
  ([why](docs/architecture/traversal.md#why-intrinsics-are-classified-not-rejected)).
- Adding a panic entry point asserts that *every* path through that sysroot
  function ends in a panic; diverging is not enough (`process::abort`,
  `process::exit` and `handle_alloc_error` must never be added). Keys are
  crate-qualified defining paths, not `def_path_str` output
  ([why](docs/architecture/traversal.md#why-panic-entry-points-are-an-allowlist)).

## Iterator measurements

The pass/reject counts for `examples/iterators` are measured facts in
`docs/reference/iterator-subset.md`, `docs/architecture/guarantees.md`,
`examples/iterators/README.md` and `examples/iterators/src/main.rs`. After a
traversal change, re-run the example in every configuration
`docs/reference/iterator-subset.md` tabulates and update all four.

## Manual verification

`cargo no-alloc` invokes `cargo build`/`cargo test`, never `cargo check`:
the monomorphized graph does not populate without reaching codegen. What each
run rebuilds: [`docs/reference/usage.md`](docs/reference/usage.md#rebuild-on-every-run).

## Releasing

See [`docs/release/releasing.md`](docs/release/releasing.md).

## License

By contributing, you agree that your contributions are licensed under either
[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at the user's option,
matching the rest of the project.
