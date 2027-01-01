//! The text table (`apps/text.toml`) and the files generated from it: the Apple apps',
//! Android's, the Windows app's, the panel's localized phrases and the CLI's English table.
//! `cargo run -p rivulet-doccheck --bin text` writes them; the `text` test checks them, checks
//! that every value the kernel names has its words, and rejects the table's Chinese phrases
//! written anywhere else.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

/// The table, relative to the repository root.
pub const TABLE: &str = "apps/text.toml";
/// The command that regenerates every output.
pub const COMMAND: &str = "cargo run -p rivulet-doccheck --bin text";

pub const SWIFT: &str = "apps/macos/Sources/RivuletControlBase/Text.gen.swift";
pub const KOTLIN: &str = "apps/android/control/src/main/kotlin/dev/rivulet/control/Text.gen.kt";
pub const CSHARP: &str = "apps/windows/Core/Control/Text.gen.cs";
pub const TYPESCRIPT: &str = "panel/src/lib/text.gen.ts";
pub const RUST: &str = "crates/cli/src/text.gen.rs";
/// The names the importer gives what it makes.
pub const NAMES: &str = "crates/config/src/import/names.gen.rs";

/// The families, in the order the outputs list them, with what each holds (for the page).
pub const FAMILIES: [(&str, &str); 16] = [
    ("reason", "原因码的短语"),
    ("next", "看到原因之后可以做什么，按原因码"),
    ("event", "事件的标题"),
    ("conclusion", "结论的标题，按种类"),
    ("attention", "待处理标题下面的一行，按种类"),
    ("level", "结论的级别"),
    ("action", "内核对结论做的事"),
    ("button", "结论的按钮"),
    ("stage", "连接的阶段"),
    ("problem", "洞察里的问题，按种类"),
    ("problem_state", "洞察里的问题，已显示对象时的短状态"),
    ("leg", "时间花在哪一段"),
    ("object_kind", "结论对象的种类"),
    ("conclusion_end", "结论结束的原因"),
    ("word", "填进别的短语的值，键是占位名加值"),
    ("message", "App 自己的消息"),
];

/// Between the parts of a phrase.
pub const SEPARATOR: &str = " · ";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The kernel's value, or `value/variant`.
    pub key: String,
    pub zh: String,
    pub en: String,
    pub ru: String,
}

/// Language code and the corresponding field of a table entry.
type Translation = (&'static str, fn(&Entry) -> &str);

const LANGUAGES: [Translation; 3] = [("zh", |e| &e.zh), ("en", |e| &e.en), ("ru", |e| &e.ru)];

impl Entry {
    /// The kernel's value, without a variant.
    pub fn value(&self) -> &str {
        self.key.split('/').next().unwrap_or(&self.key)
    }
}

#[derive(Debug, Clone)]
pub struct Family {
    pub name: &'static str,
    /// What it holds, in Chinese.
    pub meaning: &'static str,
    /// Sorted by key.
    pub entries: Vec<Entry>,
}

impl Family {
    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.key == key)
    }
}

/// Reads and checks the table.
pub fn load(root: &Path) -> Result<Vec<Family>, String> {
    let text =
        std::fs::read_to_string(root.join(TABLE)).map_err(|e| format!("read {TABLE}: {e}"))?;
    parse(&text)
}

