//! Tab completion: `COMPLETE=<shell> rivulet` prints what the shell loads, and
//! the shell then asks this executable, so the commands and options always
//! match it. Names come from the running kernel.
use crate::{Context, args, client, paths::Overrides};
use clap::{ArgMatches, Command};
use clap_complete::engine::{ArgValueCandidates, CompletionCandidate};
use std::path::PathBuf;

/// What an argument names.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Names {
    Groups,
    AllGroups,
    /// Members of the group typed before.
    Members,
    /// Groups and nodes.
    Outbounds,
    Nodes,
    Modes,
    Profiles,
    Subscriptions,
    RuleSets,
    Overlays,
}

/// The arguments that name something of the kernel's.
const ARGUMENTS: [(&[&str], &str, Names); 28] = [
    (&["groups", "list"], "group", Names::AllGroups),
    (&["groups", "select"], "group", Names::Groups),
    (&["groups", "select"], "member", Names::Members),
    (&["nodes", "test"], "outbounds", Names::Outbounds),
    (&["nodes", "list"], "subscription", Names::Subscriptions),
    (&["nodes", "show"], "name", Names::Nodes),
    (&["mode"], "mode", Names::Modes),
    (&["flows", "list"], "via", Names::Outbounds),
    (&["flows", "closed"], "via", Names::Outbounds),
    (&["flows", "rejected"], "via", Names::Outbounds),
    (&["flows", "close"], "via", Names::Outbounds),
    (&["profiles", "select"], "name", Names::Profiles),
    (&["profiles", "add"], "from", Names::Profiles),
    (&["profiles", "rename"], "name", Names::Profiles),
    (&["profiles", "rm"], "name", Names::Profiles),
    (&["subscriptions", "update"], "name", Names::Subscriptions),
    (&["config", "show"], "profile", Names::Profiles),
    (&["config", "edit"], "profile", Names::Profiles),
    (&["config", "history"], "profile", Names::Profiles),
    (&["config", "rollback"], "profile", Names::Profiles),
    (&["managed", "status"], "profile", Names::Profiles),
    (&["managed", "update"], "profile", Names::Profiles),
    (&["managed", "takeover"], "profile", Names::Profiles),
    (&["managed", "hand-back"], "profile", Names::Profiles),
    (&["subscriptions", "list"], "profile", Names::Profiles),
    (&["subscriptions", "update"], "profile", Names::Profiles),
    (&["rule-sets", "update"], "names", Names::RuleSets),
    (&["overlays", "rm"], "id", Names::Overlays),
];

/// The command-line syntax with the names the kernel knows.
pub(crate) fn command() -> Command {
    fn add(command: Command, path: &[&str], argument: &'static str, names: Names) -> Command {
        match path {
            [] => command.mut_arg(argument, |a| {
                a.add(ArgValueCandidates::new(move || candidates(names)))
            }),
            [first, rest @ ..] => command.mut_subcommand(first, |c| add(c, rest, argument, names)),
        }
    }
    /// Options are offered where nothing else is, or once a dash is typed.
    fn options_last(command: Command) -> Command {
        command
            .mut_args(|a| {
                let option = !a.is_positional();
                a.hide(option)
            })
            .mut_subcommands(options_last)
    }
    let mut command = args::command();
    // Adds `--help` and the global options to every command.
    command.build();
    ARGUMENTS
        .into_iter()
        .fold(options_last(command), |command, (path, argument, names)| {
            add(command, path, argument, names)
        })
}

/// The names to offer; none when no kernel answers, as a shell has no place
/// for an error.
fn candidates(names: Names) -> Vec<CompletionCandidate> {
    let words = std::env::args_os().skip_while(|word| word != "--").skip(1);
    let Ok(typed) = args::command()
        .ignore_errors(true)
        .try_get_matches_from(words)
    else {
        return Vec::new();
    };
    let path = |name| typed.get_one::<PathBuf>(name).cloned();
    let ctx = Context {
        overrides: Overrides {
            config_dir: path("config_dir"),
            state_dir: path("state_dir"),
            cache_dir: path("cache_dir"),
            runtime_dir: path("runtime_dir"),
        },
        socket: path("socket"),
        json: false,
        show_secrets: false,
        device: None,
        agent: None,
        words: "rivulet".into(),
    };
    // bash alone inserts a candidate as it is.
    let bash = std::env::var_os("_CLAP_COMPLETE_COMP_TYPE").is_some();
    client::names(&ctx, names, typed_group(&typed).as_deref())
        .into_iter()
        .map(|name| CompletionCandidate::new(if bash { escaped(&name) } else { name }))
        .collect()
}

/// `name` as one word of a shell.
fn escaped(name: &str) -> String {
    let mut word = String::new();
    for c in name.chars() {
        if c.is_ascii() && !c.is_ascii_alphanumeric() && !"-_./:@%+=,".contains(c) {
            word.push('\\');
        }
        word.push(c);
    }
    word
}

/// The group of `rivulet groups select <group>`. Shells pass on words as
/// typed, with their quotes.
fn typed_group(typed: &ArgMatches) -> Option<String> {
    let (_, groups) = typed.subcommand()?;
    let (_, select) = groups.subcommand()?;
    let group = select.try_get_one::<String>("group").ok()??;
    Some(group.replace(['\\', '\'', '"'], ""))
}

#[cfg(test)]
mod tests {
    /// clap refuses to change a command or an argument that does not exist.
    #[test]
    fn every_argument_exists() {
        super::command().debug_assert();
    }
}
