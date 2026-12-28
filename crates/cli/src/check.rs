//! `rivulet check`: local validation without contacting the daemon.
use crate::{Failure, print, registry};
use rivulet_config::Diagnostic;
use rivulet_engine::EngineError;
use serde_json::json;
use std::{fmt::Write as _, path::Path};

/// Formats configuration diagnostics as `file:line:column: pointer: message` lines.
pub(crate) fn diagnostics<'a>(
    file: &Path,
    diagnostics: impl IntoIterator<Item = (usize, usize, &'a str, &'a str)>,
) -> String {
    let mut out = String::new();
    for (line, column, path, message) in diagnostics {
        let path = if path.is_empty() { "/" } else { path };
        let _ = writeln!(out, "{}:{line}:{column}: {path}: {message}", file.display());
    }
    out
}

/// Formats `rivulet-config` diagnostics.
pub(crate) fn config_diagnostics(file: &Path, list: &[Diagnostic]) -> String {
    diagnostics(
        file,
        list.iter()
            .map(|d| (d.line, d.column, d.path.as_str(), d.message.as_str())),
    )
}

/// Reads a configuration file with an error naming it.
pub(crate) fn read(file: &Path) -> Result<String, Failure> {
    std::fs::read_to_string(file)
        .map_err(|e| Failure::new(format!("cannot read {}: {e}", file.display())))
}

/// Reads a configuration to send to the kernel, refusing one with hidden values.
pub(crate) fn read_whole(file: &Path) -> Result<String, Failure> {
    let text = read(file)?;
    refuse_hidden(file, &text)?;
    Ok(text)
}

/// Refuses a configuration or a patch that still has `(redacted)` where a
/// command hid a value: applying it would lose the real one.
pub(crate) fn refuse_hidden(file: &Path, text: &str) -> Result<(), Failure> {
    let list = rivulet_config::secrets::placeholders(text);
    if list.is_empty() {
        return Ok(());
    }
    Err(Failure::new(format!(
        "{}{} has hidden values; print it with --show-secrets to edit and apply it",
        config_diagnostics(file, &list),
        file.display()
    )))
}

/// Reads the files the `control` section uses (the HTTP port's certificate
/// and key) with relative paths from `base`, and checks they make a TLS
/// configuration, like the files components use.
fn control_files(text: &str, device: &str, base: Option<&Path>) -> Vec<Diagnostic> {
    let Ok(config) = rivulet_config::parse_config_with_device(text, device, &registry()) else {
        return Vec::new();
    };
    let files = config.control_files();
    let mut contents = Vec::new();
    let mut errors = Vec::new();
    for used in files {
        let path = match base {
            Some(base) if used.file.is_relative() => base.join(&used.file),
            _ => used.file.clone(),
        };
        match std::fs::read(&path) {
            Ok(content) => contents.push(content),
            Err(e) => errors.push(used.diagnostic(format!("cannot read {}: {e}", path.display()))),
        }
    }
    if let ([certificate, key], [first, ..]) = (contents.as_slice(), files)
        && let Err(e) = rivulet_tls::ServerConfig::builder(certificate, key).build()
    {
        errors.push(first.diagnostic(format!("invalid certificate or key: {e}")));
    }
    errors
}

/// Validate the configuration and device settings that an installation will start.
pub(crate) fn validate(file: &Path, device: Option<&str>) -> Result<(), Failure> {
    use rivulet_config::structure::{convert, document, legacy};
    let mut text = read(file)?;
    let mut converted_device = None;
    if document(&text).is_ok_and(|value| legacy(&value)) {
        let converted = convert(&text, &registry()).map_err(|list| {
            Failure::explained(
                rivulet_control::RpcError::invalid_config(&list),
                config_diagnostics(file, &list),
            )
        })?;
        text = converted.config_text;
        converted_device = Some(converted.device.to_string());
    }
    use rivulet_config::structure::prerelease;
    if let Some(upgraded) = prerelease::upgrade(&text, prerelease::profile).map_err(|list| {
        Failure::explained(
            rivulet_control::RpcError::invalid_config(&list),
            config_diagnostics(file, &list),
        )
    })? {
        text = upgraded;
    }
    let device = device.or(converted_device.as_deref()).unwrap_or("{}");
    let base = std::path::absolute(file)
        .ok()
        .and_then(|f| f.parent().map(Path::to_path_buf));
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::new(format!("cannot start the async runtime: {e}")))?
        .block_on(rivulet_engine::check_with_device(
            &registry(),
            &text,
            device,
            base.as_deref(),
        ));
    let files = control_files(&text, device, base.as_deref());
    match result {
        Ok(_) if files.is_empty() => Ok(()),
        Ok(_) => Err(Failure::explained(
            rivulet_control::RpcError::invalid_config(&files),
            format!(
                "{}{} is invalid",
                config_diagnostics(file, &files),
                file.display()
            ),
        )),
        Err(EngineError::Invalid(list)) => Err(Failure::explained(
            rivulet_control::RpcError::invalid_config(&list),
            format!(
                "{}{} is invalid",
                config_diagnostics(file, &list),
                file.display()
            ),
        )),
        Err(other) => Err(Failure::new(format!("{}: {other}", file.display()))),
    }
}

