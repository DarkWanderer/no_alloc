//! Three checked roots and one generic root nothing instantiates: the
//! uninstantiated one must be named on stderr and in `warnings`, not only
//! counted (the zero-roots warning does not fire, since roots were checked).

#[no_alloc_check::no_alloc]
fn first() -> u32 {
    1
}

#[no_alloc_check::no_alloc]
fn second() -> u32 {
    2
}

#[no_alloc_check::no_alloc]
fn third() -> Vec<u32> {
    vec![3]
}

#[no_alloc_check::no_alloc]
fn never_inst<T: Default>() -> T {
    T::default()
}

fn main() {
    println!("{} {} {:?}", first(), second(), third());
}
