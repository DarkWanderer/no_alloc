//! Under `--strict --all-crates` root discovery also runs on the rebuilt
//! standard library, whose definitions no fixture crate can imitate in full.

#[no_alloc_check::no_alloc]
fn root(a: i32, b: i32) -> i32 {
    a.wrapping_mul(b).wrapping_add(1)
}

fn main() {
    println!("{}", root(3, 4));
}
