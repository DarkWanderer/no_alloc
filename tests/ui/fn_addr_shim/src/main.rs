//! `FnAddr::as_ptr` is a compiler-generated `FnAddrAsPtr` shim for every
//! self type: a `fn` pointer, a function item, and a non-capturing closure.
//! For the latter two its synthesized body first reifies the value to a `fn`
//! pointer, then casts it to a data pointer. The shim is traversed, not
//! trusted, so these roots pass because the walked body is casts and nothing
//! else (docs/architecture/traversal.md, 'Callee body classification').
#![feature(fn_static)]

use std::ops::FnAddr;

fn double(x: u32) -> u32 {
    x.wrapping_mul(2)
}

#[no_alloc_check::no_alloc]
fn fn_item_addr() -> usize {
    FnAddr::as_ptr(double).addr().get()
}

#[no_alloc_check::no_alloc]
fn closure_addr() -> usize {
    FnAddr::as_ptr(|x: u32| x.wrapping_add(1)).addr().get()
}

#[no_alloc_check::no_alloc]
fn fn_ptr_addr() -> usize {
    let pointer: fn(u32) -> u32 = double;
    FnAddr::as_ptr(pointer).addr().get()
}

fn main() {
    println!("{} {} {}", fn_item_addr(), closure_addr(), fn_ptr_addr());
}
