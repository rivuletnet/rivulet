//! Offline conversion of a legacy file.
use crate::{Failure, check, print, registry};
use std::{
    io::{self, Write},
    path::Path,
};

pub(crate) fn run(file: &Path, output: Option<&Path>, json: bool) -> Result<(), Failure> {
    let text = check::read(file)?;
    let result = rivulet_config::structure::convert(&text, &registry()).map_err(|errors| {
        Failure::explained(
            rivulet_control::RpcError::invalid_config(&errors),
            check::config_diagnostics(file, &errors),
        )
    })?;
    if let Some(path) = output {
        write_profile(path, &result.config_text)
            .map_err(|e| Failure::new(format!("cannot write {}: {e}", path.display())))?;
    }
    if json {
        return print(&format!(
            "{}\n",
            serde_json::to_string_pretty(&result).expect("conversion JSON")
        ));
    }
    let mut stderr = io::stderr().lock();
    for item in &result.report.items {
        writeln!(stderr, "{} {}: {}", item.kind, item.location, item.reason)
            .map_err(|e| Failure::new(format!("cannot write conversion report: {e}")))?;
    }
    if output.is_none() {
        print(&result.config_text)?;
    }
    Ok(())
}

// Finish writing before replacing an existing file, including the input itself.
fn write_profile(path: &Path, text: &str) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(text.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