pub fn parse(text: &str) -> Result<Vec<Family>, String> {
    let table: toml::Table = text.parse().map_err(|e| format!("{TABLE}: {e}"))?;
    if let Some(name) = table.keys().find(|k| !FAMILIES.iter().any(|(f, _)| f == k)) {
        return Err(format!("{TABLE}: unknown family `{name}`"));
    }
    let mut families = Vec::new();
    for (name, meaning) in FAMILIES {
        let entries = table
            .get(name)
            .and_then(|v| v.as_table())
            .ok_or_else(|| format!("{TABLE}: no [{name}] family"))?;
        let mut out = Vec::new();
        for (key, value) in entries {
            let at = |what: &str| format!("{TABLE}: {name}.{key}: {what}");
            let value = value
                .as_table()
                .ok_or_else(|| at("expected a table of translations"))?;
            if let Some(k) = value
                .keys()
                .find(|k| !LANGUAGES.iter().any(|(lang, _)| lang == k))
            {
                return Err(at(&format!("unknown language `{k}`")));
            }
            let text = |lang: &str| {
                let phrase = value
                    .get(lang)
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| at(&format!("`{lang}` must be a string")))?;
                if phrase.trim().is_empty()
                    || phrase.trim() != phrase
                    || phrase.contains(['\n', '\r', '\\'])
                {
                    return Err(at(&format!(
                        "`{lang}` must be one trimmed line without `\\`"
                    )));
                }
                Ok(phrase.to_owned())
            };
            let entry = Entry {
                key: key.clone(),
                zh: text("zh")?,
                en: text("en")?,
                ru: text("ru")?,
            };
            let valid_key = !key.is_empty()
                && key.split('/').count() <= 2
                && key
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-./ ".contains(c));
            if !valid_key {
                return Err(at("a key is a lowercase value, optionally `/variant`"));
            }
            // A part is omitted as a unit when an argument is missing. Moving a placeholder
            // across a separator changes which words survive, even if the overall set matches.
            let parts = |lang: &str, phrase: &str| {
                phrase
                    .split(SEPARATOR)
                    .map(|part| {
                        if part.trim().is_empty() {
                            return Err(at(&format!("`{lang}` contains an empty part")));
                        }
                        placeholders(part).map_err(|e| at(&format!("`{lang}`: {e}")))
                    })
                    .collect::<Result<Vec<_>, _>>()
            };
            let zh = parts("zh", &entry.zh)?;
            for (lang, phrase) in [("en", &entry.en), ("ru", &entry.ru)] {
                let other = parts(lang, phrase)?;
                if zh != other {
                    return Err(at(&format!(
                        "`zh` fills {zh:?} but `{lang}` fills {other:?}"
                    )));
                }
            }
            out.push(entry);
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        for e in out.iter().filter(|e| e.key.contains('/')) {
            if !out.iter().any(|b| b.key == e.value()) {
                return Err(format!(
                    "{TABLE}: {name}.{}: a variant without its value `{}`",
                    e.key,
                    e.value()
                ));
            }
        }
        families.push(Family {
            name,
            meaning,
            entries: out,
        });
    }
    Ok(families)
}

/// The `{name}`s of a phrase.
pub fn placeholders(phrase: &str) -> Result<BTreeSet<String>, String> {
    let mut names = BTreeSet::new();
    let mut rest = phrase;
    while let Some(open) = rest.find(['{', '}']) {
        if rest[open..].starts_with('}') {
            return Err(format!("`}}` without `{{` in `{phrase}`"));
        }
        let close = rest[open..]
            .find('}')
            .ok_or_else(|| format!("unclosed `{{` in `{phrase}`"))?
            + open;
        let name = &rest[open + 1..close];
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            return Err(format!("`{{{name}}}` is not a placeholder like `{{name}}`"));
        }
        names.insert(name.to_owned());
        rest = &rest[close + 1..];
    }
    Ok(names)
}

/// A phrase with its placeholders filled; a part with a placeholder that has no value is left
/// out. Only GUI clients need the Chinese spacing rule in `after`.
pub fn fill(phrase: &str, args: &BTreeMap<&str, &str>) -> String {
    phrase
        .split(SEPARATOR)
        .filter_map(|part| {
            let mut out = String::new();
            let mut rest = part;
            while let Some(open) = rest.find('{') {
                let close = rest[open..].find('}')? + open;
                let value = args.get(&rest[open + 1..close]).filter(|v| !v.is_empty())?;
                out.push_str(&rest[..open]);
                out.push_str(value);
                rest = after(value, &rest[close + 1..]);
            }
            out.push_str(rest);
            Some(out)
        })
        .collect::<Vec<_>>()
        .join(SEPARATOR)
}

/// `words` as they follow `value`: `蜂窝的 DNS`, but `Home 的 DNS`.
fn after<'a>(value: &str, words: &'a str) -> &'a str {
    let chinese = value
        .chars()
        .last()
        .is_some_and(|c| ('\u{2e80}'..='\u{9fff}').contains(&c));
    match words.strip_prefix(' ') {
        Some(close) if chinese && close.starts_with('的') => close,
        _ => words,
    }
}

/// Every generated file with its contents.
pub fn render(families: &[Family]) -> BTreeMap<&'static str, String> {
    let mut out = BTreeMap::new();
    out.insert(SWIFT, swift(families));
    out.insert(KOTLIN, kotlin(families));
    out.insert(CSHARP, csharp(families));
    out.insert(TYPESCRIPT, typescript(families));
    out.insert(RUST, rust(families));
    out.insert(NAMES, names(families));
    out
}

fn header(comment: &str) -> String {
    format!("{comment} Generated from {TABLE} by `{COMMAND}`; do not edit.\n")
}

