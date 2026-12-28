//! Mechanical documentation checks. The checks themselves are the integration
//! tests in `tests/`; this library holds the small Markdown helpers they share.
#![forbid(unsafe_code)]

pub mod colors;
pub mod text;

use std::path::{Path, PathBuf};
use std::process::Command;

/// The repository root (two levels above this crate). Read when run, not
/// when built: a compile cache shared by checkouts may hand this crate over
/// as built in another one.
pub fn repo_root() -> PathBuf {
    Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
        .ancestors()
        .nth(2)
        .expect("tools/doccheck sits two levels below the repository root")
        .to_path_buf()
}

/// Markdown files that are committed or about to be (tracked plus untracked,
/// not ignored), excluding vendored sources, relative to the repository root.
pub fn markdown_files(root: &Path) -> Vec<PathBuf> {
    git_files(
        root,
        &["--cached", "--others", "--exclude-standard", "--", "*.md"],
    )
    .into_iter()
    .filter(|p| !p.starts_with("target") && !p.starts_with("third_party"))
    // A tracked file deleted in the working tree is no longer a document.
    .filter(|p| root.join(p).is_file())
    .collect()
}

/// List Git paths matching the supplied `ls-files` arguments.
pub fn git_files(root: &Path, args: &[&str]) -> Vec<PathBuf> {
    let output = Command::new("git")
        .current_dir(root)
        .args(["ls-files", "-z"])
        .args(args)
        .output()
        .expect("doccheck needs git on PATH");
    assert!(
        output.status.success(),
        "`git ls-files` failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut files: Vec<PathBuf> = output
        .stdout
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| PathBuf::from(String::from_utf8_lossy(s).into_owned()))
        .collect();
    files.sort();
    files.dedup();
    files
}

/// A link found in a Markdown document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// 1-based line number.
    pub line: usize,
    /// The link destination as written, without angle brackets or title.
    pub target: String,
}

/// Inline links `[text](target)`, image links and reference definitions
/// `[label]: target`, outside fenced code blocks and inline code spans.
pub fn links(markdown: &str) -> Vec<Link> {
    let mut out = Vec::new();
    let mut fence: Option<&str> = None;
    for (index, raw) in markdown.lines().enumerate() {
        let line = index + 1;
        let trimmed = raw.trim_start();
        if let Some(marker) = fence {
            if trimmed.starts_with(marker) {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            fence = Some("```");
            continue;
        }
        if trimmed.starts_with("~~~") {
            fence = Some("~~~");
            continue;
        }
        let text = strip_code_spans(raw);
        if let Some(target) = reference_definition(&text) {
            out.push(Link { line, target });
            continue;
        }
        let mut rest = text.as_str();
        while let Some(pos) = rest.find("](") {
            let after = &rest[pos + 2..];
            match destination(after) {
                Some((target, used)) => {
                    out.push(Link { line, target });
                    rest = &after[used..];
                }
                None => rest = after,
            }
        }
    }
    out
}

/// Replaces inline code spans with spaces so their contents are not parsed.
fn strip_code_spans(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if c != '`' {
            out.push(c);
            continue;
        }
        let mut ticks = 1;
        while chars.peek().is_some_and(|&(_, c)| c == '`') {
            chars.next();
            ticks += 1;
        }
        let open = start + ticks;
        let marker = "`".repeat(ticks);
        match line[open..].find(&marker) {
            Some(rel) => {
                let close = open + rel + ticks;
                out.extend(std::iter::repeat_n(' ', close - start));
                while chars.peek().is_some_and(|&(i, _)| i < close) {
                    chars.next();
                }
            }
            None => out.push_str(&marker),
        }
    }
    out
}

/// Parses `[label]: target` at the start of a line.
fn reference_definition(line: &str) -> Option<String> {
    let line = line.trim_start();
    let rest = line.strip_prefix('[')?;
    let close = rest.find("]:")?;
    if rest[..close].contains('[') || rest[..close].is_empty() {
        return None;
    }
    let target = rest[close + 2..].split_whitespace().next()?;
    Some(
        target
            .trim_start_matches('<')
            .trim_end_matches('>')
            .to_owned(),
    )
}

/// Parses a link destination right after `](`; returns it and the bytes used.
fn destination(after: &str) -> Option<(String, usize)> {
    if let Some(inner) = after.strip_prefix('<') {
        let end = inner.find('>')?;
        return Some((inner[..end].to_owned(), end + 2));
    }
    let mut depth = 0usize;
    for (i, c) in after.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => {
                let target = after[..i].split_whitespace().next().unwrap_or("");
                return Some((target.to_owned(), i + 1));
            }
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// Whether a link destination points into this repository by relative path.
pub fn is_relative(target: &str) -> bool {
    !(target.is_empty()
        || target.starts_with('#')
        || target.starts_with("//")
        || target.contains("://")
        || target.starts_with("mailto:"))
}

/// The path part of a relative link: no `#anchor` or `?query`, percent-decoded spaces.
pub fn link_path(target: &str) -> String {
    let end = target.find(['#', '?']).unwrap_or(target.len());
    target[..end].replace("%20", " ")
}

/// Resolves a relative link written in `doc` (repository-relative) to a
/// repository-relative path, normalising `.` and `..`. Returns `None` when the
/// link climbs above the repository root.
pub fn resolve(doc: &Path, target: &str) -> Option<PathBuf> {
    let path = link_path(target);
    let base = if let Some(abs) = path.strip_prefix('/') {
        return normalise(Path::new(abs));
    } else {
        doc.parent().unwrap_or(Path::new("")).join(&path)
    };
    normalise(&base)
}

fn normalise(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            std::path::Component::Normal(p) => out.push(p),
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_inline_and_reference_links_outside_code() {
        let md = "see [a](x.md) and [b](<y z.md> \"t\") `[c](no.md)`\n\
                  ```\n[d](no.md)\n```\n[e]: ref.md\n![img](pic.png#frag)\n";
        let targets: Vec<_> = links(md).into_iter().map(|l| (l.line, l.target)).collect();
        assert_eq!(
            targets,
            [
                (1, "x.md".into()),
                (1, "y z.md".into()),
                (5, "ref.md".into()),
                (6, "pic.png#frag".into())
            ]
        );
    }

    #[test]
    fn resolves_relative_paths() {
        let doc = Path::new("docs/index.md");
        assert_eq!(resolve(doc, "../AGENTS.md#x"), Some("AGENTS.md".into()));
        assert_eq!(resolve(doc, "guide/a.md"), Some("docs/guide/a.md".into()));
        assert_eq!(resolve(doc, "../../x"), None);
        assert!(!is_relative("https://example.com"));
        assert!(!is_relative("#anchor"));
    }
}
