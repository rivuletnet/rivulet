//! The words for the values the kernel names are defined once, in the text table
//! (`apps/text.toml`): the generated files match it, every value has its words, and no app or
//! panel source writes one of its Chinese phrases itself.

use regex::Regex;
use rivulet_doccheck::text::{self, Family};
use rivulet_doccheck::{git_files, repo_root};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

/// Sources that still write a phrase of the table, as `path<TAB>phrase<TAB>times` (values
/// as `{}`), until the apps and the panel read the generated tables. Only shrinks.
const ALLOWED: &str = "tools/doccheck/text-literals.txt";

#[test]
fn generated_files_match_the_text_table() {
    let root = repo_root();
    let table = text::load(&root).unwrap_or_else(|e| panic!("{e}"));
    let stale: Vec<&str> = text::render(&table)
        .iter()
        .filter(|(path, text)| {
            fs::read_to_string(root.join(path)).ok().as_deref() != Some(text.as_str())
        })
        .map(|(path, _)| *path)
        .collect();
    assert!(
        stale.is_empty(),
        "out of date with {}: {}\nregenerate them with `{}`",
        text::TABLE,
        stale.join(", "),
        text::COMMAND
    );
}

#[test]
fn apps_get_all_translations_but_cli_and_imported_names_stay_monolingual() {
    let mut table = text::load(&repo_root()).unwrap();
    let word = table.iter_mut().find(|f| f.name == "word").unwrap();
    let group = word
        .entries
        .iter_mut()
        .find(|e| e.key == "group_name.pick")
        .unwrap();
    group.zh = "选组样例".into();
    group.en = "sample selector".into();
    group.ru = "пример выбора".into();
    let outputs = text::render(&table);
    for path in [
        text::SWIFT,
        text::KOTLIN,
        text::CSHARP,
        text::TYPESCRIPT,
        text::RUST,
        text::NAMES,
    ] {
        let output = &outputs[path];
        assert_eq!(output.contains("选组样例"), path != text::RUST, "{path}");
        assert_eq!(
            output.contains("sample selector"),
            path != text::NAMES,
            "{path}"
        );
        assert_eq!(
            output.contains("пример выбора"),
            !matches!(path, text::RUST | text::NAMES),
            "{path}"
        );
    }
}

/// The values of an enum of the control schema: plain strings, or the `kind` of tagged ones.
fn schema_values(defs: &serde_json::Value, name: &str) -> BTreeSet<String> {
    let def = &defs[name];
    let mut values = BTreeSet::new();
    for case in def["oneOf"].as_array().into_iter().flatten() {
        let value = case["const"]
            .as_str()
            .or_else(|| case["properties"]["kind"]["const"].as_str());
        values.insert(
            value
                .unwrap_or_else(|| panic!("{name}: a case without a value: {case}"))
                .to_owned(),
        );
    }
    for value in def["enum"].as_array().into_iter().flatten() {
        values.insert(value.as_str().expect("a string value").to_owned());
    }
    assert!(!values.is_empty(), "the control schema has no enum {name}");
    values
}

/// Which values a family's keys are, by the control schema: `(family, key prefix, enums)`.
const SOURCES: &[(&str, &str, &[&str])] = &[
    ("reason", "", &["ReasonCode"]),
    ("event", "", &["EventKind"]),
    ("conclusion", "", &["ConclusionKind"]),
    ("attention", "", &["AttentionItem"]),
    ("level", "", &["ConclusionLevel"]),
    ("action", "", &["ConclusionAction"]),
    ("button", "", &["ConclusionButton"]),
    ("stage", "", &["InsightStage", "TimingStage"]),
    ("problem", "", &["InsightProblemKind"]),
    ("leg", "", &["InsightLeg"]),
    ("object_kind", "", &["ConclusionObjectKind"]),
    ("conclusion_end", "", &["ConclusionEnd", "AttentionEnd"]),
    ("word", "insight_state.", &["InsightState"]),
    ("word", "capture_way.", &["AttentionCaptureWay"]),
    ("word", "tailscale_state.", &["TailscaleState"]),
    ("word", "group_switch_reason.", &["GroupSwitchReason"]),
    ("word", "state_store.", &["StateStore"]),
    ("word", "scope.", &["ConclusionScope"]),
    ("word", "update_phase.", &["UpdatePhase"]),
    ("word", "link_pairing.", &["LinkPairingState"]),
];

