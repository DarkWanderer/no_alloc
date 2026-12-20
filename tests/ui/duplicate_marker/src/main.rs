//! A second `#[no_alloc]` on one item is refused by the macro itself, in the
//! user's terms, rather than surfacing as a duplicate internal attribute
//! under the checker. `twice_renamed` spells the inner marker through a
//! renamed import the outer expansion cannot recognise, so it is the inner
//! one that refuses it, from the attribute the outer one left behind; that
//! attribute exists only under the checker, so a stable build accepts it.

use no_alloc_check::no_alloc as checked;

#[no_alloc_check::no_alloc]
#[no_alloc_check::no_alloc]
fn twice() -> u32 {
    1
}

#[no_alloc_check::no_alloc]
#[checked]
fn twice_renamed() -> u32 {
    2
}

fn main() {
    println!("{} {}", twice(), twice_renamed());
}
