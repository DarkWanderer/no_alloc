# no_alloc

[![CI](https://github.com/DarkWanderer/no_alloc/actions/workflows/ci.yml/badge.svg)](https://github.com/DarkWanderer/no_alloc/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/cargo-no-alloc.svg)](https://crates.io/crates/cargo-no-alloc)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

`no_alloc` statically checks that selected Rust function instances cannot
reach the global allocator.

## Install and use

The checker runs on Linux only and needs the `nightly-2026-12-20` toolchain.

Add the marker macro, then install the Cargo command:

```bash
cargo add no_alloc_check@0.4.0
rustup toolchain install nightly-2026-12-20 --component rustc-dev,rust-src
cargo +nightly-2026-12-20 install cargo-no-alloc --version 0.4.0
```

Mark functions and concrete methods (the attribute builds on stable):

```rust
#[no_alloc_check::no_alloc]
fn process(sample: f32) -> f32 {
    sample * 0.5
}
```

In the crate that uses the attribute, add:

```toml
[lints.rust]
unexpected_cfgs = { level = "warn", check-cfg = ['cfg(no_alloc_check)'] }
```

Run the checker with Cargo arguments after `--`:

```bash
cargo +nightly-2026-12-20 no-alloc -- build
```

Or set `channel = "nightly-2026-12-20"` in the project's
`rust-toolchain.toml` and run `cargo no-alloc -- build`.

Full reference: [`docs/reference/usage.md`](https://github.com/DarkWanderer/no_alloc/blob/main/docs/reference/usage.md).

## Documentation

- [Documentation index](https://github.com/DarkWanderer/no_alloc/blob/main/docs/README.md)
- [Guarantees and limitations](https://github.com/DarkWanderer/no_alloc/blob/main/docs/architecture/guarantees.md)
- [Contributing](https://github.com/DarkWanderer/no_alloc/blob/main/CONTRIBUTING.md)

## License

Licensed under either [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT).
