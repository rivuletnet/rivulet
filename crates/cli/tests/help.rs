//! The structure of `rivulet`'s help (CLI): one-line descriptions, examples
//! first that parse, no mutually exclusive switches choosing what a command
//! lists, no control method names, and the directory options only in `rivulet
//! --help`.
use clap::{ArgAction, Command};

/// Longest description of a command or an option.
const DESCRIPTION: usize = 100;
/// Options that belong to `rivulet` itself, given before the subcommand.
const TOP_LEVEL: [&str; 5] = [
    "--config-dir",
    "--state-dir",
    "--cache-dir",
    "--runtime-dir",
    "--socket",
];

/// Every command below `command`, with its path such as `rivulet flows list`.
fn walk(command: &Command, path: &str, out: &mut Vec<(String, Command)>) {
    for sub in command.get_subcommands() {
        if sub.get_name() == "help" || sub.is_hide_set() {
            continue;
        }
        let path = format!("{path} {}", sub.get_name());
        out.push((path.clone(), sub.clone()));
        walk(sub, &path, out);
    }
}

fn commands() -> Vec<(String, Command)> {
    let mut root = rivulet_cli::command();
    root.build();
    let mut all = vec![("rivulet".to_string(), root.clone())];
    walk(&root, "rivulet", &mut all);
    all
}

fn report(problems: Vec<String>, what: &str) {
    assert!(
        problems.is_empty(),
        "{what}: {} problem(s)\n{}",
        problems.len(),
        problems.join("\n")
    );
}

#[test]
fn descriptions_are_one_line() {
    let mut problems = Vec::new();
    for (path, command) in commands() {
        match command.get_about().map(ToString::to_string) {
            None => problems.push(format!("{path}: no description")),
            Some(about) if about.contains('\n') || about.chars().count() > DESCRIPTION => {
                problems.push(format!("{path}: description longer than one line: {about}"))
            }
            Some(_) => {}
        }
        if command.get_long_about().is_some() {
            problems.push(format!(
                "{path}: a second paragraph; keep the description to one line"
            ));
        }
        for arg in command.get_arguments().filter(|a| !a.is_hide_set()) {
            let name = arg.get_id();
            let help = arg.get_help().map(ToString::to_string).unwrap_or_default();
            if help.is_empty() && !arg.is_positional() && name != "help" && name != "version" {
                problems.push(format!("{path} --{name}: no description"));
            }
            if help.contains('\n') || help.chars().count() > DESCRIPTION {
                problems.push(format!("{path} {name}: description longer than one line"));
            }
            // clap adds a second paragraph to its own `--help`.
            if arg.get_long_help().is_some() && name != "help" {
                problems.push(format!("{path} {name}: a second paragraph"));
            }
        }
    }
    report(problems, "descriptions");
}

