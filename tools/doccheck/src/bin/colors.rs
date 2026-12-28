//! Writes every file generated from the color table (`apps/colors.toml`).
#![forbid(unsafe_code)]

use rivulet_doccheck::{colors, repo_root};
use std::fs;
use std::process::ExitCode;

fn main() -> ExitCode {
    let root = repo_root();
    let generated = colors::load(&root).and_then(|table| {
        let html = fs::read_to_string(root.join(colors::PANEL_HTML))
            .map_err(|e| format!("read {}: {e}", colors::PANEL_HTML))?;
        colors::render(&table, &html)
    });
    let generated = match generated {
        Ok(g) => g,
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
