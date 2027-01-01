//! Rules that can be checked without reading the meaning of documentation.

use regex::Regex;
use rivulet_doccheck::{git_files, markdown_files, repo_root};
use serde_json::Value;
use std::{fs, net::IpAddr, path::Path, sync::LazyLock};

fn markdown_name(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if AGENT_TEXT.iter().any(|(file, _)| path == Path::new(file))
        || FRONT_PAGES.iter().any(|file| path == Path::new(file))
        || name == "README.md"
    {
        return true;
    }
    name.strip_suffix(".md").is_some_and(|slug| {
        slug.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
    })
}

/// Every text written for agents rather than users, and the most bytes it may
/// hold. In a blinded comparison on two real tasks, 1.3 MB of plans, notes and
/// module guides did no better than the first of these alone. Before raising a
/// limit or adding a file, try a type, a lint, a test or a script.
const AGENT_TEXT: [(&str, usize); 2] = [("AGENTS.md", 1200), ("CLAUDE.md", 11)];
/// What the hosting site shows beside the code, under the names it looks for.
const FRONT_PAGES: [&str; 5] = [
    "README.md",
    "README.en.md",
    "README.ru.md",
    "SECURITY.md",
    "CONTRIBUTING.md",
];
/// The specifications of protocols without a public one: the record of the
/// clean-room work.
const SPECS: [&str; 5] = ["mrs", "naive-h2", "reality", "snell", "vision"];

fn has_a_place(path: &Path) -> bool {
    let text = path.to_string_lossy();
    AGENT_TEXT.iter().any(|(file, _)| text == *file)
        || FRONT_PAGES.contains(&text.as_ref())
        || text == "examples/README.md"
        || (text.starts_with("docs/") && !text.starts_with("docs/develop/"))
        || text.starts_with("third_party/")
        || SPECS.iter().any(|s| text == format!("specs/{s}.md"))
}

