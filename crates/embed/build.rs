//! Sets `RIVULET_BUILD`, the build identifier (see `../cli/build_id.rs`).
use std::{env, path::Path};

#[path = "../cli/build_id.rs"]
mod build_id;

fn main() {
    let root = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    println!(
        "cargo::rustc-env=RIVULET_BUILD={}",
        build_id::build_id(&root)
    );
}
