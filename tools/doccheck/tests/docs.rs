//! Mechanical documentation checks, run by `cargo test --all-targets`.
//!
//! Each failure names the file, what is missing and how to fix it. Only
//! things that drift mechanically are checked, never wording.

use rivulet_doccheck::{is_relative, link_path, links, markdown_files, repo_root, resolve};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The real command definition of `rivulet`, compiled from the CLI crate's
/// source so that the check enumerates exactly what the binary accepts.
/// (`rivulet-cli` keeps `Cli` private, so it is included by path.)
#[allow(dead_code, missing_docs, unreachable_pub)]
#[path = "../../../crates/cli/src/args.rs"]
mod cli_args;

fn read(root: &Path, rel: impl AsRef<Path>) -> String {
    let rel = rel.as_ref();
    fs::read_to_string(root.join(rel))
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", rel.display()))
}

fn report(problems: Vec<String>, what: &str) {
    assert!(
        problems.is_empty(),
        "{what}: {} problem(s)\n\n{}\n",
        problems.len(),
        problems.join("\n")
    );
}

/// Repository-relative paths a document links to (relative links only).
fn linked_paths(doc: &Path, markdown: &str) -> BTreeSet<PathBuf> {
    links(markdown)
        .iter()
        .filter(|l| is_relative(&l.target))
        .filter_map(|l| resolve(doc, &l.target))
        .collect()
}

#[test]
fn relative_links_resolve() {
    let root = repo_root();
    let mut problems = Vec::new();
    for doc in markdown_files(&root) {
        let text = read(&root, &doc);
        for link in links(&text) {
            if !is_relative(&link.target) || link_path(&link.target).is_empty() {
                continue;
            }
            match resolve(&doc, &link.target) {
                None => problems.push(format!(
                    "{}:{}: link `{}` points outside the repository; use a path inside it or a full URL",
                    doc.display(),
                    link.line,
                    link.target
                )),
                Some(path) if !root.join(&path).exists() => problems.push(format!(
                    "{}:{}: link `{}` points to `{}`, which does not exist; fix the path or remove the link",
                    doc.display(),
                    link.line,
                    link.target,
                    path.display()
                )),
                Some(_) => {}
            }
        }
    }
    report(problems, "broken relative links in Markdown files");
}

const MANUALS: [&str; 3] = ["docs", "docs/en", "docs/ru"];

fn manual_root(page: &Path) -> &Path {
    MANUALS
        .iter()
        .rev()
        .map(Path::new)
        .find(|dir| page.starts_with(dir))
        .expect("page in docs")
}

#[test]
fn directory_indexes_list_every_document() {
    let root = repo_root();
    let docs = markdown_files(&root);
    let mut problems = Vec::new();
    // A locale switch preserves the page path. Follow links within each
    // language so a visit through a different language cannot hide an orphan.
    let mut visited = BTreeSet::new();
    let mut pending: Vec<_> = MANUALS
        .iter()
        .map(|dir| Path::new(dir).join("index.md"))
        .collect();
    while let Some(page) = pending.pop() {
        if visited.insert(page.clone()) {
            pending.extend(
                linked_paths(&page, &read(&root, &page))
                    .into_iter()
                    .filter(|p| {
                        p.starts_with("docs")
                            && manual_root(p) == manual_root(&page)
                            && p.extension().is_some_and(|e| e == "md")
                            && root.join(p).is_file()
                    }),
            );
        }
    }
    for page in docs.iter().filter(|d| d.starts_with("docs")) {
        let home = manual_root(page);
        if !visited.contains(page) {
            problems.push(format!(
                "{}: no link path from {}/index.md",
                page.display(),
                home.display()
            ));
        }
        let path = page.strip_prefix(home).unwrap();
        for dir in MANUALS {
            let other = Path::new(dir).join(path);
            if !root.join(&other).is_file() {
                problems.push(format!(
                    "{}: missing equivalent of {}",
                    other.display(),
                    page.display()
                ));
            }
        }
    }
    let index = Path::new("examples/README.md");
    let listed = linked_paths(index, &read(&root, index));
    for doc in docs
        .iter()
        .filter(|d| d.starts_with("examples") && *d != index)
    {
        if !listed.contains(doc) {
            problems.push(format!(
                "{}: does not link to `{}`",
                index.display(),
                doc.display()
            ));
        }
    }
    report(problems, "directory indexes out of date");
}

