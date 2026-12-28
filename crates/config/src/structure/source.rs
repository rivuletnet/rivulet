//! Move source fragments between sections without serializing their JSON values.
#[path = "prerelease.rs"]
pub mod prerelease;
use crate::import::{Item, Report, Status};
use jsonc_parser::cst::{CstNode, CstObjectProp};
use serde_json::Value;

fn text(nodes: &[CstNode]) -> String {
    nodes.iter().map(ToString::to_string).collect()
}

fn comments(nodes: &[CstNode], out: &mut Vec<String>) {
    for node in nodes {
        if node.is_comment() {
            out.push(node.to_string());
        } else {
            comments(&node.children(), out);
        }
    }
}

/// Each entry owns the comments above it and the comments ending its line.
/// The final trivia before the closing delimiter belongs to the container.
struct Entry {
    leading: Vec<CstNode>,
    node: CstNode,
    before_comma: Vec<CstNode>,
    trailing: Vec<CstNode>,
}

impl Entry {
    fn piece(&self, body: String) -> Piece {
        Piece {
            before: text(&self.leading),
            body,
            before_comma: text(&self.before_comma),
            after: text(&self.trailing),
            ends_line: self
                .trailing
                .iter()
                .rev()
                .find(|n| !n.is_whitespace())
                .and_then(CstNode::as_comment)
                .is_some_and(|c| c.is_line_comment()),
        }
    }

    fn comments(&self) -> Vec<String> {
        let mut out = Vec::new();
        comments(&self.leading, &mut out);
        comments(std::slice::from_ref(&self.node), &mut out);
        comments(&self.before_comma, &mut out);
        comments(&self.trailing, &mut out);
        out
    }
}

#[derive(Default)]
struct Piece {
    before: String,
    body: String,
    before_comma: String,
    after: String,
    ends_line: bool,
}

struct List {
    entries: Vec<Entry>,
    end: Vec<CstNode>,
    trailing_comma: bool,
}

impl List {
    fn read(container: &CstNode) -> Self {
        let children = container.children();
        let inner = &children[1..children.len() - 1];
        let mut entries = Vec::new();
        let mut start = 0;
        let mut trailing_comma = false;
        for (index, node) in inner.iter().enumerate() {
            if node.is_trivia() || node.is_token() {
                continue;
            }
            let leading = inner[start..index].to_vec();
            let rest = &inner[index + 1..];
            let gap = &rest[..rest
                .iter()
                .position(|n| !n.is_trivia() && !n.is_comma())
                .unwrap_or(rest.len())];
            let comma = gap.iter().position(CstNode::is_comma);
            trailing_comma = comma.is_some();
            let before_comma = comma.map_or_else(Vec::new, |c| gap[..c].to_vec());
            let offset = comma.map_or(0, |c| c + 1);
            let following = &gap[offset..];
            let newline = following.iter().position(CstNode::is_newline);
            let line = &following[..newline.unwrap_or(following.len())];
            // A block comment between a comma and the next value on the same
            // line introduces that value. A comment ending a line stays behind.
            let owned = if line.iter().any(CstNode::is_comment)
                && (newline.is_some() || gap.len() == rest.len())
            {
                line.len()
            } else {
                0
            };
            let trailing = following[..owned].to_vec();
            start = index + 1 + offset + owned;
            entries.push(Entry {
                leading,
                node: node.clone(),
                before_comma,
                trailing,
            });
        }
        Self {
            entries,
            end: inner[start..].to_vec(),
            trailing_comma,
        }
    }

    fn render(&self, open: char, pieces: Vec<Piece>, end: &str, close: char) -> String {
        let count = pieces.len();
        let mut out = open.to_string();
        let mut after_line_comment = false;
        for (i, piece) in pieces.into_iter().enumerate() {
            if after_line_comment && !piece.before.starts_with(['\r', '\n']) {
                out.push('\n');
            }
            out.push_str(&piece.before);
            out.push_str(&piece.body);
            out.push_str(&piece.before_comma);
            if i + 1 < count || self.trailing_comma {
                out.push(',');
            }
            out.push_str(&piece.after);
            after_line_comment = piece.ends_line;
        }
        if after_line_comment && !end.starts_with(['\r', '\n']) {
            out.push('\n');
        }
        out.push_str(end);
        out.push(close);
        out
    }
}

