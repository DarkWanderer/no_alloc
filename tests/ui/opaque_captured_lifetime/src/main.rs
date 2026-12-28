//! rustc gives every lifetime an opaque return type captures a synthetic
//! definition with no HIR node behind it. Root discovery visits every local
//! definition, marked or not, so the unmarked functions here matter as much
//! as the marked ones.

fn unmarked_explicit<'a>(bytes: &'a [u8]) -> impl Iterator<Item = &'a u8> + 'a {
    bytes.iter().filter(|byte| **byte % 2 == 0)
}

// Edition 2024 captures the elided lifetime without naming it.
fn unmarked_implicit(bytes: &[u8]) -> impl Iterator<Item = u8> {
    bytes.iter().copied()
}

async fn unmarked_async(bytes: &[u8]) -> usize {
    bytes.len()
}

#[no_alloc_check::no_alloc]
fn allocates<'a>(byte: &'a u8) -> impl Fn() -> u8 + 'a {
    let copy = Box::new(*byte);
    move || *copy ^ *byte
}

#[no_alloc_check::no_alloc]
fn clean<'a>(byte: &'a u8) -> impl Fn() -> u8 + 'a {
    move || byte.wrapping_add(1)
}

fn main() {
    let bytes = [1, 2, 3];
    drop(unmarked_async(&bytes));
    println!(
        "{} {} {} {}",
        unmarked_explicit(&bytes).count(),
        unmarked_implicit(&bytes).count(),
        allocates(&bytes[0])(),
        clean(&bytes[0])(),
    );
}