/// Words of an example as a shell would pass them: single quotes kept
/// together, up to a redirection, a second command or a comment.
fn words(example: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in example.chars() {
        match c {
            '\'' => quoted = !quoted,
            ' ' if !quoted => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    let end = words
        .iter()
        .position(|w| matches!(w.as_str(), ">" | "&&" | "|" | "#"))
        .unwrap_or(words.len());
    words.truncate(end);
    if words.first().is_some_and(|w| w == "sudo") {
        words.remove(0);
    }
    words
}

#[test]
fn every_command_is_in_one_group_of_the_first_page() {
    let mut root = rivulet_cli::command();
    let mut grouped: Vec<&str> = rivulet_cli::COMMAND_GROUPS
        .iter()
        .flat_map(|(_, names)| names.iter().copied())
        .collect();
    grouped.sort_unstable();
    let mut all: Vec<&str> = root
        .get_subcommands()
        .filter(|c| !c.is_hide_set())
        .map(Command::get_name)
        .collect();
    all.sort_unstable();
    assert_eq!(grouped, all);
    let help = root.render_help().to_string();
    let first = help.find("rivulet status").unwrap();
    for (heading, _) in rivulet_cli::COMMAND_GROUPS {
        assert!(help.find(heading).unwrap() > first, "{help}");
    }
    assert!(help.contains("--json") && help.contains("--config-dir"));
}

#[test]
fn every_command_leads_with_examples_that_parse() {
    let mut problems = Vec::new();
    for (path, command) in commands() {
        let Some(before) = command.get_before_help().map(ToString::to_string) else {
            problems.push(format!("{path}: no examples"));
            continue;
        };
        let mut lines = before.lines();
        if lines.next() != Some("Examples:") {
            problems.push(format!("{path}: the help does not start with Examples:"));
            continue;
        }
        let mut uses_itself = false;
        for line in lines {
            let Some(example) = line.strip_prefix("  ") else {
                problems.push(format!("{path}: example not indented: {line}"));
                continue;
            };
            let words = words(example);
            if words.first().map(String::as_str) != Some("rivulet") {
                problems.push(format!("{path}: example does not run rivulet: {example}"));
                continue;
            }
            uses_itself |= format!("{} ", words.join(" ")).starts_with(&format!("{path} "));
            if let Err(e) = rivulet_cli::command().try_get_matches_from(&words) {
                problems.push(format!("{path}: example `{example}` does not parse: {e}"));
            }
            // `rivulet config plan && rivulet config apply`
            if let Some((_, second)) = example.split_once("&& ") {
                let words = self::words(second);
                if let Err(e) = rivulet_cli::command().try_get_matches_from(&words) {
                    problems.push(format!("{path}: example `{second}` does not parse: {e}"));
                }
            }
        }
        if !uses_itself && path != "rivulet" {
            problems.push(format!("{path}: no example runs this command"));
        }
    }
    report(problems, "examples");
}

#[test]
fn no_switches_choose_what_a_command_lists() {
    let mut problems = Vec::new();
    for (path, command) in commands() {
        let flags: Vec<_> = command
            .get_arguments()
            .filter(|a| matches!(a.get_action(), ArgAction::SetTrue))
            .collect();
        for flag in &flags {
            for other in command.get_arg_conflicts_with(flag) {
                if matches!(other.get_action(), ArgAction::SetTrue)
                    && flag.get_id() < other.get_id()
                {
                    problems.push(format!(
                        "{path}: --{} and --{} exclude each other; make each a subcommand",
                        flag.get_long().unwrap_or_default(),
                        other.get_long().unwrap_or_default()
                    ));
                }
            }
        }
        for group in command.get_groups().filter(|g| !(*g).clone().is_multiple()) {
            let switches = group
                .get_args()
                .filter(|id| flags.iter().any(|f| f.get_id() == *id))
                .count();
            if switches > 1 {
                problems.push(format!(
                    "{path}: group {} lets one of several switches choose; use subcommands",
                    group.get_id()
                ));
            }
        }
    }
    report(problems, "mode switches");
}

#[test]
fn directory_options_are_only_on_rivulet_itself() {
    let mut problems = Vec::new();
    for (path, mut command) in commands() {
        let help = command.render_long_help().to_string();
        for option in TOP_LEVEL {
            let shown = help
                .lines()
                .any(|l| l.trim_start().starts_with(&format!("{option} ")));
            if path == "rivulet" && !shown {
                problems.push(format!("rivulet --help: {option} missing"));
            }
            if path != "rivulet" && shown {
                problems.push(format!("{path} --help: shows {option}"));
            }
        }
    }
    report(problems, "directory options");
}

#[test]
fn help_names_no_control_methods() {
    let mut problems = Vec::new();
    for (path, mut command) in commands() {
        let help = command.render_long_help().to_string();
        for method in rivulet_control::methods::NAMES {
            let found = help.match_indices(method).any(|(i, _)| {
                let after = help[i + method.len()..].chars().next();
                !after.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.')
            });
            if found {
                problems.push(format!("{path} --help: names {method}"));
            }
        }
    }
    report(problems, "method names in help");
}

#[test]
fn example_words_follow_the_shell() {
    assert_eq!(
        words("sudo rivulet config edit --inline '[{\"op\": 1}]' > x"),
        ["rivulet", "config", "edit", "--inline", "[{\"op\": 1}]"]
    );
}

/// `examples/man.rs` writes a page for every command people see.
#[test]
fn the_manual_has_every_command() {
    let dir = tempfile::tempdir().unwrap();
    clap_mangen::generate_to(rivulet_cli::command(), dir.path()).unwrap();
    for (path, _) in commands() {
        let page = dir.path().join(format!("{}.1", path.replace(' ', "-")));
        assert!(page.exists(), "{}", page.display());
    }
}
