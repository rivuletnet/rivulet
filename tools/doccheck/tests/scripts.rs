//! Exercise verification scripts without building or touching the host network.

use rivulet_doccheck::repo_root;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};

fn command_output(command: &mut Command) -> Output {
    command
        .output()
        .unwrap_or_else(|err| panic!("{command:?}: {err}"))
}

fn succeeded(command: &mut Command) -> Output {
    let out = command_output(command);
    assert!(
        out.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn executable(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn with_commands(bin: &Path, command: &mut Command) {
    let mut paths = vec![bin.to_path_buf()];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    command.env("PATH", std::env::join_paths(paths).unwrap());
}

#[test]
fn verification_gates_hosts_and_stops_on_bad_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path();
    executable(&path.join("uname"), "#!/bin/bash\necho Darwin\n");
    executable(
        &path.join("sysctl"),
        "#!/bin/bash\necho \"${FAKE_VM:-0}\"\n",
    );
    executable(
        &path.join("df"),
        "#!/bin/bash\nprintf 'header\\ndata 0 0 %s\\n' \"${FREE_KIB:-40000000}\"\n",
    );
    executable(
        &path.join("cargo"),
        "#!/bin/bash\necho \"$*: ${CARGO_BUILD_JOBS:-}\" >> \"$CHECK_LOG\"\n[[ $1 != metadata || -z ${BAD_METADATA:-} ]]\n",
    );

    executable(
        &path.join("npm"),
        "#!/bin/bash\necho \"npm $*: ${CARGO_BUILD_JOBS:-}\" >> \"$CHECK_LOG\"\n",
    );
    executable(
        &path.join("python3"),
        "#!/bin/bash\nif [[ $1 != -c ]]; then echo \"python3 $*: ${CARGO_BUILD_JOBS:-}\" >> \"$CHECK_LOG\"; fi\n",
    );
    let log = path.join("commands");
    let script = repo_root().join("scripts/check.sh");
    let check = || {
        let mut command = Command::new("bash");
        command
            .arg(&script)
            .env("CHECK_LOG", &log)
            .env_remove("CARGO_BUILD_JOBS");
        with_commands(path, &mut command);
        command
    };
    for mode in ["", "--root"] {
        let out = command_output(check().arg(mode));
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("test VM"));
    }
    assert!(!log.exists());
    let out = command_output(check().arg("--host").env("FREE_KIB", "1000"));
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("30 GiB"));
    assert!(!log.exists());
    succeeded(check().arg("--host"));
    let calls = fs::read_to_string(&log).unwrap();
    assert_eq!(calls.lines().count(), 7);
    assert!(calls.contains("python3 tools/licenses/generate.py"));
    assert!(calls.contains("npm run docs:build"));
    assert!(calls.contains("fmt --check"));
    assert!(calls.lines().all(|line| line.ends_with(": 4")));
    assert!(calls.contains("test -p rivulet-doccheck --locked"));
    assert!(!calls.contains("test --workspace"));
    fs::remove_file(&log).unwrap();
    succeeded(check().args(["--dev", "rivulet-transport", "pool"]));
    let calls = fs::read_to_string(&log).unwrap();
    assert!(calls.contains("test --locked -p rivulet-transport --test pool: 4"));
    assert!(calls.contains("clippy --workspace --all-targets --locked -- -D warnings: 4"));
    fs::remove_file(&log).unwrap();
    for (mode, jobs, expected) in [
        ("--host", "1", "1"),
        ("--dev", "2", "2"),
        ("--dev", "4", "4"),
        ("--host", "12", "4"),
        ("--dev", "0", "4"),
        ("--dev", "invalid", "4"),
    ] {
        succeeded(check().arg(mode).env("CARGO_BUILD_JOBS", jobs));
        let calls = fs::read_to_string(&log).unwrap();
        let suffix = format!(": {expected}");
        assert!(calls.lines().all(|line| line.ends_with(&suffix)), "{calls}");
        fs::remove_file(&log).unwrap();
    }
    let out = command_output(check().env("FAKE_VM", "1").env("BAD_METADATA", "1"));
    assert!(!out.status.success());
    assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 1);
    fs::remove_file(&log).unwrap();
    succeeded(check().env("FAKE_VM", "1"));
    let calls = fs::read_to_string(&log).unwrap();
    assert_eq!(calls.lines().count(), 8);
    assert!(calls.contains("test --workspace --all-targets --locked"));
}
