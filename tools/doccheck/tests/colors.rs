//! Colors are defined once, in the color table (`apps/colors.toml`): the generated files match
//! it, and no view, screen or style writes a color of its own.

use regex::Regex;
use rivulet_doccheck::colors::{self, Client, Color, Rgba};
use rivulet_doccheck::{git_files, repo_root};
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

#[test]
fn generated_files_match_the_color_table() {
    let root = repo_root();
    let table = colors::load(&root).unwrap_or_else(|e| panic!("{e}"));
    let html =
        fs::read_to_string(root.join(colors::PANEL_HTML)).expect("read the panel's index.html");
    let generated = colors::render(&table, &html).unwrap_or_else(|e| panic!("{e}"));
    let stale: Vec<&str> = generated
        .iter()
        .filter(|(path, text)| {
            fs::read_to_string(root.join(path)).ok().as_deref() != Some(text.as_str())
        })
        .map(|(path, _)| *path)
        .collect();
    assert!(
        stale.is_empty(),
        "out of date with {}: {}\nregenerate them with `{}`",
        colors::TABLE,
        stale.join(", "),
        colors::COMMAND
    );
}

/// Which literals a file can hold, by language.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Language {
    Swift,
    Kotlin,
    AndroidXml,
    CSharp,
    Xaml,
    /// `.css`, `.svelte`, `.html`: CSS colors anywhere, named colors in declarations.
    Css,
    /// `.ts`: CSS colors in strings.
    Script,
}

/// The sources that draw: app and extension code, Android resources, the panel. Tests,
/// generated files and tooling outside them are not views.
fn language(path: &str) -> Option<Language> {
    let generated = [
        colors::SWIFT,
        colors::SWIFT_WASH,
        colors::KOTLIN,
        colors::ANDROID_LIGHT,
        colors::ANDROID_DARK,
        colors::CSHARP,
        colors::XAML,
        colors::CSS,
    ];
    if generated.contains(&path)
        || path.contains("/src/test/")
        || path.contains("/src/androidTest/")
    {
        return None;
    }
    if path.starts_with("apps/macos/Sources/")
        || (path.starts_with("apps/ios/") && !path.starts_with("apps/ios/UITests/"))
    {
        return path.ends_with(".swift").then_some(Language::Swift);
    }
    if path.starts_with("apps/android/") && path.contains("/src/main/") {
        if path.ends_with(".kt") {
            return Some(Language::Kotlin);
        }
        if path.contains("/res/") && path.ends_with(".xml") {
            return Some(Language::AndroidXml);
        }
        return None;
    }
    if path.starts_with("apps/windows/App/") {
        return match path.rsplit('.').next() {
            Some("cs") => Some(Language::CSharp),
            Some("xaml") => Some(Language::Xaml),
            _ => None,
        };
    }
    if path == colors::PANEL_HTML {
        return Some(Language::Css);
    }
    if path.starts_with("panel/src/") && !path.ends_with(".test.ts") && !path.ends_with(".gen.ts") {
        if path.ends_with(".css") || path.ends_with(".svelte") {
            return Some(Language::Css);
        }
        if path.ends_with(".ts") {
            return Some(Language::Script);
        }
    }
    None
}

const HUES: &str =
    "red|orange|yellow|green|mint|teal|cyan|blue|indigo|purple|pink|brown|gray|grey|black|white";

static SWIFT: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\brgb\(0x[0-9a-fA-F]+".to_owned(),
        r"\b(Color|NSColor|UIColor|CGColor)\((red|white|hue|srgbRed|displayP3Red|calibratedRed|deviceRed|calibratedWhite|deviceWhite|genericGrayGamma2_2Gray)\s*:".to_owned(),
        r"\bset(Fill|Stroke)Color\((red|gray)\s*:".to_owned(),
        r"#colorLiteral".to_owned(),
        r"\.system(Red|Orange|Yellow|Green|Mint|Teal|Cyan|Blue|Indigo|Purple|Pink|Brown|Gray)\b".to_owned(),
        format!(r"\b(Color|NSColor|UIColor)\.({HUES})\b"),
    ]
    .iter()
    .map(|p| Regex::new(p).expect("valid pattern"))
    .collect()
});

/// `.red` as a value: a leading dot that is not a member of something before it.
static SWIFT_BARE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"\.({HUES})\b")).expect("valid pattern"));

static KOTLIN: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\bColor\(\s*(0x[0-9a-fA-F_]+|[0-9]|(red|green|blue|alpha)\s*=)",
        r"\bColor\.(Red|Green|Blue|Yellow|Cyan|Magenta|Black|White|Gray|LightGray|DarkGray)\b",
        r"\bandroid\.graphics\.Color\b",
        r"\bColor\.(parseColor|rgb|argb|valueOf)\(",
        r##""#[0-9a-fA-F]{6,8}""##,
    ]
    .iter()
    .map(|p| Regex::new(p).expect("valid pattern"))
    .collect()
});