#[test]
fn every_subcommand_is_documented() {
    use clap::CommandFactory;
    let root = repo_root();
    let cli = cli_args::Cli::command();
    let mut problems = Vec::new();
    for dir in MANUALS {
        let path = format!("{dir}/reference/cli.md");
        let doc = read(&root, &path);
        for command in cli.get_subcommands().filter(|c| !c.is_hide_set()) {
            let name = command.get_name();
            if name != "help" && !mentions_command(&doc, name) {
                problems.push(format!(
                    "{path}: never mentions `rivulet {name}`; document the subcommand there (usage and an example)"
                ));
            }
        }
    }
    report(problems, "rivulet subcommands missing from the manual");
}

/// Commands in the manual are ones the binary accepts: every `rivulet` line
/// of a shell block, and what the command line reference writes inline.
#[test]
fn documented_commands_parse() {
    let root = repo_root();
    let mut problems = Vec::new();
    for doc in markdown_files(&root)
        .into_iter()
        .filter(|d| d.starts_with("docs"))
    {
        let inline = doc == manual_root(&doc).join("reference/cli.md");
        for (line, command) in documented_commands(&read(&root, &doc), inline) {
            let args = shell_args(&command);
            if let Err(e) = cli_args::command().try_get_matches_from(args) {
                use clap::error::ErrorKind as Kind;
                // A group alone lists what it holds.
                if !matches!(
                    e.kind(),
                    Kind::DisplayHelp
                        | Kind::DisplayVersion
                        | Kind::DisplayHelpOnMissingArgumentOrSubcommand
                ) {
                    problems.push(format!(
                        "{}:{line}: `{command}`: {}",
                        doc.display(),
                        e.to_string().lines().next().unwrap_or_default()
                    ));
                }
            }
        }
    }
    report(problems, "documented commands `rivulet` does not accept");
}

/// The lines and texts of the `rivulet` commands in a document.
fn documented_commands(markdown: &str, inline: bool) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut fence = None;
    for (index, raw) in markdown.lines().enumerate() {
        let line = raw.trim();
        if let Some(language) = line.strip_prefix("```") {
            fence = fence.is_none().then(|| language.trim().to_owned());
            continue;
        }
        let candidates: Vec<&str> = match fence.as_deref() {
            Some("sh" | "bash" | "powershell") => vec![line],
            // Every other piece between backticks is code.
            None if inline => line.split('`').skip(1).step_by(2).collect(),
            _ => Vec::new(),
        };
        found.extend(
            candidates
                .into_iter()
                .map(|c| c.strip_prefix("sudo ").unwrap_or(c))
                // A command alone names it, and `<…>` stands for a value.
                .filter(|c| c.starts_with("rivulet ") && c.split(' ').count() > 1)
                .filter(|c| fence.is_some() || (!c.contains('<') && c.split(' ').count() > 2))
                .map(|c| (index + 1, c.to_owned())),
        );
    }
    found
}

/// The arguments of a command line up to a comment, pipe or redirection.
fn shell_args(command: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in command.chars() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, '#') if word.is_none() => break,
            (None, '|' | '>' | ';' | '&') => break,
            (None, ' ') => args.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    args.extend(word);
    args
}

/// Whether `rivulet <name>` appears as a whole word.
fn mentions_command(doc: &str, name: &str) -> bool {
    let needle = format!("rivulet {name}");
    doc.match_indices(&needle).any(|(i, _)| {
        doc[i + needle.len()..]
            .chars()
            .next()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '-' || c == '_'))
    })
}

#[test]
fn helpers_behave() {
    assert!(mentions_command("run `rivulet dns x`", "dns"));
    assert!(!mentions_command("rivulet dnsx", "dns"));
    assert_eq!(
        shell_args("rivulet devices join '<a b>' --follow  # x"),
        ["rivulet", "devices", "join", "<a b>", "--follow"]
    );
    let doc = "`rivulet why a` and `rivulet why <x>`\n```sh\nsudo rivulet run\n```";
    assert_eq!(
        documented_commands(doc, true),
        [(1, "rivulet why a".into()), (3, "rivulet run".into())]
    );
}

#[test]
fn generated_configuration_fields_match_the_schema() {
    let status = std::process::Command::new("node")
        .current_dir(repo_root())
        .arg("tools/doccheck/config-fields.mjs")
        .status()
        .expect("doccheck needs Node.js");
    assert!(status.success(), "run npm run docs:fields");
}
