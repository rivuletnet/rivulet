//! Paths of this computer as someone gets them who may only look: they name
//! the user and say how its folders are laid out, which is nobody else's
//! business.
use serde_json::Value;
use std::borrow::Cow;

/// The file `path` names, without where it is.
pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// What a rule matches programs by, which it has to say in full.
const WHOLE: &str = "process_path";

/// Writes the folder of a user as `~` wherever `value` quotes a path in it,
/// such as in an error.
pub(crate) fn hide_homes(value: &mut Value) {
    match value {
        Value::String(text) => {
            if let Cow::Owned(shown) = hide_homes_in(text) {
                *text = shown;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(hide_homes),
        Value::Object(map) => {
            for (_, value) in map.iter_mut().filter(|(key, _)| *key != WHOLE) {
                hide_homes(value);
            }
        }
        _ => {}
    }
}

/// [`hide_homes`] for one text.
pub(crate) fn hide_homes_in(text: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut kept = 0;
    let mut from = 0;
    while let Some((start, name)) = next_home(text, from) {
        let end = name + user(&text[name..]);
        if end > name {
            out.push_str(&text[kept..start]);
            out.push('~');
            kept = end;
        }
        from = end;
    }
    if kept == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[kept..]);
    Cow::Owned(out)
}

/// Where the next folder of a user starts, and the name in it.
fn next_home(text: &str, from: usize) -> Option<(usize, usize)> {
    let begins = |at: usize| {
        let before = text[..at].chars().next_back();
        before.is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '/' | '\\' | '.' | '_' | '-')))
    };
    let unix = ["/Users/", "/home/"].into_iter().filter_map(|parent| {
        let mut found = text[from..].match_indices(parent);
        let at = found.find_map(|(at, _)| Some(from + at).filter(|at| begins(*at)))?;
        Some((at, at + parent.len()))
    });
    // Within JSON quoted as text every separator is two.
    let windows = ["\\\\Users\\\\", "\\Users\\"]
        .into_iter()
        .filter_map(|parent| {
            let mut found = text[from..].match_indices(parent);
            found.find_map(|(at, _)| {
                let at = from + at;
                let drive = text[..at].strip_suffix(':')?;
                let letter = drive
                    .chars()
                    .next_back()
                    .filter(char::is_ascii_alphabetic)?;
                let start = drive.len() - letter.len_utf8();
                begins(start).then_some((start, at + parent.len()))
            })
        });
    unix.chain(windows).min()
}

/// How long the user's name at the start of `text` is: it ends with the
/// folder, or where the path does.
fn user(text: &str) -> usize {
    let end = text.find(['/', '\\', '\'', '"', '`', ':', '\n']);
    let name = &text[..end.unwrap_or(text.len())];
    match end {
        Some(at) if matches!(text.as_bytes()[at], b'/' | b'\\') => at,
        _ => name.find(char::is_whitespace).unwrap_or(name.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_users_folder_is_a_tilde() {
        for (text, shown) in [
            ("/Users/alice/Library/a.jsonc", "~/Library/a.jsonc"),
            ("cannot read /home/bob/a: denied", "cannot read ~/a: denied"),
            ("'/Users/alice' is gone", "'~' is gone"),
            ("no /home/bob here", "no ~ here"),
            (r"C:\Users\Alice B\a.json: gone", r"~\a.json: gone"),
            (r#"{"at":"D:\\Users\\al\\a"}"#, r#"{"at":"~\\a"}"#),
            ("/Users/a/x and /home/b/y", "~/x and ~/y"),
            // Not a folder of a user, though it looks like one.
            (
                "https://example.com/home/news/1",
                "https://example.com/home/news/1",
            ),
            ("/var/lib/rivulet/state", "/var/lib/rivulet/state"),
            ("/srv/home/bob/a", "/srv/home/bob/a"),
            ("/Users/", "/Users/"),
        ] {
            assert_eq!(hide_homes_in(text), shown);
        }
    }

    #[test]
    fn what_a_rule_matches_by_stays() {
        let mut value = json!({
            "error": ["/Users/alice/a"],
            "process_path": "/Users/alice/Applications/A.app",
        });
        hide_homes(&mut value);
        let shown = json!({"error": ["~/a"], "process_path": "/Users/alice/Applications/A.app"});
        assert_eq!(value, shown);
    }

    #[test]
    fn a_file_is_its_name() {
        assert_eq!(file_name("/Users/alice/work.jsonc"), "work.jsonc");
        assert_eq!(file_name(r"C:\Users\alice\work.jsonc"), "work.jsonc");
        assert_eq!(file_name("work.jsonc"), "work.jsonc");
    }
}
