//! Writes every file generated from the text table (`apps/text.toml`).
#![forbid(unsafe_code)]

use rivulet_doccheck::{repo_root, text};
use std::fs;
use std::process::ExitCode;

fn main() -> ExitCode {
    let root = repo_root();
    let generated = match text::load(&root) {
        Ok(table) => text::render(&table),
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    for (path, text) in generated {
        let file = root.join(path);
        if fs::read_to_string(&file).ok().as_deref() == Some(text.as_str()) {
            continue;
        }
        if let Err(e) = fs::write(&file, text) {
            eprintln!("write {path}: {e}");
            return ExitCode::FAILURE;
        }
        println!("wrote {path}");
    }
    ExitCode::SUCCESS
}
