# no_alloc — notes for coding agents

Rules that bind every contributor live in [CONTRIBUTING.md](CONTRIBUTING.md);
follow them. In particular:

- Soundness ("reject, don't assume"; per-instantiation verdicts; the
  intrinsic and panic tables are allowlists — never add a name to make
  something pass): [CONTRIBUTING.md#soundness](CONTRIBUTING.md#soundness);
  rationale in [docs/architecture/traversal.md](docs/architecture/traversal.md).
- Pinned nightly and the stable-only crates:
  [CONTRIBUTING.md#toolchain](CONTRIBUTING.md#toolchain).
- Verification commands: [CONTRIBUTING.md#build-and-test](CONTRIBUTING.md#build-and-test).
- `tests/ui/` layout, blessing, `checker-args`/`checker-env`, new case per
  rule change: [CONTRIBUTING.md#regression-tests](CONTRIBUTING.md#regression-tests).
- Measured iterator numbers to re-run after traversal changes:
  [CONTRIBUTING.md#iterator-measurements](CONTRIBUTING.md#iterator-measurements).
- Why `cargo no-alloc` never runs `cargo check`:
  [CONTRIBUTING.md#manual-verification](CONTRIBUTING.md#manual-verification).
- Architecture: [docs/architecture/design.md](docs/architecture/design.md);
  scope of the guarantee:
  [docs/architecture/guarantees.md](docs/architecture/guarantees.md).

## Agent-only rules

- Never run `cargo publish`, `cargo release`, the release workflow, or any
  other publishing step unless the user explicitly asks for it. Publishing is
  permanent; the procedure is in [docs/release/releasing.md](docs/release/releasing.md).