static CSHARP: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\bColor\.FromArgb\(\s*(0x|[0-9])",
        r"\bnew Tint\(",
        // `Colors.Transparent` is no color.
        r"\bColors\.([A-SU-Z][A-Za-z]+|Tan|Teal|Thistle|Tomato|Turquoise)\b",
        r##""#[0-9a-fA-F]{6,8}""##,
    ]
    .iter()
    .map(|p| Regex::new(p).expect("valid pattern"))
    .collect()
});

static HEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"#[0-9a-fA-F]{3,8}\b").expect("valid pattern"));
static CSS_FUNCTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(rgba?|hsla?|hwb|lab|lch|oklab|oklch)\(").expect("valid pattern")
});
static CSS_NAMED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"\b({HUES}|silver|navy|maroon|olive|lime|aqua|fuchsia)\b"
    ))
    .expect("valid pattern")
});

/// The color literals on one line of a file, as written.
fn literals(language: Language, line: &str) -> Vec<String> {
    let code = match language {
        Language::Swift | Language::Kotlin | Language::CSharp | Language::Script => {
            line.split("//").next().unwrap_or("")
        }
        _ => line,
    };
    let trimmed = code.trim_start();
    if trimmed.starts_with("/*")
        || trimmed.starts_with('*')
        || trimmed.starts_with("<!--")
        || trimmed.starts_with("//")
    {
        return Vec::new();
    }
    let mut found: Vec<String> = Vec::new();
    match language {
        Language::Swift => {
            for re in SWIFT.iter() {
                found.extend(re.find_iter(code).map(|m| m.as_str().to_owned()));
            }
            for m in SWIFT_BARE.find_iter(code) {
                let before = code[..m.start()].chars().next_back();
                if !before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == ')' || c == ']')
                {
                    found.push(m.as_str().to_owned());
                }
            }
        }
        Language::Kotlin => {
            for re in KOTLIN.iter() {
                found.extend(re.find_iter(code).map(|m| m.as_str().to_owned()));
            }
        }
        Language::CSharp => {
            for re in CSHARP.iter() {
                found.extend(re.find_iter(code).map(|m| m.as_str().to_owned()));
            }
        }
        Language::AndroidXml | Language::Xaml => {
            found.extend(HEX.find_iter(code).map(|m| m.as_str().to_owned()));
        }
        Language::Css | Language::Script => {
            found.extend(HEX.find_iter(code).map(|m| m.as_str().to_owned()));
            found.extend(CSS_FUNCTION.find_iter(code).map(|m| m.as_str().to_owned()));
            // A named color in a declaration's value; `white-space` is a property.
            if language == Language::Css
                && let Some((_, value)) = code.split_once(':')
            {
                for m in CSS_NAMED.find_iter(value) {
                    let next = value[m.end()..].chars().next();
                    let prev = value[..m.start()].chars().next_back();
                    if next != Some('-') && prev != Some('-') {
                        found.push(m.as_str().to_owned());
                    }
                }
            }
        }
    }
    found
}

/// What to write instead: the table's colors with this value, or a color of that meaning.
fn suggestion(literal: &str, table: &[Color]) -> String {
    static RUN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[0-9a-fA-F]{6,8}").expect("valid pattern"));
    let hex = RUN
        .find(literal)
        .map(|m| m.as_str()[m.as_str().len() - 6..].to_ascii_lowercase())
        .unwrap_or_default();
    let same = |v: Rgba| v.alpha == 1.0 && format!("{:06x}", v.rgb) == hex;
    let named: Vec<&str> = table
        .iter()
        .filter(|c| !hex.is_empty() && (same(c.light) || same(c.dark)))
        .map(|c| c.name.as_str())
        .collect();
    if !named.is_empty() {
        return format!("`{}`", named.join("` or `"));
    }
    let word = literal.trim_start_matches(['.', '#']).to_ascii_lowercase();
    let word = word
        .trim_start_matches("system")
        .trim_start_matches("color.");
    let by_meaning = [
        ("red", "`danger`"),
        ("orange", "`reject`"),
        ("yellow", "`temporary`"),
        ("green", "`ok`"),
        ("blue", "`accent`"),
        ("white", "`onAccent`"),
        ("black", "`shadow` or `templateInk`"),
        ("gray", "`t3` or `t4`"),
        ("grey", "`t3` or `t4`"),
    ];
    by_meaning
        .iter()
        .find(|(hue, _)| word.contains(hue))
        .map(|(_, name)| format!("the color for its meaning, e.g. {name}"))
        .unwrap_or_else(|| "a color from the table, or add one".to_owned())
}

