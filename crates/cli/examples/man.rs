//! Writes the manual, a page for each command, to the directory given.

/// The manual leaves out what help pages say first: the examples.
fn with_examples(command: clap::Command) -> clap::Command {
    let examples = command.get_before_help().cloned();
    command
        .after_help(examples.unwrap_or_default())
        .mut_subcommands(with_examples)
}

fn main() -> std::io::Result<()> {
    let dir = std::env::args_os().nth(1).expect("a directory to write to");
    std::fs::create_dir_all(&dir)?;
    clap_mangen::generate_to(with_examples(rivulet_cli::command()), dir)
}
