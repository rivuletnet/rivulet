//! The generated control protocol bindings match the schema they were generated from.

use rivulet_doccheck::repo_root;
use sha2::{Digest, Sha256};
use std::fs;

const SCHEMA: &str = "crates/control/schema/control.json";
const HEADER: &str = "// Schema SHA-256: ";

/// Each binding with the command that regenerates it.
const BINDINGS: [(&str, &str); 5] = [
    (
        "apps/android/control/src/main/kotlin/dev/rivulet/control/Schema.gen.kt",
        "./gradlew generateSchema (in apps/android)",
    ),
    (
        "apps/macos/Sources/RivuletControl/Schema.gen.swift",
        "swift run rivulet-schema-gen (in apps/macos)",
    ),
    (
        "apps/macos/Sources/RivuletControlBase/Schema.gen.swift",
        "swift run rivulet-schema-gen (in apps/macos)",
    ),
    (
        "apps/windows/Core/Control/Schema.gen.cs",
        "dotnet run --project SchemaGen (in apps/windows)",
    ),
    ("panel/src/lib/api/schema.gen.ts", "npm run gen (in panel)"),
];

#[test]
fn generated_bindings_match_the_schema() {
    let root = repo_root();
    let schema = fs::read(root.join(SCHEMA)).expect("read the control schema");
    let current = hex::encode(Sha256::digest(&schema));
    let stale: Vec<String> = BINDINGS
        .iter()
        .filter_map(|(path, command)| {
            let text = fs::read_to_string(root.join(path))
                .unwrap_or_else(|err| panic!("read {path}: {err}"));
            let recorded = text
                .lines()
                .take(10)
                .find_map(|line| line.strip_prefix(HEADER));
            (recorded != Some(current.as_str())).then(|| format!("  {path}: {command}"))
        })
        .collect();
    assert!(
        stale.is_empty(),
        "generated bindings are out of date with {SCHEMA}; regenerate them:\n{}",
        stale.join("\n")
    );
}
