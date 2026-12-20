//! An `Assert` under Rust's default `panic = "unwind"`. Under `--strict` it
//! rejects (`AssertUnderUnwind`); in the default mode a failing assertion is
//! a panic, out of scope under every strategy (docs/architecture/guarantees.md).
//! `strict_host_panic_reject` pins the strict-mode rejection.

#[no_alloc_check::no_alloc]
fn root(values: &[u32], index: usize) -> u32 {
    values[index]
}

fn main() {
    println!("{}", root(&[1], 0));
}
