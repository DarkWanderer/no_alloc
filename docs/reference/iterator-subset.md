# Iterator subset

Iterators are the case where "does this reach the allocator?" and "can this
tool prove it?" come apart the furthest. `slice.iter().map(..).sum()`
allocates nothing at runtime, but the standard library code behind it
reaches the panic machinery at almost every step.

Everything in the tables comes from
[`examples/iterators`](../../examples/iterators), which is 35 `#[no_alloc]`
roots you can re-run yourself, measured on `nightly-2026-12-20`.

## The short version

```bash
cargo no-alloc -- build            # panic paths out of scope (default)
cargo no-alloc --strict -- build   # panic paths checked too
```

Iterator code reaches the panic machinery everywhere: `slice::Iter::next`
calls `usize::unchecked_sub`, whose UB-check precondition calls
`core::panicking::panic_nounwind_fmt`, and overflow checks in adapters lower
to `Assert` terminators. In the default mode those are panic paths, out of
scope ([why](../architecture/guarantees.md#why-panic-paths-are-out-of-scope-by-default)): the
walk stops at the panic entry point. Under `--strict` the crate and the
standard library are rebuilt with `-Cpanic=immediate-abort`, so every panic
lowers to a bare `abort()`, and the walk goes all the way down to it.

| Configuration | Roots passing (of 35) |
|---|---|
| default (`panic = "unwind"`) | 33 |
| default, `[profile.dev] panic = "abort"` | 33 |
| `--strict` | 33 |

The other two are a real allocation and a real function pointer, both
described below, and they are the same two in every configuration.

The rows mean different things. A default-mode `Pass` says no allocator is
reachable except through a panic; a `--strict` `Pass` also says the panic
paths (compiled to `abort`) cannot allocate. `report.json` records which, as
`panic_paths` on each root's `environment`.

## What passes

All of these pass in every configuration above, on `&[f32]`/`&[u32]` slices:

| Category | Patterns |
|---|---|
| Driving an iterator | `for &x in slice`, `iter.next()`, `iter_mut`, `0..n`, `(0..n).step_by(2)`, `[T; N]::into_iter` |
| Consuming | `sum`, `fold`, `for_each`, `count`, `nth` |
| Searching | `any`, `all`, `find`, `position` |
| Adapters | `map`, `filter`, `enumerate`, `zip`, `chain`, `skip`, `take`, `take_while`, `rev`, `copied`, `peekable` |
| Slice views | `chunks_exact`, `rchunks`, `windows`, `binary_search` |
| Comparison and callbacks | `max`, `max_by(\|a, b\| a.cmp(b))`, `min_by_key`, `flat_map`, `.scan(..).last()` |

Nothing here is a special case in the checker: each one is walked to its
leaves, and the leaves are arithmetic, memory primitives, and either a panic
entry point (default) or `abort` (`--strict`).

## What is still rejected

One root rejects: `slice.sort_unstable()`.

```
sort_in_place
  core::slice::<impl [T]>::sort_unstable
    core::slice::sort::unstable::sort
      core::slice::sort::unstable::ipnsort
        core::slice::sort::unstable::quicksort::quicksort
          core::slice::sort::unstable::quicksort::partition
            callee is a function pointer, not a statically resolvable body
```

`partition` selects its implementation through an actual `fn` pointer, so
there is no single body for the traversal to walk to, and it
[rejects rather than assumes](../architecture/traversal.md#why-unresolved-edges-reject). Neither mode changes that: the `fn` pointer is real, not a
modelling gap.

## The control case

`collects_into_vec` — `iter.copied().collect::<Vec<_>>()` — is reported as a
violation in *every* configuration, with the chain down to
`alloc::alloc::__rust_alloc_zeroed`: neither leaving panic paths out of
scope nor rebuilding std makes an allocating pattern pass.

## Caveats

- The default verdict excludes panic paths. With `std`, a panic formats
  and prints, which allocates; the default mode does not look. If that
  matters, use `--strict`, whose verdict covers the panic paths as compiled
  to `abort`.
- A `--strict` verdict is about the build the checker made. A crate
  checked with `--strict` and shipped with `panic = "unwind"` has a panic
  runtime in its shipped binary that allocates. What was proven is that the
  *non-panicking* code contains no allocation, and that under an immediate
  abort there is no panic path that allocates either.
- Verdicts are per-instantiation ([why](../architecture/traversal.md#why-per-instance-not-per-definition)).
  `sum::<f32>` passing says nothing about `sum::<MyType>`, whose `Add` impl
  is a different instance.
- The tables are pinned to `nightly-2026-12-20`. They are statements
  about how that toolchain's standard library is written, not about the
  `Iterator` API. A std change to how an adapter is specialized can move a
  pattern from one column to the other; `tests/ui/strict_iterator` and
  `tests/ui/panic_out_of_scope` catch that.
- `--strict` rebuilds std on every run, on top of the from-scratch
  rebuild every `cargo no-alloc` run already performs. Budget minutes, not
  seconds. The default mode does not.

## Reproducing

```bash
cd examples/iterators
cargo no-alloc -- build            # 33 pass, 1 reject, 1 violation
cargo no-alloc --strict -- build   # 33 pass, 1 reject, 1 violation
```

The report each run writes to `target/no-alloc/report.json` is the
machine-readable form of the tables above.
