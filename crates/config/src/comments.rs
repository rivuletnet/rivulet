//! Comments as text: their words without the marks, and which of them are a
//! part of the configuration that is commented out.
use crate::source;
use serde_json::Value;

/// Whether some of the lines of `text` would read as a rule that is
/// commented out.
pub(crate) fn holds_json(text: &str) -> bool {
    commented_out(&split(text), false).contains(&true)
}

/// Which of these comments, each given by its lines, are part of an item
/// that is commented out; `within` an item, also of its fields and values.
pub(crate) fn commented_out(comments: &[impl AsRef<str>], within: bool) -> Vec<bool> {
    /// The longest item looked for; it keeps the search short in a file
    /// with nothing but comments.
    const LINES: usize = 200;
    let reads = |text: &str, open: char, close: char| {
        source::parse(&format!("{open}{text}{close}")).is_ok_and(|doc| match &doc.value {
            Value::Array(items) => {
                let fits = |v: &Value| v.is_object() || within && v.is_string();
                !items.is_empty() && items.iter().all(fits)
            }
            Value::Object(fields) => !fields.is_empty(),
            _ => false,
        })
    };
    let mut out = vec![false; comments.len()];
    let mut start = 0;
    while start < comments.len() {
        let first = comments[start].as_ref().trim_start();
        let mut end = None;
        if first.starts_with('{') || within && first.starts_with('"') {
            let mut joined = String::new();
            for (i, comment) in comments.iter().enumerate().skip(start).take(LINES) {
                joined.push_str(comment.as_ref());
                joined.push('\n');
                if !within && !comment.as_ref().contains('}') {
                    continue;
                }
                if reads(&joined, '[', ']') || within && reads(&joined, '{', '}') {
                    end = Some(i + 1);
                    break;
                }
            }
        }
        match end {
            Some(end) => {
                out[start..end].fill(true);
                start = end;
            }
            None => start += 1,
        }
    }
    out
}

/// The lines of a comment without its marks.
pub(crate) fn words(raw: &str) -> Vec<String> {
    if let Some(line) = raw.strip_prefix("//") {
        return vec![line.strip_prefix(' ').unwrap_or(line).trim_end().to_owned()];
    }
    let inner = raw.strip_prefix("/*").unwrap_or(raw);
    let inner = inner.strip_suffix("*/").unwrap_or(inner);
    tidy(
        split(inner)
            .iter()
            .map(|line| line.trim().trim_start_matches('*').trim().to_owned())
            .collect(),
    )
}

/// Without blank lines at either end.
pub(crate) fn tidy(mut lines: Vec<String>) -> Vec<String> {
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    let first = lines.iter().position(|line| !line.trim().is_empty());
    lines.drain(..first.unwrap_or(0));
    lines
}

pub(crate) fn split(text: &str) -> Vec<String> {
    text.replace("\r\n", "\n")
        .split(['\n', '\r'])
        .map(|line| line.trim_end().to_owned())
        .collect()
}

/// `line` as a comment that ends its line.
pub(crate) fn mark(line: &str) -> String {
    format!("// {line}").trim_end().to_owned()
}

/// `lines` as one comment that can stand within a line; further lines begin
/// with `next`.
pub(crate) fn block(lines: &[String], next: &str) -> String {
    format!("/* {} */", lines.join(next).replace("*/", "* /"))
}

/// `lines` written the way the comment `raw` between marks is, if they can
/// be: with its marks on lines of their own and what each line begins with.
/// It is on a line that begins with `indent`.
pub(crate) fn like(raw: &str, lines: &[String], newline: &str, indent: &str) -> Option<String> {
    if lines.is_empty() {
        return None;
    }
    let written: Vec<&str> = raw.lines().collect();
    let (first, last) = (*written.first()?, *written.last()?);
    let bare = |line: &str| line.trim().trim_matches(['/', '*']).is_empty();
    let begins = |line: &str| line.len() - line.trim_start_matches([' ', '\t', '*']).len();
    let next = match written.get(1) {
        Some(line) if !bare(line) => line[..begins(line)].to_owned(),
        Some(line) => format!("{}* ", &line[..line.len() - line.trim_start().len()]),
        None => format!("{indent}   "),
    };
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        out += &match i {
            0 if written.len() > 1 && bare(first) => format!("{first}{newline}{next}{line}"),
            0 => format!("/* {line}"),
            _ => format!("{newline}{next}{line}"),
        };
        out.truncate(out.trim_end().len());
    }
    out += &if written.len() > 1 && bare(last) {
        format!("{newline}{last}")
    } else {
        " */".to_owned()
    };
    (words(&out) == lines).then_some(out)
}