fn scan(root: &Path, table: &[Color]) -> Vec<String> {
    let mut errors = Vec::new();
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
        let Ok(text) = fs::read_to_string(root.join(&path)) else {
            continue;
        };
        for (i, line) in text.lines().enumerate() {
            // The generator writes these, and the test above checks them.
            if path == colors::PANEL_HTML && line.contains("name=\"theme-color\"") {
                continue;
            }
            for literal in literals(language, line) {
                errors.push(format!(
                    "{path}:{}: color literal `{literal}`; use {} ({}, apps/colors.toml)",
                    i + 1,
                    suggestion(&literal, table),
                    colors::TABLE
                ));
            }
        }
    }
    errors
}

#[test]
fn no_color_is_written_outside_the_table() {
    let root = repo_root();
    let table = colors::load(&root).unwrap_or_else(|e| panic!("{e}"));
    let errors = scan(&root, &table);
    assert!(
        errors.is_empty(),
        "colors come from the color table only:\n{}",
        errors.join("\n")
    );
}

#[test]
fn the_scan_catches_literals_and_passes_names() {
    let caught = [
        (Language::Kotlin, "    val ink = Color(0xFF123456)"),
        (Language::Kotlin, "tint = Color.White"),
        (Language::Kotlin, "Color(red = 1f, green = 0f, blue = 0f)"),
        (
            Language::Swift,
            "        Text(message).foregroundStyle(.red)",
        ),
        (Language::Swift, "            .tint(.orange)"),
        (Language::Swift, "        case .running: .green"),
        (
            Language::Swift,
            "let c = NSColor(srgbRed: 0.1, green: 0.2, blue: 0.3, alpha: 1)",
        ),
        (Language::Swift, "    paint(pattern, .systemOrange)"),
        (Language::Swift, "Color(white: 0.17)"),
        (
            Language::CSharp,
            "var ink = Color.FromArgb(255, 18, 52, 86);",
        ),
        (
            Language::CSharp,
            "Foreground = new SolidColorBrush(Colors.White);",
        ),
        (Language::Xaml, r##"<TextBlock Foreground="#ff123456" />"##),
        (Language::Css, "    background: #fff;"),
        (
            Language::Css,
            "    color: color-mix(in srgb, var(--accent) 88%, white);",
        ),
        (Language::Css, "  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.3);"),
        (Language::Script, "  const ink = '#123456';"),
        (
            Language::AndroidXml,
            r##"        android:strokeColor="#FFFFFF" />"##,
        ),
    ];
    for (language, line) in caught {
        assert!(
            !literals(language, line).is_empty(),
            "{language:?} missed: {line}"
        );
    }
    let passed = [
        (Language::Kotlin, "Text(title, color = Data.colors.danger)"),
        (
            Language::Kotlin,
            "background(if (first) Color.Transparent else colors.line)",
        ),
        (Language::Kotlin, "val r = color.red * alpha"),
        (Language::CSharp, "Foreground = Theme.Danger.Brush;"),
        (Language::CSharp, "Background = new(Colors.Transparent);"),
        (
            Language::Xaml,
            r#"<TextBlock Foreground="{ThemeResource T2Brush}" />"#,
        ),
        (
            Language::Swift,
            "Text(reason).foregroundStyle(Theme.danger)",
        ),
        (
            Language::Swift,
            ".shadow(color: Theme.shadow.opacity(0.1), radius: 4)",
        ),
        (
            Language::Swift,
            ".foregroundStyle(.secondary).tint(.primary).background(.clear)",
        ),
        (Language::Swift, "let r = actual.red"),
        (Language::Css, "    white-space: nowrap;"),
        (Language::Css, "    background: var(--on-accent);"),
        (Language::Css, "  {#each items as item}"),
        (
            Language::Css,
            "  // Direct in green, a rejection in red: one comment line.",
        ),
        (
            Language::AndroidXml,
            r#"android:strokeColor="@color/on_accent""#,
        ),
    ];
    for (language, line) in passed {
        assert_eq!(
            literals(language, line),
            Vec::<String>::new(),
            "{language:?}: {line}"
        );
    }
}

#[test]
fn suggestions_name_the_table_color() {
    let table = colors::load(&repo_root()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(suggestion("Color(0xFF2367B7", &table), "`downText`");
    assert_eq!(
        suggestion("Color(0xFF123456", &table),
        "a color from the table, or add one"
    );
    assert_eq!(suggestion("#2367b7", &table), "`downText`");
    assert!(suggestion(".red", &table).contains("`danger`"));
    assert!(table.iter().any(|c| c.on(Client::Panel)));
}
