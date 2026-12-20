#[no_alloc_check::no_alloc]
#[no_alloc_check::no_alloc]
fn work() {}

use no_alloc_check::no_alloc;

struct S;

impl S {
    #[no_alloc]
    #[::no_alloc_check::no_alloc]
    fn method(&self) {}
}

fn main() {}
