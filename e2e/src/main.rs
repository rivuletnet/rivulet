//! The `rivulet` command, built inside this package so the end-to-end tests
//! can run it. Identical to the `rivulet` executable of `rivulet-cli`.

fn main() -> std::process::ExitCode {
    rivulet_cli::main()
}