/// [`run`] on the files the running kernel uses. They may be root's: then
/// says how to check them.
pub(crate) fn run_running(paths: &crate::paths::Paths, json: bool) -> Result<(), Failure> {
    let reads = [
        (
            &paths.config_file,
            std::fs::File::open(&paths.config_file).map(drop),
        ),
        (
            &paths.state_dir,
            rivulet_engine::read_device_settings(&paths.state_dir).map(drop),
        ),
    ];
    for (file, read) in reads {
        if let Err(e) = read
            && e.kind() == std::io::ErrorKind::PermissionDenied
        {
            return Err(Failure::new(format!(
                "cannot read {}: {e}; the running rivulet uses it. {}, or let the kernel check \
                 it with `rivulet config plan`; name a file to check another",
                file.display(),
                if cfg!(windows) {
                    "Run this as administrator"
                } else {
                    "Run `sudo rivulet config check`"
                }
            )));
        }
    }
    run(&paths.config_file, &paths.state_dir, json)
}

/// Runs `rivulet check` on `file`: the engine's static checks, with
/// relative rule-set paths resolved against the file's directory.
pub(crate) fn run(file: &Path, state: &Path, json: bool) -> Result<(), Failure> {
    let text = read(file)?;
    let device = rivulet_engine::read_device_settings(state)
        .map_err(|e| Failure::new(format!("cannot read device settings: {e}")))?;
    let base = std::path::absolute(file)
        .ok()
        .and_then(|f| f.parent().map(Path::to_path_buf));
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::new(format!("cannot start the async runtime: {e}")))?
        .block_on(rivulet_engine::check_with_device(
            &registry(),
            &text,
            &device,
            base.as_deref(),
        ));
    let files = control_files(&text, &device, base.as_deref());
    let result = match result {
        Ok(_) if !files.is_empty() => Err(EngineError::Invalid(files)),
        other => other,
    };
    let report = match result {
        Ok(mut report) => {
            if crate::block::takes_effect() {
                report
                    .notes
                    .retain(|note| !note.path.ends_with("/block_when_down"));
            }
            report
        }
        Err(EngineError::Invalid(list)) => {
            return Err(Failure::explained(
                rivulet_control::RpcError::invalid_config(&list),
                format!(
                    "{}{} is invalid ({} problem{})",
                    config_diagnostics(file, &list),
                    file.display(),
                    list.len(),
                    if list.len() == 1 { "" } else { "s" }
                ),
            ));
        }
        Err(other) => {
            return Err(Failure::explained(
                other.to_rpc(),
                format!("{}: {other}", file.display()),
            ));
        }
    };
    if json {
        return print(&format!(
            "{}\n",
            json!({
                "file": file,
                "valid": true,
                "diagnostics": [],
                "checks": report.findings,
                "notes": report.notes,
                "summary": report,
            })
        ));
    }
    let mut out = crate::output::findings(&format!("{}: ", file.display()), &report.findings);
    crate::output::dns_advisories(&mut out, &report.dns);
    let messages = report
        .rule_set_warnings
        .iter()
        .map(|d| (d, "warning"))
        .chain(report.notes.iter().map(|d| (d, "hint")))
        .map(|(d, level)| (d, format!("{level}: {}", d.message)))
        .collect::<Vec<_>>();
    out.push_str(&diagnostics(
        file,
        messages
            .iter()
            .map(|(d, message)| (d.line, d.column, d.path.as_str(), message.as_str())),
    ));
    if let Some(hosts) = &report.system_hosts {
        let _ = writeln!(
            out,
            "system hosts file: skipped {} malformed line(s)",
            hosts.skipped_lines
        );
        if let Some(error) = &hosts.read_error {
            let _ = writeln!(out, "system hosts file: could not read file ({error})");
        }
    }
    let _ = writeln!(
        out,
        "{} is valid: {} inbound(s), {} outbound(s), {} DNS server(s), {} route rule(s), {} rule set(s)",
        file.display(),
        report.inbounds,
        report.outbounds,
        report.dns_servers,
        report.route_rules,
        report.rule_sets,
    );
    print(&out)
}