fn property(prop: &CstObjectProp, key: &str, body: &str) -> String {
    let name = prop.name().expect("validated property");
    let value = prop.value().expect("validated value");
    let mut out = String::new();
    for node in prop.children() {
        if node.child_index() == value.child_index() {
            out.push_str(body);
        } else if node.child_index() == name.child_index()
            && prop.decoded_name().as_deref() != Some(key)
        {
            out.push_str(&Value::String(key.to_owned()).to_string());
        } else {
            out.push_str(&node.to_string());
        }
    }
    out
}

// Put only comment tokens into reports. Values (including keys and passwords)
// never become report text, even when comments and credentials share a line.
fn device_comments(report: &mut Report, path: &str, entry: &Entry) {
    fn record(report: &mut Report, path: &str, trivia: &[CstNode]) {
        for note in trivia.iter().filter(|n| n.is_comment()) {
            report.items.push(Item {
                kind: super::DEVICE_COMMENT.into(),
                location: path.into(),
                name: None,
                status: Status::Rewritten,
                reason: note.to_string(),
                details: None,
            });
        }
    }
    record(report, path, &entry.leading);
    let value = if let Some(prop) = entry.node.as_object_prop() {
        let value = prop.value().unwrap();
        record(report, path, &prop.children()[..value.child_index()]);
        value
    } else {
        entry.node.clone()
    };
    if value.as_object().is_some() || value.as_array().is_some() {
        let list = List::read(&value);
        for (i, item) in list.entries.iter().enumerate() {
            let key = item
                .node
                .as_object_prop()
                .and_then(|p| p.decoded_name())
                .unwrap_or_else(|| i.to_string());
            device_comments(report, &pointer(path, &key), item);
        }
        record(report, path, &list.end);
    }
    record(report, path, &entry.before_comma);
    record(report, path, &entry.trailing);
}

fn pointer(path: &str, field: &str) -> String {
    format!("{path}/{}", field.replace('~', "~0").replace('/', "~1"))
}

fn rewrite(node: &CstNode, old: &Value, new: &Value, path: &str, report: &mut Report) -> String {
    if old == new {
        return node.to_string();
    }
    if node.as_array().is_some() {
        let list = List::read(node);
        let pieces = list
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                e.piece(rewrite(
                    &e.node,
                    &old[i],
                    &new[i],
                    &format!("{path}/{i}"),
                    report,
                ))
            })
            .collect();
        return list.render('[', pieces, &text(&list.end), ']');
    }
    if node.as_object().is_none() {
        return new.to_string();
    }
    let list = List::read(node);
    let mut pieces = Vec::new();
    let mut folded = Vec::new();
    for e in &list.entries {
        let prop = e.node.as_object_prop().expect("object field");
        let key = prop.decoded_name().expect("validated key");
        let dest = if new.get(&key).is_some() {
            key.as_str()
        } else {
            match key.as_str() {
                "tag" => "name",
                "quic" => "http_version",
                "outbounds" => "members",
                "outbound" => "to",
                _ => &key,
            }
        };
        let at = pointer(path, &key);
        if let Some(value) = new.get(dest) {
            let body = rewrite(&prop.value().unwrap(), &old[&key], value, &at, report);
            pieces.push((dest.to_owned(), e.piece(property(&prop, dest, &body))));
        } else if matches!(key.as_str(), "server_port" | "type") {
            // The port is now part of the authority. The selector type is implicit.
            folded.push((if key == "type" { "name" } else { "server" }, e.comments()));
        } else {
            device_comments(report, &at, e);
        }
    }
    for (dest, notes) in folded {
        if let Some((_, field)) = pieces.iter_mut().find(|(key, _)| key == dest) {
            let indent: String = field
                .before
                .rsplit('\n')
                .next()
                .unwrap_or("")
                .chars()
                .take_while(|c| matches!(c, ' ' | '\t'))
                .collect();
            for note in notes {
                field.before.push_str(&note);
                if note.starts_with("/*") && !field.before.contains(['\n', '\r']) {
                    field.before.push(' ');
                } else {
                    field.before.push('\n');
                    field.before.push_str(&indent);
                }
            }
        }
    }
    list.render(
        '{',
        pieces.into_iter().map(|(_, p)| p).collect(),
        &text(&list.end),
        '}',
    )
}