/// What is missing from or unknown to the table, against the schema's enums.
fn coverage(table: &[Family], defs: &serde_json::Value) -> Vec<String> {
    let mut errors = Vec::new();
    for (family, prefix, enums) in SOURCES {
        let want: BTreeSet<String> = enums
            .iter()
            .flat_map(|e| schema_values(defs, e))
            .map(|v| format!("{prefix}{v}"))
            .collect();
        let entries = &table
            .iter()
            .find(|f| f.name == *family)
            .expect("a family of the table")
            .entries;
        let have: BTreeSet<String> = entries
            .iter()
            .map(|e| e.value().to_owned())
            .filter(|v| v.starts_with(prefix))
            .collect();
        for missing in want.difference(&have) {
            errors.push(format!("{family}.{missing}: no words for this value"));
        }
        for unknown in have.difference(&want) {
            errors.push(format!(
                "{family}.{unknown}: not a value of {}",
                enums.join(" or ")
            ));
        }
    }
    errors
}

#[test]
fn every_value_the_kernel_names_has_its_words() {
    let root = repo_root();
    let table = text::load(&root).unwrap_or_else(|e| panic!("{e}"));
    let schema: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(root.join("crates/control/schema/control.json"))
            .expect("read the control schema"),
    )
    .expect("the control schema is JSON");
    let errors = coverage(&table, &schema["$defs"]);
    assert!(
        errors.is_empty(),
        "{} and the kernel's values differ:\n{}",
        text::TABLE,
        errors.join("\n")
    );
}

#[test]
fn every_problem_variant_has_a_standalone_state_in_each_language() {
    let table = text::load(&repo_root()).unwrap();
    let problems = table.iter().find(|f| f.name == "problem").unwrap();
    let states = table.iter().find(|f| f.name == "problem_state").unwrap();
    assert_eq!(states.entries.len(), problems.entries.len());
    for problem in &problems.entries {
        let state = states
            .get(&problem.key)
            .unwrap_or_else(|| panic!("missing problem_state.{}", problem.key));
        for phrase in [&state.zh, &state.en, &state.ru] {
            assert!(
                text::placeholders(phrase).unwrap().is_empty(),
                "problem_state.{}: {phrase}",
                state.key
            );
        }
    }
}

/// Placeholders a client works out from other params (the table's header says
/// how), with the params it needs.
const COMPUTED: [(&str, &[&str]); 9] = [
    ("timeout", &["timeout_ms"]),
    ("elapsed", &["elapsed_ms"]),
    ("size_limit", &["limit_bytes"]),
    ("rule_number", &["rule"]),
    (
        "versions",
        &["running_handover_version", "new_handover_version"],
    ),
    ("at", &["line", "column"]),
    ("seen", &["last_seen_ms"]),
    ("ago", &["last_seen_ms"]),
    ("here_word", &["here"]),
];