#[test]
fn agent_text_stays_small() {
    let root = repo_root();
    let mut errors = Vec::new();
    for path in git_files(&root, &[]) {
        let name = path.to_string_lossy();
        let rules = name.ends_with(".mdc") || name.ends_with(".cursorrules");
        if rules || (name.ends_with(".md") && !has_a_place(&path)) {
            errors.push(format!(
                "{name}: make it a type, a lint, a test or a script; what users need goes in docs/"
            ));
        }
    }
    for (file, limit) in AGENT_TEXT {
        let size = fs::metadata(root.join(file)).unwrap().len() as usize;
        if size > limit {
            errors.push(format!("{file}: {size} bytes, at most {limit}"));
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

fn home_pattern() -> Regex {
    Regex::new(r#"(^|[\s`"'=\[(])/(?:Users|home)/[\p{L}\p{N}_][\p{L}\p{N}_.-]*"#).unwrap()
}

#[test]
fn markdown_names_and_account_paths() {
    let root = repo_root();
    let home = home_pattern();
    let mut errors = Vec::new();
    // Vendored upstream docs are retained as received.
    // Our own documentation alongside the two vendor trees still follows the rules.
    let documents = markdown_files(&root).into_iter().chain([
        "third_party/boring-sys/README.md".into(),
        "third_party/quinn-proto/README.md".into(),
    ]);
    for path in documents {
        if !markdown_name(&path) {
            errors.push(format!(
                "{}: use a lowercase hyphenated Markdown filename",
                path.display()
            ));
        }
        for (line, text) in fs::read_to_string(root.join(&path))
            .unwrap()
            .lines()
            .enumerate()
        {
            if home.is_match(text) {
                errors.push(format!(
                    "{}:{}: replace the local account path with ~ or a placeholder",
                    path.display(),
                    line + 1
                ));
            }
        }
    }
    // Also catch a changed extension case on Git filesystems that preserve it.
    for path in git_files(
        &root,
        &[
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            ":(icase)*.md",
        ],
    ) {
        if !path.starts_with("third_party")
            && root.join(&path).is_file()
            && path.extension().is_some_and(|ext| ext != "md")
        {
            errors.push(format!(
                "{}: use the lowercase .md extension",
                path.display()
            ));
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

fn text_files(root: &Path, patterns: &[&str]) -> Vec<(std::path::PathBuf, String)> {
    let mut args = vec!["--cached", "--others", "--exclude-standard", "--"];
    args.extend(patterns);
    git_files(root, &args)
        .into_iter()
        .filter(|p| !p.starts_with("third_party"))
        .filter_map(|p| Some((p.clone(), fs::read_to_string(root.join(&p)).ok()?)))
        .collect()
}

/// Whether a comment is written in Chinese. Quoted interface text in backticks
/// or quotation marks does not count.
fn chinese_comment(line: &str) -> bool {
    let line = line.trim_start();
    if !["//", "/*", "* ", "<!--"]
        .iter()
        .any(|p| line.starts_with(p))
    {
        return false;
    }
    static QUOTED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"`[^`]*`|"[^"]*"|「[^」]*」|“[^”]*”"#).unwrap());
    let prose = QUOTED.replace_all(line, "");
    let han = prose
        .chars()
        .filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c))
        .count();
    han > prose.chars().filter(char::is_ascii_alphabetic).count()
}

#[test]
fn code_comments_are_english() {
    let root = repo_root();
    let mut errors = Vec::new();
    for (path, text) in text_files(
        &root,
        &[
            "*.rs", "*.swift", "*.kt", "*.kts", "*.cs", "*.xaml", "*.ts", "*.svelte",
        ],
    ) {
        // The generated tables carry each family's Chinese description.
        if path.to_string_lossy().contains(".gen.") {
            continue;
        }
        for (line, _) in text
            .lines()
            .enumerate()
            .filter(|(_, text)| chinese_comment(text))
        {
            errors.push(format!("{}:{}", path.display(), line + 1));
        }
    }
    assert!(
        errors.is_empty(),
        "write these comments in English:\n{}",
        errors.join("\n")
    );
    assert!(chinese_comment("    /// 首页的卡片"));
    assert!(!chinese_comment("/// `8 分钟前`, `刚刚`."));
    assert!(!chinese_comment("let label = \"首页\";"));
}

#[test]
fn clients_stay_native_and_small() {
    let root = repo_root();
    let mut errors = Vec::new();
    let panel: Value =
        serde_json::from_str(&fs::read_to_string(root.join("panel/package.json")).unwrap())
            .unwrap();
    for name in panel["dependencies"].as_object().unwrap().keys() {
        if name != "yaml" && !name.starts_with("@codemirror/") && !name.starts_with("@lezer/") {
            errors.push(format!(
                "panel/package.json: the panel ships no component library or framework ({name})"
            ));
        }
    }
    for (path, text) in text_files(&root, &["apps/*Package.swift", "apps/ios/project.yml"]) {
        if text.contains(".package(url") || text.contains("url:") {
            errors.push(format!(
                "{}: the Apple apps take no third-party packages",
                path.display()
            ));
        }
    }
    let package = Regex::new(r#"<PackageReference Include="([^"]+)""#).unwrap();
    for (path, text) in text_files(&root, &["apps/windows/*.csproj"]) {
        for found in package.captures_iter(&text) {
            let own = found[1].starts_with("Microsoft.") || path.ends_with("Tests.csproj");
            if !own {
                errors.push(format!(
                    "{}: the Windows app takes no third-party packages ({})",
                    path.display(),
                    &found[1]
                ));
            }
        }
    }
    let binary_rate = Regex::new(r"\b[KMG](?:iB|bit)/s\b").unwrap();
    for (path, text) in text_files(
        &root,
        &["apps/*.swift", "apps/*.kt", "apps/*.cs", "panel/src/*"],
    ) {
        for (line, _) in text
            .lines()
            .enumerate()
            .filter(|(_, line)| binary_rate.is_match(line))
        {
            errors.push(format!(
                "{}:{}: show rates in decimal bytes (KB/s, MB/s)",
                path.display(),
                line + 1
            ));
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

/// The version written where a build could read the one of the workspace.
fn version_of_its_own(path: &Path, text: &str) -> bool {
    let name = path.file_name().unwrap().to_str().unwrap();
    let pattern = match name {
        "Cargo.toml" => r#"(?m)^version\s*=\s*""#,
        // The first one is the package's; dependencies come after it.
        "package.json" => r#"(?m)^  "version""#,
        _ => {
            r#"(?x)
            CFBundleShortVersionString (\s*</key>\s*<string>|"?\s*[:=]\s*"?) \d
            | \bMARKETING_VERSION"?\s*[:=]\s*"?\d
            | \bversionName\s*(=|\()?\s*"
            | <(Version|VersionPrefix|AssemblyVersion|FileVersion|InformationalVersion)>\s*\d
            | \b(AppVersion|VersionInfoVersion)\s*=\s*\d
            "#
        }
    };
    Regex::new(pattern).unwrap().is_match(text)
}

/// The kernel and the apps have one version, that of the workspace.
#[test]
fn the_version_is_written_once() {
    for (name, own, read) in [
        (
            "Cargo.toml",
            "version = \"0.4.9\"",
            "version.workspace = true",
        ),
        (
            "package.json",
            "{\n  \"version\": \"0.4.9\"\n}",
            "{\n  \"private\": true\n}",
        ),
        (
            "Info.plist",
            "<key>CFBundleShortVersionString</key>\n\t<string>0.4.9</string>",
            "<key>CFBundleVersion</key>\n\t<string>1</string>",
        ),
        (
            "project.yml",
            "CFBundleShortVersionString: \"0.4.9\"",
            "CFBundleShortVersionString: $(MARKETING_VERSION)",
        ),
        (
            "Base.xcconfig",
            "MARKETING_VERSION = 0.4.9",
            "#include \"Version.xcconfig\"",
        ),
        (
            "build.gradle.kts",
            "versionName = \"0.4.9\"",
            "versionName = kernelVersion",
        ),
        (
            "App.csproj",
            "<Version>0.4.9</Version>",
            "<Version>$([System.IO.File]::ReadAllText('Cargo.toml'))</Version>",
        ),
        (
            "Rivulet.iss",
            "AppVersion=0.4.9",
            "AppVersion={#Version}\nMinVersion=10.0.22000",
        ),
    ] {
        assert!(version_of_its_own(Path::new(name), own), "{own}");
        assert!(!version_of_its_own(Path::new(name), read), "{read}");
    }

    let root = repo_root();
    let own: Vec<_> = text_files(
        &root,
        &[
            "*/Cargo.toml",
            "panel/package.json",
            "apps/*.plist",
            "apps/*.yml",
            "apps/*.xcconfig",
            "apps/*.kts",
            "apps/*.csproj",
            "apps/*.props",
            "apps/*.iss",
            "apps/*.sh",
        ],
    )
    .into_iter()
    .filter(|(path, text)| version_of_its_own(path, text))
    .map(|(path, _)| path)
    .collect();
    assert!(
        own.is_empty(),
        "the version is the one in Cargo.toml; read it there (scripts/version.sh): {own:?}"
    );
}

/// One latency has one colour everywhere: the limits the clients draw it with
/// are equal.
#[test]
fn clients_color_latency_alike() {
    let root = repo_root();
    let limits = [
        (
            "panel/src/lib/nodes.ts",
            r"LATENCY_FAST_MS = (\d+)",
            r"LATENCY_SLOW_MS = (\d+)",
        ),
        (
            "apps/macos/Sources/RivuletKit/Logic/Nodes.swift",
            r"fastBelowMs: UInt64 = (\d+)",
            r"slowFromMs: UInt64 = (\d+)",
        ),
        (
            "apps/android/app/src/main/kotlin/dev/rivulet/app/logic/NodeEdit.kt",
            r"FAST_BELOW_MS = (\d+)",
            r"SLOW_FROM_MS = (\d+)",
        ),
        (
            "apps/windows/Core/Logic/Latency.cs",
            r"FastBelowMs = (\d+)",
            r"SlowFromMs = (\d+)",
        ),
    ]
    .map(|(path, fast, slow)| {
        let text = fs::read_to_string(root.join(path)).unwrap();
        [fast, slow].map(|pattern| {
            let found = Regex::new(pattern).unwrap().captures(&text);
            found.unwrap_or_else(|| panic!("{path}: no `{pattern}`"))[1]
                .parse::<u32>()
                .unwrap()
        })
    });
    assert!(
        limits.iter().all(|l| l == &limits[0]),
        "the clients' latency limits differ: {limits:?}"
    );
}

/// Samples taken from a real machine are redacted before they are committed.
#[test]
fn recorded_samples_hold_no_public_address_or_account_path() {
    let root = repo_root();
    let home = home_pattern();
    let address = Regex::new(r"\b\d{1,3}(?:\.\d{1,3}){3}\b").unwrap();
    let mut errors = Vec::new();
    for (path, text) in text_files(
        &root,
        &["apps/fixtures/*.json", "crates/cli/tests/fixtures/*.json"],
    ) {
        for found in address.find_iter(&text) {
            let Ok(ip) = found.as_str().parse::<std::net::Ipv4Addr>() else {
                continue;
            };
            let shared = ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1]);
            let benchmark = ip.octets()[0] == 198 && matches!(ip.octets()[1], 18 | 19);
            let local = ip.is_multicast() || ip.is_broadcast() || ip.is_link_local();
            // `128.0.0.0/1` is one half of the default route.
            let half = found.as_str() == "128.0.0.0";
            if !(example_host(found.as_str()) || shared || benchmark || local || half) {
                errors.push(format!("{}: public address {ip}", path.display()));
            }
        }
        if home.is_match(&text) {
            errors.push(format!("{}: account path", path.display()));
        }
    }
    errors.sort();
    errors.dedup();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn audit_outputs_are_ignored_and_untracked() {
    let root = repo_root();
    let tracked = git_files(&root, &["--cached", "--", "target/agent"]);
    assert!(
        tracked.is_empty(),
        "remove generated files from Git: {tracked:?}"
    );
    let status = std::process::Command::new("git")
        .current_dir(root)
        .args(["check-ignore", "-q", "--", "target/agent/placeholder.log"])
        .status()
        .unwrap();
    assert!(status.success(), "target/agent/ must be ignored");
}

fn example_host(host: &str) -> bool {
    let bare = host.trim_matches(['[', ']']).trim_end_matches('.');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => {
                v4.is_loopback() || v4.is_unspecified() || v4.is_private() || v4.is_documentation()
            }
            IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_unique_local()
                    || v6.segments()[..2] == [0x2001, 0x0db8]
            }
        };
    }
    [
        "example.com",
        "example.net",
        "example.org",
        "localhost",
        "invalid",
        "test",
    ]
    .iter()
    .any(|suffix| bare == *suffix || bare.strip_suffix(suffix).is_some_and(|p| p.ends_with('.')))
}

fn example_issues(value: &Value, path: &str, errors: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                let at = format!("{path}/{key}");
                if let Some(text) = value.as_str() {
                    let valid = match key.as_str() {
                        "server" if path.contains("/dns/rules/") => true,
                        "server" if path.contains("/nodes/") => {
                            let host = text
                                .rsplit_once(':')
                                .filter(|(_, port)| port.parse::<u16>().is_ok())
                                .map_or(text, |(host, _)| host);
                            example_host(host)
                        }
                        "server" | "listen" | "server_name" | "address" => {
                            example_host(text.split_once('/').map_or(text, |(ip, _)| ip))
                        }
                        "url" => url::Url::parse(text).is_ok_and(|url| {
                            url.host_str().is_some_and(example_host)
                                && url.username().is_empty()
                                && url.password().is_none()
                                && url.query().is_none()
                        }),
                        // WireGuard requires 32 bytes; this is base64 for REPLACE_ME_WIREGUARD_PRIVATE_KEY.
                        "private_key" if text == "UkVQTEFDRV9NRV9XSVJFR1VBUkRfUFJJVkFURV9LRVk=" => {
                            true
                        }
                        "password" | "psk" | "auth_key" | "private_key" | "pre_shared_key"
                        | "token" | "uuid" => {
                            text == "REPLACE_ME"
                                || text.starts_with("REPLACE_ME_")
                                || matches!(
                                    text,
                                    "<代理密码>"
                                        | "<上游代理密码>"
                                        | "<局域网代理密码>"
                                        | "<至少 12 位的密钥>"
                                )
                        }
                        "password_hash" => rivulet_config::control::PasswordHash::parse(text)
                            .is_ok_and(|hash| {
                                rivulet_control::verify_password("REPLACE_ME", &hash)
                            }),
                        _ => true,
                    };
                    if !valid {
                        errors.push(format!("{at}: use a placeholder endpoint or credential"));
                    }
                } else if key == "address"
                    && let Some(addresses) = value.as_array()
                {
                    for address in addresses.iter().filter_map(Value::as_str) {
                        if !example_host(address.split_once('/').map_or(address, |(ip, _)| ip)) {
                            errors.push(format!("{at}: use a placeholder network prefix"));
                        }
                    }
                }
                example_issues(value, &at, errors);
            }
        }
        Value::Array(values) => {
            for (i, value) in values.iter().enumerate() {
                example_issues(value, &format!("{path}/{i}"), errors);
            }
        }
        _ => {}
    }
}

#[test]
fn example_configs_use_placeholder_endpoints_and_credentials() {
    let root = repo_root();
    let mut errors = Vec::new();
    let registry = rivulet_cli::registry();
    for path in git_files(
        &root,
        &[
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            "examples/*.jsonc",
        ],
    ) {
        if !root.join(&path).is_file() {
            continue;
        }
        let text = fs::read_to_string(root.join(&path)).unwrap();
        let device_file = path.with_extension("device.json");
        let device = match fs::read_to_string(root.join(&device_file)) {
            Ok(device) => device,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".to_owned(),
            Err(e) => panic!("{}: {e}", device_file.display()),
        };
        let config = rivulet_config::parse_config_with_device(&text, &device, &registry)
            .unwrap_or_else(|error| panic!("{}: {error:?}", path.display()));
        example_issues(config.value(), &path.to_string_lossy(), &mut errors);
        example_issues(config.device(), &device_file.to_string_lossy(), &mut errors);
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn naming_paths_and_example_checks_distinguish_real_values() {
    assert!(markdown_name(Path::new("docs/index.md")));
    assert!(!markdown_name(Path::new("docs/Bad_Name.md")));
    assert!(has_a_place(Path::new("specs/snell.md")) && has_a_place(Path::new("docs/index.md")));
    for path in [
        "agents/notes.md",
        "docs/develop/embed.md",
        "crates/tun/README.md",
    ] {
        assert!(!has_a_place(Path::new(path)), "{path}");
    }
    let home = home_pattern();
    assert!(home.is_match("at `/Users/alice/worktree`"));
    assert!(home.is_match("DIR=/home/alice/src"));
    assert!(!home.is_match("https://example.com/home/alice ~/src /home/<user> /Users/$USER"));
    let mut errors = Vec::new();
    example_issues(
        &serde_json::json!({
            "server": "cdn.example.com",
            "listen": "::1",
            "address": ["10.12.0.1/24"],
            "users": [{"password": "REPLACE_ME"}]
        }),
        "config",
        &mut errors,
    );
    assert!(errors.is_empty(), "{errors:?}");
    example_issues(
        &serde_json::json!({
            "server": "real-service.net",
            "users": [{"password": "a-real-looking-secret"}],
            "url": "https://example.com/config?secret=value"
        }),
        "config",
        &mut errors,
    );
    assert_eq!(errors.len(), 3);
}