// Move entries, with their trivia, to the array for their new section.
fn outbound_sections(
    prop: &CstObjectProp,
    list: &List,
    old: &Value,
    new: &Value,
    report: &mut Report,
) -> Vec<Piece> {
    let mut nodes = Vec::new();
    let mut groups = Vec::new();
    let mut first = "nodes";
    for (i, entry) in list.entries.iter().enumerate() {
        let (section, members) = if old[i]["type"]
            .as_str()
            .is_some_and(|t| super::GROUP_TYPES.contains(&t))
        {
            ("groups", &mut groups)
        } else {
            ("nodes", &mut nodes)
        };
        if i == 0 {
            first = section;
        }
        let body = rewrite(
            &entry.node,
            &old[i],
            &new[section][members.len()],
            &format!("/outbounds/{i}"),
            report,
        );
        members.push(entry.piece(body));
    }
    let mut sections = [("nodes", nodes), ("groups", groups)];
    if first == "groups" {
        sections.swap(0, 1);
    }
    let mut pieces = Vec::new();
    for (section, members) in sections {
        if members.is_empty() {
            continue;
        }
        if pieces.is_empty() {
            let body = list.render('[', members, &text(&list.end), ']');
            pieces.push(Piece {
                body: property(prop, section, &body),
                ..Piece::default()
            });
        } else {
            let original_end = text(&list.end);
            let end = if let Some((_, indent)) = original_end.rsplit_once('\n') {
                format!("\n{indent}")
            } else {
                " ".to_owned()
            };
            let body = list.render('[', members, &end, ']');
            let before = format!("\n{}", prop.indent_text().unwrap_or_default());
            pieces.push(Piece {
                before,
                body: format!("\"{section}\": {body}"),
                ..Piece::default()
            });
        }
    }
    pieces
}

// A removed wrapper can have comments of its own, even if its contents are empty.
fn unwrap_section(
    prop: &CstObjectProp,
    key: &str,
    old: &Value,
    new: &Value,
    report: &mut Report,
) -> (Vec<Piece>, String) {
    let value = prop.value().unwrap();
    let list = List::read(&value);
    let mut pieces = Vec::new();
    if key == "outbounds" {
        pieces = outbound_sections(prop, &list, old, new, report);
        if !pieces.is_empty() {
            return (pieces, String::new());
        }
    } else {
        for entry in &list.entries {
            let field = entry.node.as_object_prop().unwrap();
            let name = field.decoded_name().unwrap();
            let body = rewrite(
                &field.value().unwrap(),
                &old[&name],
                &new[&name],
                &pointer("/route", &name),
                report,
            );
            pieces.push(entry.piece(property(&field, &name, &body)));
        }
    }
    let mut notes = Vec::new();
    comments(&prop.children()[..value.child_index()], &mut notes);
    let mut loose: String = notes.into_iter().map(|note| note + "\n").collect();
    if let Some(first) = pieces.first_mut() {
        if loose.ends_with('\n') && first.before.starts_with(['\n', '\r']) {
            loose.pop();
        }
        first.before.insert_str(0, &loose);
        loose.clear();
    }
    if list.end.iter().any(CstNode::is_comment) {
        loose.push_str(&text(&list.end));
    }
    (pieces, loose)
}

