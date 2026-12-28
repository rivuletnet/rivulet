//! `rivulet share`: a configuration for someone else. Works without a
//! running kernel.
use crate::{Failure, args::ShareAction, check, passwd, print};
use rivulet_share::{Unopened, nearby};
use serde::Deserialize;
use std::{
    io::{self, BufRead, Read},
    path::Path,
    sync::Arc,
};

/// What `share open --json -` reads.
#[derive(Deserialize)]
struct ToOpen {
    text: String,
    passphrase: String,
}

fn read(file: &Path) -> Result<String, Failure> {
    if file != Path::new("-") {
        return check::read(file);
    }
    let mut text = String::new();
    // JSON can take six bytes for one.
    io::stdin()
        .take((rivulet_share::LONGEST_TEXT * 6 + 1024) as u64)
        .read_to_string(&mut text)
        .map_err(|e| Failure::new(format!("cannot read standard input: {e}")))?;
    Ok(text)
}

fn line(value: &impl serde::Serialize) -> Result<(), Failure> {
    print(&format!(
        "{}\n",
        serde_json::to_string(value).expect("serializable")
    ))
}

pub(crate) fn run(action: ShareAction, json: bool) -> Result<(), Failure> {
    match action {
        ShareAction::Seal { file, name } => {
            let text = read(&file)?;
            if text.len() > rivulet_share::LONGEST_TEXT {
                return Err(Failure::new("the configuration is too long to share"));
            }
            let name = name.unwrap_or_else(|| {
                file.file_stem()
                    .filter(|_| file != Path::new("-"))
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            let sealed = rivulet_share::seal(&name, &text);
            if json {
                return line(&sealed);
            }
            // What is sent goes to standard output alone, to be redirected.
            eprintln!("Passphrase, to tell apart from it: {}", sealed.passphrase);
            print(&format!("{}\n", sealed.text))
        }
        ShareAction::Open { file } => {
            let input = read(&file)?;
            let (text, passphrase) = if json && file == Path::new("-") {
                let given: ToOpen = serde_json::from_str(&input)
                    .map_err(|_| Failure::new("expected JSON with text and passphrase"))?;
                (given.text, given.passphrase)
            } else {
                if rivulet_share::find(&input).is_none() {
                    return Err(Failure::new(Unopened::Absent.to_string()));
                }
                let passphrase = passwd::ask("Passphrase: ")?;
                (input, passphrase)
            };
            match rivulet_share::open(&text, &passphrase) {
                Ok(opened) if json => line(&opened),
                Ok(opened) => print(&opened.text),
                Err(why) => {
                    Err(Failure::new(why.to_string())
                        .with_data(serde_json::json!({"unopened":why})))
                }
            }
        }
        ShareAction::Nearby { name } => {
            let failed = |e| Failure::new(format!("cannot look for devices nearby: {e}"));
            let nearby = nearby::Nearby::start(
                &name,
                Arc::new(|event| {
                    if line(&event).is_err() {
                        // Nobody reads any more.
                        std::process::exit(0);
                    }
                }),
                None,
            )
            .map_err(failed)?;
            for command in io::stdin().lock().lines() {
                let command = command.map_err(failed)?;
                match serde_json::from_str(&command) {
                    Ok(command) => nearby.command(command),
                    Err(_) => return Err(Failure::new("expected one JSON command on each line")),
                }
            }
            nearby.end();
            Ok(())
        }
    }
}
