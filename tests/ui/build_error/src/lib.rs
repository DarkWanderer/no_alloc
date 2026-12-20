//! A crate that fails to compile for a reason of its own: the run did not
//! complete (exit 2), and no zero-roots warning follows Cargo's error.

#[no_alloc_check::no_alloc]
pub fn root() -> u32 {
    "not a number"
}
