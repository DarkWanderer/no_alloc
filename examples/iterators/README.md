# iterators

The worked example behind
[`docs/reference/iterator-subset.md`](../../docs/reference/iterator-subset.md):
35 `#[no_alloc]` roots covering the iterator patterns that show up in real
non-allocating code, from `for &x in slice` to `sort_unstable`.

## Run

```bash
cd examples/iterators
cargo no-alloc -- build
```

Expect 33 passes, one rejection (`sort_in_place`, which dispatches through
a real `fn` pointer inside the sort) and one violation:
`collects_into_vec`, which allocates, reported with the chain
down to `__rust_alloc_zeroed`. Panic paths are out of scope in this mode
([why](../../docs/architecture/guarantees.md#why-panic-paths-are-out-of-scope-by-default)).

`cargo no-alloc --strict -- build` checks the panic paths too, by rebuilding
the standard library with `-Cpanic=immediate-abort`, so it takes a couple of
minutes. Measured, it gives the same 33 / 1 / 1
([strict mode](../../docs/reference/usage.md#strict-mode)).

The manifest has no `cargo-features` and no `[profile.dev] panic`:
`--strict` supplies the panic strategy for its own build.
