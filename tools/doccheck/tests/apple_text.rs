//! Keep the shared Swift package's localization resources checked on non-Apple CI, too.
use regex::Regex;
use rivulet_doccheck::{git_files, repo_root};
use std::collections::BTreeSet;
use std::fs;

#[test]
fn shared_apple_messages_match_their_keys_and_format_arguments() {
    let root = repo_root();
    let source = "apps/macos/Sources";
    let call = Regex::new(r#"\b(?:L|localized)\(\s*"((?:[^"\\]|\\.)*)""#).unwrap();
    let mut required = BTreeSet::new();
    for path in git_files(&root, &[source]) {
        if !path.to_string_lossy().ends_with(".swift") {
            continue;
        }
        let swift = fs::read_to_string(root.join(path)).unwrap();
        for capture in call.captures_iter(&swift) {
            required.insert(capture[1].replace(r"\u{a0}", "\u{a0}"));
        }
    }

    let entry = Regex::new(r#"^"((?:[^"\\]|\\.)*)"\s*=\s*"((?:[^"\\]|\\.)*)";$"#).unwrap();
    let argument = Regex::new(r"%%|%(?:([0-9]+)\$)?@|%").unwrap();
    for lang in ["zh-Hans", "en", "ru"] {
        let file = root.join(source).join(format!(
            "RivuletControlBase/Resources/{lang}.lproj/Localizable.strings"
        ));
        let mut found = BTreeSet::new();
        for line in fs::read_to_string(file).unwrap().lines().map(str::trim) {
            if line.is_empty() || line.starts_with("//") {
                continue;
            }
            let (_, [key, value]) = entry
                .captures(line)
                .unwrap_or_else(|| panic!("{lang}: {line}"))
                .extract();
            assert!(found.insert(key.to_owned()), "{lang}: duplicate {key}");
            assert!(!value.is_empty(), "{lang}: empty {key}");
            // Only messages with arguments go through String(format:). The literal
            // key uses %@ in order, but a translation may reorder with %2$@ etc.
            let count = key.matches("%@").count();
            if count == 0 {
                assert!(
                    !argument.captures_iter(value).any(|m| m[0].ends_with('@')),
                    "{lang}: {key}"
                );
                continue;
            }
            let mut positions = Vec::new();
            let mut numbered = false;
            for m in argument.captures_iter(value) {
                if &m[0] == "%%" {
                    continue;
                }
                assert_ne!(&m[0], "%", "{lang}: invalid format in {key}");
                let index = m.get(1);
                if !positions.is_empty() {
                    assert_eq!(
                        numbered,
                        index.is_some(),
                        "{lang}: mixed positions in {key}"
                    );
                }
                numbered = index.is_some();
                positions.push(index.map_or(positions.len() + 1, |n| {
                    n.as_str().parse::<usize>().unwrap()
                }));
            }
            positions.sort_unstable();
            assert_eq!(positions, (1..=count).collect::<Vec<_>>(), "{lang}: {key}");
        }
        let missing: Vec<_> = required.difference(&found).collect();
        let unused: Vec<_> = found.difference(&required).collect();
        assert!(
            missing.is_empty() && unused.is_empty(),
            "{lang}: missing {missing:?}, unused {unused:?}"
        );
    }
}
