# Security Policy

`no_alloc` is a pre-1.0 static analysis tool with a narrow, documented
soundness claim ([`docs/architecture/guarantees.md`](docs/architecture/guarantees.md)): for a marked
root, resolved calls, tail calls, and required drop glue cannot reach the
global allocator. The scope exclusions are drawn by MIR shape, not by
whether a path panics at runtime:

- in the default mode, panic paths: the walk ends at a call to a
  standard-library panic entry point in the audited panic table and at every
  `Assert` terminator
  ([why](docs/architecture/guarantees.md#why-panic-paths-are-out-of-scope-by-default));
  `--strict` checks these paths;
- in both modes, `Unreachable`, `UnwindResume`, and `UnwindTerminate`
  terminators ([classification](docs/architecture/traversal.md#terminator-classification)).

## What counts as a vulnerability here

**A known limitation, not a vulnerability:** the checker passing code whose
only allocation path runs through a documented scope exclusion: a panic path
in the default mode, a panic handler, or an
`Unreachable`/`UnwindResume`/`UnwindTerminate` terminator. Do not report
these; open a normal issue if the documentation is unclear about where the
scope ends.

**Also not a vulnerability: symbol interposition.** The analysis assumes a
function's MIR body is what runs at that call site. `#[no_mangle]`, weak
symbols, `dlopen`, and `LD_PRELOAD` can replace a function's implementation
at link or load time without changing its MIR, most concretely for a
`cdylib`/`dylib` with default-visibility exports, where an external linker
or loader can substitute a different definition for any exported symbol the
traversal resolved statically. This is not an exclusion carved out of an
otherwise-covered path, like the panic paths above, but an assumption the
whole approach depends on, so a report built on symbol interposition is not
treated as a soundness bug in the traversal.

**A real vulnerability:** the checker passing a root that reaches the
allocator through a path the guarantee covers, e.g. via a resolved call,
tail call, or drop glue on a non-panicking path (or, under `--strict`, a
panicking one), with no unresolved edge, virtual dispatch, function pointer,
or foreign call involved. That means the traversal itself is unsound,
contradicting "reject, don't assume"
([design](docs/architecture/traversal.md#why-unresolved-edges-reject)). Report these privately,
not as a public issue.

## Reporting

Report suspected soundness bugs (as scoped above) through a GitHub private
security advisory:

<https://github.com/DarkWanderer/no_alloc/security/advisories/new>

Include the smallest reproducing crate you can, ideally shaped like the
fixtures under `tests/ui/<case>/`, with the `cargo no-alloc` invocation and
the report it produced.

There is no response-time SLA; expect an acknowledgment, not a guarantee.

## Supported versions

Pre-1.0: only the latest published release is supported. There is no
backport policy.