/// `object_kind` as `objectKind`.
fn camel(name: &str) -> String {
    let mut s = String::new();
    let mut upper = false;
    for c in name.chars() {
        if c == '_' {
            upper = true;
        } else if upper {
            s.push(c.to_ascii_uppercase());
            upper = false;
        } else {
            s.push(c);
        }
    }
    s
}

/// A double-quoted literal for Swift, Kotlin, C# and TypeScript. Phrases hold no `\`.
fn quoted(text: &str, kotlin: bool) -> String {
    let text = text.replace('"', "\\\"");
    let text = if kotlin {
        text.replace('$', "\\$")
    } else {
        text
    };
    format!("\"{text}\"")
}

fn capitalized(name: &str) -> String {
    format!("{}{}", name[..1].to_ascii_uppercase(), &name[1..])
}

fn swift(families: &[Family]) -> String {
    let mut s = header("//");
    s.push_str(
        r#"// The words of each value and how to fill them: apps/text.toml.
import Foundation
import Synchronization

public enum TextTable {
    private static let selected = Mutex("zh")

    /// Set the app's resolved language before reading phrases.
    public static var language: String {
        get { selected.withLock { $0 } }
        set { selected.withLock { $0 = newValue == "en" || newValue == "ru" ? newValue : "zh" } }
    }

"#,
    );
    for f in families {
        let name = camel(f.name);
        let _ = writeln!(s, "    /// {}", f.meaning);
        let _ = writeln!(
            s,
            r#"    public static var {name}: [String: String] {{
        switch language {{
        case "en": En.{name}
        case "ru": Ru.{name}
        default: Zh.{name}
        }}
    }}
"#
        );
    }
    for (lang, phrase) in LANGUAGES {
        let _ = writeln!(s, "    private enum {} {{", capitalized(lang));
        for f in families {
            let _ = writeln!(
                s,
                "        static let {}: [String: String] = [",
                camel(f.name)
            );
            for e in &f.entries {
                let _ = writeln!(
                    s,
                    "            {}: {},",
                    quoted(&e.key, false),
                    quoted(phrase(e), false)
                );
            }
            s.push_str("        ]\n");
        }
        s.push_str("    }\n\n");
    }
    s.push_str(
        "    /// `phrase` with its `{name}`s filled from `args`; a ` · ` part with a placeholder
    /// that has no value is left out.
    public static func fill(_ phrase: String, _ args: [String: String]) -> String {
        phrase.components(separatedBy: \" · \").compactMap { part -> String? in
            var out = \"\"
            var rest = Substring(part)
            while let open = rest.firstIndex(of: \"{\") {
                guard let close = rest[open...].firstIndex(of: \"}\") else { break }
                guard let value = args[String(rest[rest.index(after: open)..<close])], !value.isEmpty else { return nil }
                out += String(rest[..<open]) + value
                rest = after(value, rest[rest.index(after: close)...])
            }
            return out + rest
        }.joined(separator: \" · \")
    }

    /// `words` as they follow `value`: `蜂窝的 DNS`, but `Home 的 DNS`.
    private static func after(_ value: String, _ words: Substring) -> Substring {
        let chinese = value.unicodeScalars.last.map { (\"\\u{2e80}\"...\"\\u{9fff}\").contains($0) } ?? false
        return chinese && words.hasPrefix(\" 的\") ? words.dropFirst() : words
    }
}
",
    );
    s
}

fn kotlin(families: &[Family]) -> String {
    let mut s = header("//");
    s.push_str(
        r#"// The words of each value and how to fill them: apps/text.toml.
package dev.rivulet.control

object TextTable {
    /** Set the app's resolved language before reading phrases. */
    @Volatile
    var language: String = "zh"
        set(value) {
            field = if (value == "en" || value == "ru") value else "zh"
        }

"#,
    );
    for f in families {
        let name = camel(f.name);
        let _ = writeln!(s, "    /** {} */", f.meaning);
        let _ = writeln!(
            s,
            r#"    val {name}: Map<String, String>
        get() = when (language) {{
            "en" -> En.{name}
            "ru" -> Ru.{name}
            else -> Zh.{name}
        }}
"#
        );
    }
    for (lang, phrase) in LANGUAGES {
        let _ = writeln!(s, "    private object {} {{", capitalized(lang));
        for f in families {
            let _ = writeln!(
                s,
                "        val {}: Map<String, String> = mapOf(",
                camel(f.name)
            );
            for e in &f.entries {
                let _ = writeln!(
                    s,
                    "            {} to {},",
                    quoted(&e.key, true),
                    quoted(phrase(e), true)
                );
            }
            s.push_str("        )\n");
        }
        s.push_str("    }\n\n");
    }
    s.push_str(
        "    /**
     * [phrase] with its `{name}`s filled from [args]; a ` · ` part with a placeholder that has
     * no value is left out.
     */
    fun fill(phrase: String, args: Map<String, String>): String =
        phrase.split(\" · \").mapNotNull { part ->
            val out = StringBuilder()
            var at = 0
            while (true) {
                val open = part.indexOf('{', at)
                if (open < 0) break
                val close = part.indexOf('}', open)
                if (close < 0) break
                val value = args[part.substring(open + 1, close)]
                if (value.isNullOrEmpty()) return@mapNotNull null
                out.append(part, at, open).append(value)
                at = after(value, part, close + 1)
            }
            out.append(part, at, part.length).toString()
        }.joinToString(\" · \")

    /** Where the words of [part] from [at] on begin that follow [value]: `蜂窝的 DNS`, but
     * `Home 的 DNS`. */
    fun after(value: String, part: String, at: Int): Int =
        if (value.lastOrNull() in '\\u2e80'..'\\u9fff' && part.startsWith(\" 的\", at)) at + 1 else at
}
",
    );
    s
}

fn csharp(families: &[Family]) -> String {
    let mut s = header("//");
    s.push_str(
        r#"// The words of each value and how to fill them: apps/text.toml.
using System.Text;

namespace Rivulet.Control;

public static class TextTable
{
    private static volatile string _language = "zh";

    /// <summary>Set the app's resolved language before reading phrases.</summary>
    public static string Language
    {
        get => _language;
        set => _language = value is "en" or "ru" ? value : "zh";
    }

"#,
    );
    for f in families {
        let name = capitalized(&camel(f.name));
        let _ = writeln!(s, "    /// <summary>{}</summary>", f.meaning);
        let _ = writeln!(
            s,
            r#"    public static IReadOnlyDictionary<string, string> {name} => Language switch
    {{
        "en" => En.{name},
        "ru" => Ru.{name},
        _ => Zh.{name},
    }};
"#
        );
    }
    for (lang, phrase) in LANGUAGES {
        let _ = writeln!(s, "    private static class {}\n    {{", capitalized(lang));
        for f in families {
            let _ = writeln!(
                s,
                "        public static readonly IReadOnlyDictionary<string, string> {} = new Dictionary<string, string>\n        {{",
                capitalized(&camel(f.name))
            );
            for e in &f.entries {
                let _ = writeln!(
                    s,
                    "            [{}] = {},",
                    quoted(&e.key, false),
                    quoted(phrase(e), false)
                );
            }
            s.push_str("        };\n");
        }
        s.push_str("    }\n\n");
    }
    s.push_str(
        "    /// <summary>
    /// `phrase` with its `{name}`s filled from `args`; a ` · ` part with a placeholder that
    /// has no value is left out.
    /// </summary>
    public static string Fill(string phrase, IReadOnlyDictionary<string, string> args)
    {
        var parts = new List<string>();
        foreach (string part in phrase.Split(\" · \"))
        {
            var text = new StringBuilder();
            int at = 0;
            bool missing = false;
            while (part.IndexOf('{', at) is >= 0 and var open && part.IndexOf('}', open) is >= 0 and var close)
            {
                missing |= !args.TryGetValue(part[(open + 1)..close], out string? value) || value.Length == 0;
                text.Append(part, at, open - at).Append(value);
                at = After(value, part, close + 1);
            }
            if (!missing) parts.Add(text.Append(part, at, part.Length - at).ToString());
        }
        return string.Join(\" · \", parts);
    }

    /// <summary>
    /// Where the words of `part` from `at` on begin that follow `value`: `蜂窝的 DNS`, but
    /// `Home 的 DNS`.
    /// </summary>
    public static int After(string? value, string part, int at) =>
        value is { Length: > 0 } && value[^1] is >= '\\u2e80' and <= '\\u9fff' && string.CompareOrdinal(part, at, \" 的\", 0, 2) == 0 ? at + 1 : at;
}
",
    );
    s
}

fn typescript(families: &[Family]) -> String {
    let mut s = header("//");
    s.push_str("// The words of each value and how to fill them: apps/text.toml.\n");
    s.push_str("\nexport type TextLanguage = 'zh' | 'en' | 'ru';\ntype Phrases = Readonly<Record<string, string>>;\n");
    for (lang, phrase) in LANGUAGES {
        let _ = writeln!(s, "\nconst {lang} = {{");
        for f in families {
            let _ = writeln!(s, "  {}: {{", camel(f.name));
            for e in &f.entries {
                let _ = writeln!(
                    s,
                    "    {}: {},",
                    quoted(&e.key, false),
                    quoted(phrase(e), false)
                );
            }
            s.push_str("  },\n");
        }
        s.push_str("};\n");
    }
    for f in families {
        let name = camel(f.name);
        let _ = writeln!(
            s,
            "\n/** {} */\nexport let {name}: Phrases = zh.{name};",
            f.meaning
        );
    }
    s.push_str("\n/** Update the live exports. Read phrases after resolving the app language. */\nexport function setLanguage(language: TextLanguage): void {\n  const table = language === 'en' ? en : language === 'ru' ? ru : zh;\n");
    for f in families {
        let name = camel(f.name);
        let _ = writeln!(s, "  {name} = table.{name};");
    }
    s.push_str("}\n");
    s.push_str(
        "
/** `phrase` with its `{name}`s filled from `args`; a ` · ` part with a placeholder that has no value is left out. */
export function fill(phrase: string, args: Readonly<Record<string, string | undefined>>): string {
  return phrase
    .split(' · ')
    .flatMap((part) => {
      let missing = false;
      // `蜂窝的 DNS`, but `Home 的 DNS`.
      const out = part.replace(/\\{(\\w+)\\}( (?=的))?/g, (_, name: string, space?: string) => {
        const value = args[name];
        if (!value) missing = true;
        return (value ?? '') + (/[\\u2e80-\\u9fff]$/.test(value ?? '') ? '' : (space ?? ''));
      });
      return missing ? [] : [out];
    })
    .join(' · ');
}
",
    );
    s
}

/// The `group_name` words as constants: `group_name.pick` is `PICK`.
fn names(families: &[Family]) -> String {
    let mut s = header("//!");
    s.push_str("//! Names of the groups the importer makes.\n\n");
    for e in families.iter().flat_map(|f| &f.entries) {
        if let Some(name) = e.key.strip_prefix("group_name.") {
            let _ = writeln!(s, "pub const {}: &str = {:?};", name.to_uppercase(), e.zh);
        }
    }
    s
}

fn rust(families: &[Family]) -> String {
    let mut s = header("//!");
    s.push_str(
        "//! The words of each value and how to fill them: apps/text.toml.
//!
//! The text table's English phrases, by family and the kernel's value, sorted by value.
#![allow(
    dead_code,
    reason = \"the commands take their words from here as they move to it\"
)]
",
    );
    for f in families {
        let _ = writeln!(s, "\n/// {}", f.meaning);
        let _ = writeln!(
            s,
            "pub const {}: &[(&str, &str)] = &[",
            f.name.to_ascii_uppercase()
        );
        for e in &f.entries {
            // As rustfmt lays a tuple out: on one line while its items take up to 60
            // characters.
            let items = format!("{:?}, {:?}", e.key, e.en);
            if items.chars().count() <= 60 {
                let _ = writeln!(s, "    ({items}),");
            } else {
                let _ = writeln!(
                    s,
                    "    (\n        {:?},\n        {:?},\n    ),",
                    e.key, e.en
                );
            }
        }
        s.push_str("];\n");
    }
    s.push_str(
        "
/// The phrase of `key` in `family`.
pub fn get(family: &[(&str, &'static str)], key: &str) -> Option<&'static str> {
    family
        .binary_search_by(|(k, _)| (*k).cmp(key))
        .ok()
        .map(|i| family[i].1)
}

/// `phrase` with its `{name}`s filled from `args`; a ` · ` part with a placeholder that has no
/// value is left out.
pub fn fill(phrase: &str, args: &[(&str, &str)]) -> String {
    phrase
        .split(\" · \")
        .filter_map(|part| {
            let mut out = String::new();
            let mut rest = part;
            while let Some(open) = rest.find('{') {
                let close = rest[open..].find('}')? + open;
                let name = &rest[open + 1..close];
                let value = args
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| *v)
                    .filter(|v| !v.is_empty())?;
                out.push_str(&rest[..open]);
                out.push_str(value);
                rest = &rest[close + 1..];
            }
            out.push_str(rest);
            Some(out)
        })
        .collect::<Vec<_>>()
        .join(\" · \")
}
",
    );
    s
}
