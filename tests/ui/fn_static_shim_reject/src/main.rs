//! `FnStatic::as_fn` is a compiler-generated `FnStaticAsPtr` shim whose
//! synthesized body has not been audited, so reaching it rejects rather than
//! being walked (docs/architecture/traversal.md, 'Callee body classification').
#![feature(fn_static)]

use std::ops::FnStatic;

fn double(x: u32) -> u32 {
    x.wrapping_mul(2)
}

#[no_alloc_check::no_alloc]
fn as_fn_root(x: u32) -> u32 {
    let _pointer = FnStatic::as_fn(double);
    x
}

fn main() {
    println!("{}", as_fn_root(21));
}
