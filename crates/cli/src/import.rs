use crate::{Failure, args::ImportArgs, print, registry, text};
use rivulet_config::import::{ContentError, Input, MAX_BYTES, Preview, utf8};
use rivulet_engine::EngineError;
use std::{
    fmt::Write as _,
    fs::File,
    io::{Read, Write as _},
};

pub(crate) fn run(args: &ImportArgs, json: bool) -> Result<(), Failure> {
    let input = if args.first_profile {
        if !json || args.source != "-" {
            return Err(Failure::new(
                "use import --first-profile --json - with JSON on stdin",
            ));
        }
        // Allow JSON escaping of a full-sized input, plus the object wrapper.
        let mut bytes = Vec::new();
        std::io::stdin()
            .take((MAX_BYTES * 6 + 1024) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| Failure::new("cannot read import input"))?;
        serde_json::from_slice(&bytes)
            .map_err(|_| Failure::new("expected config.import text or URL params"))?
    } else if args.source.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    }) {
        Input::Url {
            url: args.source.clone(),
            user_agent: args.user_agent.clone(),
        }
    } else {
        if args.user_agent.is_some() {
            return Err(Failure::new("--user-agent requires an HTTP(S) source"));
        }
        let source = File::open(&args.source)
            .map_err(|e| Failure::new(format!("cannot open import source: {e}")))?;
        let mut bytes = Vec::new();
        source
            .take((MAX_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| Failure::new(format!("cannot read import source: {e}")))?;
        if bytes.len() > MAX_BYTES {
            return Err(failure(&ContentError::TooLarge.into(), &args.source));
        }
        Input::Text {
            text: utf8(bytes).map_err(|e| failure(&e.into(), &args.source))?,
        }
    };
    let registry = registry();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::new(format!("cannot start import runtime: {e}")))?;
    if args.first_profile {
        let (profile, download) = runtime
            .block_on(rivulet_engine::first_profile(input, registry))
            .map_err(|e| failure(&e, &args.source))?;
        let mut value = serde_json::to_value(&profile).expect("serializable first profile");
        if let Some(download) = download {
            value["download"] = download.into();
        }
        return print(&value.to_string());
    }
    let preview = runtime
        .block_on(rivulet_engine::import_config(input, registry.clone()))
        .map_err(|e| failure(&e, &args.source))?;
    if let Some(path) = &args.write {
        runtime
            .block_on(rivulet_engine::write_import(path, &preview, &registry))
            .map_err(|e| Failure::new(e.to_string()))?;
    }
    if json {
        print(&format!(
            "{}\n",
            serde_json::to_string_pretty(&preview).expect("serializable import preview")
        ))?;
    } else {
        // The configuration goes to standard output, so it can be redirected
        // to a file; what was changed or left out stays on the terminal.
        let _ = std::io::stderr().write_all(report(&preview).as_bytes());
        if args.write.is_none() {
            print(&format!(
                "{}\n",
                serde_json::to_string_pretty(&preview.fragment).expect("serializable fragment")
            ))?;
        }
    }
    Ok(())
}

/// Why there is nothing to import. An address may be a secret of its own.
fn failure(error: &EngineError, source: &str) -> Failure {
    let rpc = error.to_rpc();
    let words = match error {
        EngineError::Invalid(list) => {
            let source = if source.contains("://") {
                "the downloaded configuration"
            } else {
                source
            };
            crate::check::config_diagnostics(std::path::Path::new(source), list)
                .trim_end()
                .to_owned()
        }
        EngineError::RequestFailure { reason, .. } => crate::output::reason(reason),
        _ => rpc.message.clone(),
    };
    Failure::explained(rpc, words)
}

/// The outcome of each item of the source, one a line.
fn report(preview: &Preview) -> String {
    // The names the JSON output uses, with spaces.
    fn name(value: impl serde::Serialize) -> String {
        serde_json::to_value(value)
            .ok()
            .and_then(|v| v.as_str().map(|s| s.replace('_', " ")))
            .unwrap_or_default()
    }
    let mut output = format!("imported {} configuration\n", name(preview.format));
    let now = std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs();
    if preview.userinfo.is_some_and(|info| info.expired(now)) {
        output += text::get(text::MESSAGE, "import_expired").expect("a word of the table");
        output.push('\n');
    }
    for item in &preview.report.items {
        let called = item.name.as_ref().map(|name| format!(" '{name}'"));
        writeln!(
            output,
            "{} {}{} at {}: {}",
            name(item.status),
            item.kind,
            called.unwrap_or_default(),
            item.location,
            item.reason
        )
        .unwrap();
    }
    if !preview.report.geo_rules.is_empty() {
        output.push_str("\ngeographic rules to replace\n");
        for geo in &preview.report.geo_rules {
            writeln!(output, "{}: {}", geo.location, geo.rule).unwrap();
        }
    }
    output
}