/// A part of a phrase whose placeholder never has a value silently disappears
/// from every client.
#[test]
fn reason_phrases_fill_only_the_params_the_kernel_sends() {
    let table = text::load(&repo_root()).unwrap_or_else(|e| panic!("{e}"));
    let known = &table.iter().find(|f| f.name == "reason").unwrap().entries;
    let phrases = table.iter().filter(|f| matches!(f.name, "reason" | "next"));
    let params: BTreeMap<_, _> = rivulet_core::reason::REASON_PARAMS
        .iter()
        .copied()
        .collect();
    let placeholder = regex::Regex::new(r"\{(\w+)\}").unwrap();
    let mut errors = Vec::new();
    for entry in phrases.flat_map(|f| &f.entries) {
        if !known.iter().any(|e| e.key == entry.value()) {
            errors.push(format!("{}: not a reason", entry.key));
        }
        let Some(sent) = params.get(entry.value()) else {
            continue;
        };
        for found in placeholder.captures_iter(&entry.zh) {
            let name = &found[1];
            let needs = COMPUTED
                .iter()
                .find(|(computed, _)| *computed == name)
                .map_or_else(|| vec![name], |(_, needs)| needs.to_vec());
            if !needs.iter().all(|need| sent.contains(need)) {
                errors.push(format!(
                    "{}: {{{name}}} needs {needs:?}; sent {sent:?}",
                    entry.key
                ));
            }
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

// A translated sentence can still contain an untranslated menu path. Check the
// templates before inserting user-supplied names, which may use any script.
#[test]
fn translated_phrases_do_not_leak_chinese_labels() {
    for family in text::load(&repo_root()).unwrap() {
        for entry in family.entries {
            for (lang, phrase) in [("en", entry.en), ("ru", entry.ru)] {
                assert!(
                    !chinese(&phrase),
                    "{}.{} ({lang}): {phrase}",
                    family.name,
                    entry.key
                );
            }
        }
    }
}

/// App users on phones need an alternative to shell commands in every language.
#[test]
fn what_to_do_next_is_never_only_a_command() {
    let table = text::load(&repo_root()).unwrap();
    let next = table.iter().find(|f| f.name == "next").unwrap();
    for entry in &next.entries {
        for (phrase, alternative) in [
            (&entry.zh, "，或运行 "),
            (&entry.en, " or run: "),
            (&entry.ru, " или выполните "),
        ] {
            for (at, _) in phrase.match_indices("rivulet ") {
                assert!(
                    phrase[..at].ends_with(alternative),
                    "{}: {phrase}",
                    entry.key
                );
            }
        }
    }
}

#[test]
fn a_missing_value_is_caught() {
    let root = repo_root();
    let mut table = text::load(&root).unwrap_or_else(|e| panic!("{e}"));
    let schema: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(root.join("crates/control/schema/control.json")).unwrap(),
    )
    .unwrap();
    let level = table.iter_mut().find(|f| f.name == "level").unwrap();
    level.entries.retain(|e| e.key != "needs_you");
    level.entries.push(text::Entry {
        key: "urgent".into(),
        zh: "紧急".into(),
        en: "urgent".into(),
        ru: "срочно".into(),
    });
    assert_eq!(
        coverage(&table, &schema["$defs"]),
        [
            "level.needs_you: no words for this value",
            "level.urgent: not a value of ConclusionLevel"
        ]
    );
}

fn with_reason(translations: &str) -> Result<Vec<Family>, String> {
    let mut full = format!("[reason]\n\"dns.timeout\" = {{ {translations} }}\n");
    for (name, _) in text::FAMILIES.iter().skip(1) {
        full.push_str(&format!("[{name}]\n"));
    }
    text::parse(&full)
}

#[test]
fn every_key_needs_three_nonempty_translations() {
    let valid = r#"zh = "超时", en = "timeout", ru = "Тайм-аут""#;
    for (translations, expected) in [
        (
            valid.replace(", ru = \"Тайм-аут\"", ""),
            "`ru` must be a string",
        ),
        (
            valid.replace("Тайм-аут", " "),
            "`ru` must be one trimmed line",
        ),
        (valid.replace("ru =", "fr ="), "unknown language `fr`"),
    ] {
        let error = with_reason(&translations).unwrap_err();
        assert!(
            error.contains("reason.dns.timeout") && error.contains(expected),
            "{error}"
        );
    }
}

#[test]
fn the_table_checks_placeholders_in_each_optional_part() {
    let valid = r#"zh = "DNS 超时 · {timeout}", en = "DNS timeout · {timeout}", ru = "Тайм-аут DNS · {timeout}""#;
    with_reason(valid).unwrap();
    for (translations, expected) in [
        (
            valid.replace("DNS timeout · {timeout}", "DNS timeout"),
            "`en` fills",
        ),
        (
            valid.replace("DNS · {timeout}", "DNS · {elapsed}"),
            "`ru` fills",
        ),
        (
            valid.replace("Тайм-аут DNS · {timeout}", "Тайм-аут {timeout} · DNS"),
            "`ru` fills",
        ),
        (
            valid.replace("DNS · {timeout}", "DNS · {timeout"),
            "unclosed",
        ),
    ] {
        let error = with_reason(&translations).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn fill_leaves_out_the_parts_without_values() {
    let args = BTreeMap::from([("timeout", "5 s"), ("empty", "")]);
    assert_eq!(text::fill("DNS 超时 · {timeout}", &args), "DNS 超时 · 5 s");
    assert_eq!(text::fill("DNS 超时 · {rule}", &args), "DNS 超时");
    assert_eq!(text::fill("{empty} 慢 · {timeout}", &args), "5 s");
}

#[test]
fn no_space_stands_between_a_chinese_name_and_de() {
    let said = |name| text::fill("{name} 的 DNS 变慢", &BTreeMap::from([("name", name)]));
    assert_eq!(said("蜂窝"), "蜂窝的 DNS 变慢");
    assert_eq!(said("Home"), "Home 的 DNS 变慢");
    assert_eq!(said("家里 2 楼"), "家里 2 楼的 DNS 变慢");
    assert_eq!(said("东京 01"), "东京 01 的 DNS 变慢");
    let slower = text::fill("{name} 变慢", &BTreeMap::from([("name", "家里")]));
    assert_eq!(slower, "家里 变慢");
}

/// Which literals a file can hold, by language.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Language {
    Swift,
    Kotlin,
    CSharp,
    /// `.ts`: strings and template literals.
    Script,
    /// `.svelte`: a script's strings and the markup's text.
    Svelte,
}

/// The app and panel sources. Tests, generated files and tooling are not.
fn language(path: &str) -> Option<Language> {
    if path.contains(".gen.")
        || path.contains("/src/test/")
        || path.contains("/src/androidTest/")
        || path.contains("/Tests/")
        || path.starts_with("apps/ios/UITests/")
    {
        return None;
    }
    if path.starts_with("apps/macos/Sources/") || path.starts_with("apps/ios/") {
        return path.ends_with(".swift").then_some(Language::Swift);
    }
    if path.starts_with("apps/android/") && path.contains("/src/main/") {
        return path.ends_with(".kt").then_some(Language::Kotlin);
    }
    if path.starts_with("apps/windows/") && !path.starts_with("apps/windows/Tests/") {
        return path.ends_with(".cs").then_some(Language::CSharp);
    }
    if path.starts_with("panel/src/") && !path.ends_with(".test.ts") {
        if path.ends_with(".svelte") {
            return Some(Language::Svelte);
        }
        if path.ends_with(".ts") {
            return Some(Language::Script);
        }
    }
    None
}

static DOUBLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""((?:[^"\\]|\\.)*)""#).expect("valid pattern"));
static SINGLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"'((?:[^'\\]|\\.)*)'").expect("valid pattern"));
static BACKTICK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`((?:[^`\\]|\\.)*)`").expect("valid pattern"));
static MARKUP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r">([^<>]+)<").expect("valid pattern"));
/// `\(value)`, with parentheses inside up to two deep.
static SWIFT_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\\\((?:[^()]|\((?:[^()]|\([^()]*\))*\))*\)").expect("valid pattern")
});
static KOTLIN_VALUE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$\{[^}]*\}|\$[A-Za-z_][A-Za-z0-9_]*").expect("valid pattern"));
/// `{value}` in an interpolated string.
static CSHARP_VALUE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{[^{}]*\}").expect("valid pattern"));
/// `${value}` in a template literal or `{value}` in Svelte markup.
static SCRIPT_VALUE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$?\{[^}]*\}").expect("valid pattern"));
static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{[a-z0-9_]+\}").expect("valid pattern"));

fn chinese(text: &str) -> bool {
    text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

/// The Chinese phrases of the table and their parts, placeholders as `{}`, with the entries
/// they come from.
fn phrases(table: &[Family]) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for f in table {
        for e in &f.entries {
            let whole = PLACEHOLDER.replace_all(&e.zh, "{}").into_owned();
            let mut forms: BTreeSet<String> =
                whole.split(text::SEPARATOR).map(str::to_owned).collect();
            forms.insert(whole);
            for form in forms.into_iter().filter(|p| chinese(p)) {
                out.entry(form)
                    .or_default()
                    .push(format!("{}.{}", f.name, e.key));
            }
        }
    }
    out
}

/// The outermost `{...}` of a Svelte line, braces paired (`${...}` inside
/// a template string included).
fn interpolations(line: &str) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (i, c) in line.char_indices() {
        match c {
            '{' => {
                if depth == 0 {
                    start = i;
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    out.push(start..i + 1);
                }
            }
            _ => {}
        }
    }
    out
}

/// The text literals on one line, values written into them as `{}`.
fn literals(language: Language, line: &str) -> Vec<String> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") || trimmed.starts_with('*') || trimmed.starts_with("/*") {
        return Vec::new();
    }
    // In Svelte markup, the strings inside `{...}` next to bare text are
    // pieces of that text's sentence (`删除{group ? '这个选择组' : '这个节点'}`),
    // not literals of their own.
    let pieces: Vec<std::ops::Range<usize>> = if language == Language::Svelte {
        let values = interpolations(line);
        let mut outside = String::new();
        let mut from = 0;
        for r in &values {
            outside.push_str(&line[from..r.start]);
            from = r.end;
        }
        outside.push_str(&line[from..]);
        let bare = [&*DOUBLE, &*SINGLE, &*BACKTICK]
            .iter()
            .fold(outside, |text, re| re.replace_all(&text, "").into_owned());
        if chinese(&bare) { values } else { Vec::new() }
    } else {
        Vec::new()
    };
    let mut found = Vec::new();
    let mut strings = |re: &Regex, values: &Regex| {
        for c in re.captures_iter(line) {
            let at = c.get(0).map_or(0, |m| m.start());
            if pieces.iter().any(|r| r.contains(&at)) {
                continue;
            }
            found.push(values.replace_all(&c[1], "{}").trim().to_owned());
        }
    };
    match language {
        Language::Swift => strings(&DOUBLE, &SWIFT_VALUE),
        Language::Kotlin => strings(&DOUBLE, &KOTLIN_VALUE),
        Language::CSharp => strings(&DOUBLE, &CSHARP_VALUE),
        Language::Script | Language::Svelte => {
            strings(&DOUBLE, &SCRIPT_VALUE);
            strings(&SINGLE, &SCRIPT_VALUE);
            strings(&BACKTICK, &SCRIPT_VALUE);
            if language == Language::Svelte {
                strings(&MARKUP, &SCRIPT_VALUE);
            }
        }
    }
    found.retain(|s| chinese(s));
    found
}

/// A phrase of the table written in a source: where it is first, which entries it is and how
/// many times the source writes it.
#[derive(Debug)]
struct Written {
    at: String,
    entries: Vec<String>,
    times: usize,
}

/// Every literal that is a phrase of the table, by `path<TAB>phrase`.
fn scan(root: &Path, table: &[Family]) -> BTreeMap<String, Written> {
    let phrases = phrases(table);
    let mut found = BTreeMap::new();
    for path in git_files(
        root,
        &[
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            "apps",
            "panel",
        ],
    ) {
        let path = path.to_string_lossy().replace('\\', "/");
        let Some(language) = language(&path) else {
            continue;
        };
        let Ok(source) = fs::read_to_string(root.join(&path)) else {
            continue;
        };
        for (i, line) in source.lines().enumerate() {
            for literal in literals(language, line) {
                if let Some(entries) = phrases.get(&literal) {
                    found
                        .entry(format!("{path}\t{literal}"))
                        .or_insert_with(|| Written {
                            at: format!("{path}:{}", i + 1),
                            entries: entries.clone(),
                            times: 0,
                        })
                        .times += 1;
                }
            }
        }
    }
    found
}

/// The list, by `path<TAB>phrase`, with how many times each may be written.
fn allowed(root: &Path) -> BTreeMap<String, usize> {
    fs::read_to_string(root.join(ALLOWED))
        .unwrap_or_else(|e| panic!("read {ALLOWED}: {e}"))
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (key, times) = l
                .rsplit_once('\t')
                .unwrap_or_else(|| panic!("{ALLOWED}: `{l}` is not path, phrase and times"));
            let times = times
                .parse()
                .unwrap_or_else(|_| panic!("{ALLOWED}: `{l}`: times is not a number"));
            (key.to_owned(), times)
        })
        .collect()
}

/// What the scan found beyond the list, and the lines of the list to lower or remove.
fn against(
    found: &BTreeMap<String, Written>,
    allowed: &BTreeMap<String, usize>,
) -> [Vec<String>; 2] {
    let mut written = Vec::new();
    for (key, w) in found {
        let may = allowed.get(key).copied().unwrap_or(0);
        if w.times > may {
            let phrase = key.split('\t').nth(1).unwrap_or_default();
            written.push(format!(
                "{}: `{phrase}` is {} of {}, written {} time(s), {may} allowed; use the generated \
                 table (apps/text.toml)",
                w.at,
                w.entries.join(", "),
                text::TABLE,
                w.times
            ));
        }
    }
    let mut fewer = Vec::new();
    for (key, &may) in allowed {
        let times = found.get(key).map_or(0, |w| w.times);
        if times < may {
            fewer.push(if times == 0 {
                format!("{key}\t{may}: remove the line")
            } else {
                format!("{key}\t{may}: now {times}")
            });
        }
    }
    [written, fewer]
}

#[test]
fn no_phrase_of_the_table_is_written_outside_it() {
    let root = repo_root();
    let table = text::load(&root).unwrap_or_else(|e| panic!("{e}"));
    let [written, fewer] = against(&scan(&root, &table), &allowed(&root));
    assert!(
        written.is_empty() && fewer.is_empty(),
        "the table's phrases come from the generated tables only:\n{}\n\
         written less than {ALLOWED} allows, update it:\n{}",
        written.join("\n"),
        fewer.join("\n")
    );
}

#[test]
fn a_second_copy_in_a_listed_source_is_caught() {
    let written = |times| Written {
        at: "a.swift:1".into(),
        entries: vec!["conclusion.mtu_blackhole".into()],
        times,
    };
    let allowed = BTreeMap::from([("a.swift\t大包不通".to_owned(), 1)]);
    let found = |times| BTreeMap::from([("a.swift\t大包不通".to_owned(), written(times))]);
    assert_eq!(
        against(&found(1), &allowed),
        [Vec::<String>::new(), Vec::new()]
    );
    assert_eq!(against(&found(2), &allowed)[0].len(), 1);
    assert_eq!(against(&BTreeMap::new(), &allowed)[1].len(), 1);
}

#[test]
fn the_scan_catches_phrases_and_passes_others() {
    let table = text::load(&repo_root()).unwrap_or_else(|e| panic!("{e}"));
    let phrases = phrases(&table);
    let caught = [
        (Language::Swift, r#"        case .mtuBlackhole: "大包不通""#),
        (
            Language::Swift,
            r#"    static let failureStages = ["resolve": "解析", "tls": "握手"]"#,
        ),
        (
            Language::Swift,
            r#"            return "\(day(e.expireMs))到期""#,
        ),
        (
            Language::Kotlin,
            r#"    "subscription_expired" -> "订阅 ${e.subscription} 已到期""#,
        ),
        (Language::Kotlin, r#"    else -> "订阅 $name 已到期""#),
        (Language::CSharp, r#"    _ => $"订阅 {name} 已到期","#),
        (Language::Script, "  mtu_blackhole: '大包不通',"),
        (Language::Script, "  return `订阅 ${name} 已到期`;"),
        (Language::Svelte, "  <span class=\"tag\">大包不通</span>"),
        (Language::Svelte, "  {open ? '大包不通' : ''}"),
    ];
    for (language, line) in caught {
        assert!(
            literals(language, line)
                .iter()
                .any(|l| phrases.contains_key(l)),
            "{language:?} missed: {line}"
        );
    }
    let passed = [
        (
            Language::Swift,
            r#"Text(TextTable.conclusion["mtu_blackhole"] ?? "")"#,
        ),
        (Language::Swift, r#"// "大包不通" in a comment"#),
        (Language::Swift, r#"Text("example.org 临时直连")"#),
        (Language::Kotlin, r#"Text(TextTable.fill(phrase, args))"#),
        (
            Language::Svelte,
            "  <span>{fill(conclusion[kind], args)}</span>",
        ),
        (
            Language::Svelte,
            "    删除{kind === 'group' ? '这个选择组' : '这个节点'}",
        ),
    ];
    for (language, line) in passed {
        assert!(
            !literals(language, line)
                .iter()
                .any(|l| phrases.contains_key(l)),
            "{language:?}: {line}"
        );
    }
}
