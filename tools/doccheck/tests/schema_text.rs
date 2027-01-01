//! The clients translate labels, descriptions and enum choices from the configuration schema.

use regex::Regex;
use rivulet_doccheck::repo_root;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::LazyLock;

static HAN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Han}+").unwrap());

fn collect_text<'a>(value: &'a Value, sources: &mut BTreeSet<&'a str>) {
    match value {
        Value::Object(fields) => {
            for (key, child) in fields {
                if matches!(key.as_str(), "title" | "description")
                    && let Some(text) = child.as_str()
                    && HAN.is_match(text)
                {
                    sources.insert(text);
                }
                if key == "x-rivulet-enum-titles" {
                    for title in child
                        .as_array()
                        .expect("expected an array of choice labels")
                    {
                        let text = title.as_str().expect("expected a choice label");
                        if HAN.is_match(text) {
                            sources.insert(text);
                        }
                    }
                }
                collect_text(child, sources);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_text(item, sources);
            }
        }
        _ => {}
    }
}

// In examples such as `rivulet mode <模式>` only the placeholder is localizable.
fn matches_code(source: &str, translated: &str) -> bool {
    if !HAN.is_match(source) {
        return source == translated;
    }
    let escaped = regex::escape(source);
    let pattern = HAN.replace_all(&escaped, "[a-zA-Zа-яА-ЯёЁ_]+");
    Regex::new(&format!(r"\A{pattern}\z"))
        .unwrap()
        .is_match(translated)
}

fn numbers(text: &str) -> Vec<&str> {
    static NUMBER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[0-9]+(?:\.[0-9]+)*%?").unwrap());
    let mut values: Vec<_> = NUMBER.find_iter(text).map(|m| m.as_str()).collect();
    values.sort_unstable();
    values
}

fn check_translation(source: &str, locale: &str, text: &str) {
    let context = format!("{locale} translation of {source:?}: {text:?}");
    assert!(!text.trim().is_empty() && !HAN.is_match(text), "{context}");
    assert_eq!(
        numbers(source),
        numbers(text),
        "changed numbers in {context}"
    );
    let rate = if locale == "ru" {
        "Мбит/с"
    } else {
        "Mbps"
    };
    assert_eq!(
        source.matches("Mbps").count(),
        text.matches(rate).count(),
        "changed rate units in {context}"
    );

    // A translation can reorder examples, but must preserve every occurrence.
    assert_eq!(
        text.matches('`').count() % 2,
        0,
        "unpaired backtick in {context}"
    );
    let mut snippets: Vec<_> = text.split('`').skip(1).step_by(2).collect();
    for code in source.split('`').skip(1).step_by(2) {
        let index = snippets
            .iter()
            .position(|s| matches_code(code, s))
            .unwrap_or_else(|| panic!("missing `{code}` in {context}"));
        snippets.swap_remove(index);
    }
    assert!(snippets.is_empty(), "extra code {snippets:?} in {context}");
}

#[test]
fn apple_schema_translations_match_the_shared_catalog() {
    let root = repo_root();
    let bundled = root.join("apps/macos/Sources/RivuletControlBase/Resources/schema-text.json");
    let shared = root.join("apps/schema-text.json");
    assert!(
        fs::read(&bundled).unwrap() == fs::read(&shared).unwrap(),
        "copy {} to {} after updating the catalog",
        shared.display(),
        bundled.display()
    );
}

#[test]
fn translations_cover_configuration_schema_text() {
    let root = repo_root();
    let schema: Value = serde_json::from_str(
        &fs::read_to_string(root.join("crates/config/schema/config.json")).unwrap(),
    )
    .unwrap();
    let mut sources = BTreeSet::new();
    collect_text(&schema, &mut sources);

    let translations: BTreeMap<String, BTreeMap<String, String>> =
        serde_json::from_str(&fs::read_to_string(root.join("apps/schema-text.json")).unwrap())
            .unwrap();
    let keys: BTreeSet<_> = translations.keys().map(String::as_str).collect();
    let missing: Vec<_> = sources.difference(&keys).collect();
    let extra: Vec<_> = keys.difference(&sources).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "missing: {missing:?}\nextra: {extra:?}"
    );
    for (source, entry) in &translations {
        assert_eq!(entry.len(), 2, "expected en and ru for {source:?}");
        for locale in ["en", "ru"] {
            let text = entry
                .get(locale)
                .unwrap_or_else(|| panic!("missing {locale} for {source:?}"));
            check_translation(source, locale, text);
        }
    }
}