// Only indentation tokens move. In particular, never rewrite the lines inside
// a block comment when lifting a rule out of the route wrapper.
fn lift_indent(node: &CstNode, unit: &str) {
    for child in node.children() {
        if let Some(space) = child.as_whitespace()
            && child.previous_sibling().is_some_and(|n| n.is_newline())
            && let Some(shorter) = space.value().strip_prefix(unit)
        {
            space.set_value(shorter.to_owned());
        } else if !child.is_trivia() {
            lift_indent(&child, unit);
        }
    }
}

pub(super) fn profile(
    text_input: &str,
    old: &Value,
    new: &Value,
    report: &mut Report,
) -> Result<String, Vec<crate::Diagnostic>> {
    let root = crate::edit::syntax_tree(text_input)?;
    let object = root.object_value().expect("validated legacy object");
    if let Some(route) = object.get("route").and_then(|p| p.value()) {
        let outer = object
            .get("route")
            .unwrap()
            .indent_text()
            .unwrap_or_default();
        let inner = route
            .as_object()
            .and_then(|o| o.properties().first()?.indent_text());
        if let Some(unit) = inner
            .as_deref()
            .and_then(|s| s.strip_prefix(&outer))
            .filter(|s| !s.is_empty())
        {
            lift_indent(&route, unit);
        }
    }
    let mut list = List::read(&object.clone().into());
    let mut fields = Vec::new();
    let mut pending = String::new();
    // A blank line separates a header inside the opening brace from the first
    // field's documentation. Keep it even if that field moves to the device.
    if let Some(first) = list.entries.first_mut() {
        let mut newline = false;
        let mut split = 0;
        for (i, n) in first.leading.iter().enumerate() {
            if n.is_newline() {
                if newline {
                    split = i + 1;
                }
                newline = true;
            } else if !n.is_whitespace() {
                newline = false;
            }
        }
        pending = text(&first.leading.drain(..split).collect::<Vec<_>>());
    }
    for entry in &list.entries {
        let prop = entry.node.as_object_prop().unwrap();
        let key = prop.decoded_name().unwrap();
        let at = pointer("", &key);
        match key.as_str() {
            "inbounds" | "control" => device_comments(report, &at, entry),
            "route" | "outbounds" => {
                let (mut parts, suffix) = unwrap_section(&prop, &key, &old[&key], new, report);
                let leading = text(&entry.leading);
                if pending.ends_with('\n') && leading.starts_with('\n') {
                    pending.pop();
                }
                pending.push_str(&leading);
                if let Some(first) = parts.first_mut() {
                    if key == "route" && first.before.starts_with(['\r', '\n']) {
                        pending.truncate(pending.trim_end_matches([' ', '\t']).len());
                        if pending.ends_with('\n') {
                            pending.pop();
                            if pending.ends_with('\r') {
                                pending.pop();
                            }
                        }
                    }
                    first.before.insert_str(0, &pending);
                    pending.clear();
                }
                fields.append(&mut parts);
                pending.push_str(&suffix);
                pending.push_str(&text(&entry.before_comma));
                pending.push_str(&text(&entry.trailing));
                if entry
                    .trailing
                    .last()
                    .and_then(CstNode::as_comment)
                    .is_some_and(|c| c.is_line_comment())
                {
                    pending.push('\n');
                }
            }
            _ => {
                let body = rewrite(&prop.value().unwrap(), &old[&key], &new[&key], &at, report);
                let mut p = entry.piece(property(&prop, &key, &body));
                p.before.insert_str(0, &pending);
                pending.clear();
                fields.push(p);
            }
        }
    }
    pending.push_str(&text(&list.end));
    let body = list.render('{', fields, &pending, '}');
    Ok(root
        .children()
        .iter()
        .map(|n| {
            if n.child_index() == object.child_index() {
                body.clone()
            } else {
                n.to_string()
            }
        })
        .collect())
}
