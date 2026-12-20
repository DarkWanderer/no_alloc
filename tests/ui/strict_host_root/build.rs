//! Pins the reasoning in docs/architecture/guarantees.md, 'Why host units under
//! `unwind` are not a gap'. A build script is a *host* artifact, so Cargo
//! compiles it under the default `unwind` strategy regardless of
//! `--strict` — confirmed here by this fragment's own
//! `panic_strategy` disagreeing with the target's.
//!
//! That disagreement is not a soundness gap. `unwind` is the *stricter* of
//! the two panic strategies as far as the strict traversal is concerned: its
//! `Assert` handling is a hard rejection (docs/architecture/traversal.md), never the `Edge::None`
//! carve-out `abort`/`immediate-abort` give that terminator. So `Pass` on a
//! host root proves at least as much as `Pass` on a target root — and if it
//! didn't (a genuine violation or rejection), `diagnostics::emit` fails the
//! build script's own compilation outright, which fails the whole build
//! before the target crate is even reached (`strict_host_panic_reject` pins
//! that). There is no route to a successful build with an unsound host
//! verdict hiding inside it.

#[no_alloc_check::no_alloc]
fn host_trivial(a: u32, b: u32) -> u32 {
    a.wrapping_mul(b)
}

fn main() {
    println!("cargo::rerun-if-changed=build.rs {}", host_trivial(2, 3));
}
