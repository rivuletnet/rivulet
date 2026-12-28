//! Structural edits of configuration source that keep what the author wrote.
use crate::{
    ComponentSection, Diagnostic, FactoryLookup, PatchOp, RuleSection, Section, comments,
    layout::{self, List, Side, Written},
    patch::{block_position, op_diagnostic, rule_position},
    source,
};
use jsonc_parser::{
    ParseOptions,
    cst::{
        CstArray, CstContainerNode, CstInputValue, CstLeafNode, CstNode, CstObject, CstRootNode,
        TrailingCommaMode,
    },
};
use serde_json::{Map, Value};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    ops::Range,
};

/// Applies patch operations to JSONC source text in place and returns the
/// edited text.
///
/// Only what the operations change is rewritten: comments, blank lines,
/// indentation, key order and trailing commas everywhere else stay as they
/// were. A replaced component or section is updated field by field, so
/// comments inside it survive wherever its content did not change; array
/// elements that stay equal keep their position and comments, and a rule
/// that the operations take from one place and put in another comes back
/// as it was written, with its own comment (see [`crate::rule_layout`]). New values
/// follow the file's indentation and trailing-comma style, with `type` and
/// `name` first in every new object.
///
/// The operations mean what they mean for
/// [`apply_patch`](crate::apply_patch): an upsert replaces the component
/// with the same name or appends it, a remove deletes it if present, a
/// rename rewrites only the names, and a set replaces a whole section. Rule and subscription operations edit individual
/// entries. Managed operations edit the local source and can explicitly remove
/// provider-owned sections. The result is not validated; parse it with
/// [`parse_config`](crate::parse_config). Diagnostics locate the part of
/// `text` that cannot be edited, such as `outbounds` that is not an array.
/// `factories` tell which settings of a component name another one.
pub fn edit_source(
    text: &str,
    ops: &[PatchOp],
    factories: &dyn FactoryLookup,
) -> Result<String, Vec<Diagnostic>> {
    edit_source_ordered(text, ops, &KeyOrder::default(), factories)
}

/// The key order of the objects in a patch's operation values, as the
/// patch source wrote them; see [`patch_key_order`].
#[derive(Clone, Debug, Default)]
pub struct KeyOrder(BTreeMap<(usize, String), Vec<String>>);

/// The key order of every object in the `value` of each operation of the
/// JSONC patch `source`, so [`edit_source_ordered`] writes new objects as
/// they were submitted. Empty when the source does not parse.
pub fn patch_key_order(source: &str) -> KeyOrder {
    fn walk(
        doc: &source::Document,
        value: &Value,
        at: &str,
        relative: &str,
        op: usize,
        out: &mut KeyOrder,
    ) {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort_by_key(|k| {
                    doc.value_offset(&format!("{at}/{}", escape(k)))
                        .unwrap_or(usize::MAX)
                });
                out.0.insert(
                    (op, relative.to_owned()),
                    keys.into_iter().cloned().collect(),
                );
                for (k, v) in map {
                    let k = escape(k);
                    walk(
                        doc,
                        v,
                        &format!("{at}/{k}"),
                        &format!("{relative}/{k}"),
                        op,
                        out,
                    );
                }
            }
            Value::Array(items) => {
                for (i, v) in items.iter().enumerate() {
                    walk(
                        doc,
                        v,
                        &format!("{at}/{i}"),
                        &format!("{relative}/{i}"),
                        op,
                        out,
                    );
                }
            }
            _ => {}
        }
    }
    let mut order = KeyOrder::default();
    let Ok(doc) = source::parse(source) else {
        return order;
    };
    if let Some(ops) = doc.value.as_array() {
        for (i, op) in ops.iter().enumerate() {
            if let Some(value) = op.get("value") {
                walk(&doc, value, &format!("/{i}/value"), "", i, &mut order);
            }
        }
    }
    order
}

fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// Key orders by the address of the object they apply to, for one
/// operation's value and the copies made of its parts.
#[derive(Default)]
struct Order(RefCell<HashMap<usize, Vec<String>>>);
impl Order {
    fn of(map: &Map<String, Value>) -> usize {
        map as *const Map<String, Value> as usize
    }
    /// Registers the orders of `order` for the objects of `value`, the
    /// value of operation `op`.
    fn register(&self, order: &KeyOrder, op: usize, value: &Value, relative: &str) {
        match value {
            Value::Object(map) => {
                if let Some(keys) = order.0.get(&(op, relative.to_owned())) {
                    self.0.borrow_mut().insert(Self::of(map), keys.clone());
                }
                for (k, v) in map {
                    self.register(order, op, v, &format!("{relative}/{}", escape(k)));
                }
            }
            Value::Array(items) => {
                for (i, v) in items.iter().enumerate() {
                    self.register(order, op, v, &format!("{relative}/{i}"));
                }
            }
            _ => {}
        }
    }
    /// Gives the objects of `copy` the orders of the matching objects of
    /// `original`, which it was cloned from.
    fn alias(&self, original: &Value, copy: &Value) {
        match (original, copy) {
            (Value::Object(a), Value::Object(b)) => {
                let known = self.0.borrow().get(&Self::of(a)).cloned();
                if let Some(keys) = known {
                    self.0.borrow_mut().insert(Self::of(b), keys);
                }
                for (k, v) in a {
                    if let Some(w) = b.get(k) {
                        self.alias(v, w);
                    }
                }
            }
            (Value::Array(a), Value::Array(b)) => {
                for (v, w) in a.iter().zip(b) {
                    self.alias(v, w);
                }
            }
            _ => {}
        }
    }
    /// Object entries in the submitted order when known (keys it does not
    /// list after it), otherwise with `name` and `type` first and the rest
    /// in map order.
    fn entries<'m>(&self, map: &'m Map<String, Value>) -> Vec<(&'m String, &'m Value)> {
        if let Some(keys) = self.0.borrow().get(&Self::of(map)) {
            let mut out: Vec<_> = keys.iter().filter_map(|k| map.get_key_value(k)).collect();
            out.extend(map.iter().filter(|(k, _)| !keys.contains(k)));
            return out;
        }
        let first = ["name", "type", "subscription"];
        first
            .into_iter()
            .filter_map(|k| map.get_key_value(k))
            .chain(
                map.iter()
                    .filter(move |(k, _)| !first.contains(&k.as_str())),
            )
            .collect()
    }
}

/// [`edit_source`], writing the objects the operations add with the keys
/// in `order` (from [`patch_key_order`] of the patch source) where it has
/// them.
pub fn edit_source_ordered(
    text: &str,
    ops: &[PatchOp],
    order: &KeyOrder,
    factories: &dyn FactoryLookup,
) -> Result<String, Vec<Diagnostic>> {
    let mut text = text.to_owned();
    let mut moving = Moving::default();
    for (index, op) in ops.iter().enumerate() {
        // Each operation sees the previous one's result, with fresh source
        // positions for its diagnostics and fresh values to compare against.
        let doc = source::parse(&text).map_err(|e| vec![e])?;
        let root = syntax_tree(&text)?;
        let Some(object) = root.object_value() else {
            return Err(vec![doc.diagnostic("", "expected object")]);
        };
        let keys = Order::default();
        if let Some(value) = op_value(op) {
            keys.register(order, index, value, "");
        }
        let editor = Editor {
            order: keys,
            doc: &doc,
            trailing: object.uses_trailing_commas(),
            // One-line objects written as `{ "type": … }` rather than `{"type": … }`.
            pad: text.matches("{ \"").count() > text.matches("{\"").count(),
        };
        if let PatchOp::SetRuleBlock {
            section,
            first,
            last,
            above,
            below,
            ..
        } = op
        {
            let refused = |field, message| op_diagnostic(ops, index, field, message);
            let (first, last) =
                block_position(first, last.as_ref(), layout::values(&doc, *section))
                    .map_err(|(field, message)| refused(field, message))?;
            let mut list = List::read(&doc, *section).expect("it has rules");
            list.set_block(first, last, above.as_deref(), below.as_deref())
                .map_err(|why| refused("first", why.into()))?;
            text = list.write();
            continue;
        }
        if let PatchOp::Rename { section, name, to } = op {
            for place in crate::rename::places(&doc, *section, name, to, factories)
                .map_err(|e| vec![doc.diagnostic(&e.path, e.message)])?
            {
                let Some(CstNode::Leaf(CstLeafNode::StringLit(text))) = node_at(&object, &place)
                else {
                    return Err(vec![doc.diagnostic(&place, "expected a string")]);
                };
                text.set_raw_value(Value::from(to.as_str()).to_string());
            }
        } else if let Some(edited) = editor.rules(&text, index, op, &mut moving)? {
            text = edited;
            continue;
        } else {
            editor.apply(&object, op)?;
        }
        text = root.to_string();
        comment_on(&mut text, op, &doc)?;
    }
    Ok(text)
}

/// What the operations before have to do with those that follow.
#[derive(Default)]
struct Moving {
    /// The rules taken out so far, which a later operation may put back.
    taken: Vec<(RuleSection, Value, Written)>,
    /// Where a blank line set off every rule, even if too few are left to
    /// tell.
    spread: Vec<(RuleSection, bool)>,
    /// In a move, the rule just above the one taken out shared its
    /// heading with it. Reinsertion before it must stay under that heading.
    shared: Option<(usize, RuleSection, usize)>,
}
impl Moving {
    fn read(&mut self, doc: &source::Document, section: RuleSection) -> Option<List> {
        let mut list = List::read(doc, section)?;
        if let Some((_, spread)) = self.spread.iter().find(|(s, _)| *s == section) {
            list.spread = *spread;
        } else {
            self.spread.push((section, list.spread));
        }
        Some(list)
    }
}

/// Writes the comment `op` has for its rule in `text`, or the one a replaced
/// rule had in `doc`, also when that was at a field it no longer has.
fn comment_on(
    text: &mut String,
    op: &PatchOp,
    doc: &source::Document,
) -> Result<(), Vec<Diagnostic>> {
    let (section, comment) = match op {
        PatchOp::InsertRule {
            section, comment, ..
        }
        | PatchOp::ReplaceRule {
            section, comment, ..
        } => (*section, comment.as_deref()),
        _ => return Ok(()),
    };
    let Some(Ok(at)) = rule_position(op, layout::values(doc, section)) else {
        return Ok(());
    };
    let had = || match op {
        PatchOp::ReplaceRule { .. } => List::read(doc, section)?.comment_of(at),
        _ => None,
    };
    let Some(comment) = comment.map(str::to_owned).or_else(had) else {
        return Ok(());
    };
    let after = source::parse(text).map_err(|e| vec![e])?;
    if let Some(mut list) = List::read(&after, section) {
        list.comment(at, &comment);
        *text = list.write();
    }
    Ok(())
}

/// Replaces the imported sections, preserving the rest of the configuration source.
pub fn edit_import(
    text: &str,
    fragment: &crate::import::Fragment,
) -> Result<String, Vec<Diagnostic>> {
    edit_sections(text, fragment, false)
}

/// Writes the provider sections into the local file and removes its managed source.
pub fn edit_takeover(
    text: &str,
    fragment: &crate::import::Fragment,
) -> Result<String, Vec<Diagnostic>> {
    edit_sections(text, fragment, true)
}

/// [`edit_takeover`] of a file it was done to before, whose sections are
/// written anew.
pub(crate) fn edit_taken(
    text: &str,
    fragment: &crate::import::Fragment,
) -> Result<String, Vec<Diagnostic>> {
    let root = syntax_tree(text)?;
    if let Some(object) = root.object_value() {
        for key in crate::managed::SECTIONS {
            remove_field(&object, key);
        }
    }
    edit_takeover(&root.to_string(), fragment)
}

fn edit_sections(
    text: &str,
    fragment: &crate::import::Fragment,
    take_over: bool,
) -> Result<String, Vec<Diagnostic>> {
    let doc = source::parse(text).map_err(|e| vec![e])?;
    let root = syntax_tree(text)?;
    let object = root
        .object_value()
        .ok_or_else(|| vec![doc.diagnostic("", "expected object")])?;
    let editor = Editor {
        order: Order::default(),
        doc: &doc,
        trailing: object.uses_trailing_commas(),
        pad: text.matches("{ \"").count() > text.matches("{\"").count(),
    };
    if take_over {
        remove_field(&object, "managed");
    }
    let sections = serde_json::to_value(fragment).expect("import JSON");
    let mut missing = Vec::new();
    for key in crate::managed::SECTIONS {
        let Some(value) = sections.get(key) else {
            remove_field(&object, key);
            continue;
        };
        if object.get(key).is_some() {
            editor.set_field(&object, key, &format!("/{key}"), value);
        } else {
            missing.push((key, value));
        }
    }
    let bare = object.properties().is_empty() && !object.children().iter().any(CstNode::is_comment);
    if take_over {
        let empty = |value: &Value| value.as_array().is_some_and(Vec::is_empty);
        missing.retain(|(_, value)| !empty(value));
    }
    if take_over && bare {
        // Nothing is left whose layout the sections could follow.
        for (key, value) in missing {
            object.append(key, input(value, &editor.order));
        }
        editor.style(&CstNode::Container(CstContainerNode::Object(object)));
    } else {
        editor.add_fields(&object, &missing);
    }
    Ok(root.to_string())
}

/// Replaces the strings at the given pointers.
pub(crate) fn edit_strings(
    text: &str,
    strings: &std::collections::BTreeMap<String, String>,
) -> Result<String, Vec<Diagnostic>> {
    if strings.is_empty() {
        return Ok(text.to_owned());
    }
    let doc = source::parse(text).map_err(|e| vec![e])?;
    let root = syntax_tree(text)?;
    let object = root
        .object_value()
        .ok_or_else(|| vec![doc.diagnostic("", "expected object")])?;
    for (place, value) in strings {
        let Some(CstNode::Leaf(CstLeafNode::StringLit(literal))) = node_at(&object, place) else {
            return Err(vec![doc.diagnostic(place, "expected a string")]);
        };
        literal.set_raw_value(Value::from(value.as_str()).to_string());
    }
    Ok(root.to_string())
}

fn remove_field(object: &CstObject, key: &str) {
    if let Some(prop) = object.get(key) {
        remove(CstNode::Container(CstContainerNode::ObjectProp(prop)));
    }
}

pub(crate) fn syntax_tree(text: &str) -> Result<CstRootNode, Vec<Diagnostic>> {
    CstRootNode::parse(text, &options()).map_err(|e| {
        vec![source::diagnostic_at(
            Some(text),
            "",
            format!("cannot edit the source: {}", e.kind()),
        )]
    })
}

fn options() -> ParseOptions {
    ParseOptions {
        allow_comments: true,
        allow_loose_object_property_names: false,
        allow_trailing_commas: true,
        allow_missing_commas: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
        allow_bare_decimal_point_numbers: false,
        allow_extended_string_escapes: false,
        allow_non_finite_numbers: false,
    }
}

/// The value at a JSON Pointer below `root`.
fn node_at(root: &CstObject, pointer: &str) -> Option<CstNode> {
    let mut node = CstNode::Container(CstContainerNode::Object(root.clone()));
    for key in pointer.split('/').skip(1) {
        node = match node {
            CstNode::Container(CstContainerNode::Object(object)) => object
                .get(&key.replace("~1", "/").replace("~0", "~"))?
                .value()?,
            CstNode::Container(CstContainerNode::Array(array)) => {
                array.elements().get(key.parse::<usize>().ok()?)?.clone()
            }
            _ => return None,
        };
    }
    Some(node)
}

/// The value an operation writes, if any.
fn op_value(op: &PatchOp) -> Option<&Value> {
    match op {
        PatchOp::Upsert { value, .. }
        | PatchOp::Set { value, .. }
        | PatchOp::SetManaged { value, .. }
        | PatchOp::InsertRule { value, .. }
        | PatchOp::ReplaceRule { value, .. } => Some(value),
        PatchOp::Remove { .. }
        | PatchOp::Rename { .. }
        | PatchOp::RemoveSection(_)
        | PatchOp::RemoveRule { .. }
        | PatchOp::SetRuleBlock { .. }
        | PatchOp::RemoveManaged {} => None,
    }
}

struct Editor<'a> {
    /// Key orders of the objects the operation writes.
    order: Order,
    doc: &'a source::Document,
    /// Whether the file writes trailing commas after multi-line content.
    trailing: bool,
    /// Whether the file pads one-line objects with spaces inside the braces.
    pad: bool,
}

impl Editor<'_> {
    fn apply(&self, root: &CstObject, op: &PatchOp) -> Result<(), Vec<Diagnostic>> {
        let (kind, tag, value) = match op {
            PatchOp::Set { section, value } => {
                let key = section.key();
                self.set_field(root, key, &format!("/{key}"), value);
                return Ok(());
            }
            PatchOp::RemoveSection(remove) => {
                remove_field(root, remove.section.key());
                return Ok(());
            }
            PatchOp::SetManaged {
                value,
                replace_sections,
            } => {
                if *replace_sections {
                    for key in crate::managed::SECTIONS {
                        remove_field(root, key);
                    }
                }
                self.set_field(root, "managed", "/managed", value);
                return Ok(());
            }
            PatchOp::RemoveManaged {} => {
                remove_field(root, "managed");
                return Ok(());
            }
            PatchOp::Rename { .. } => unreachable!("rewrites names, not values"),
            PatchOp::SetRuleBlock { .. } => unreachable!("writes comments, not values"),
            PatchOp::InsertRule { section, value, .. }
            | PatchOp::ReplaceRule { section, value, .. } => {
                return self.rule(root, op, *section, Some(value));
            }
            PatchOp::RemoveRule { section, .. } => return self.rule(root, op, *section, None),
            PatchOp::Upsert {
                section,
                name,
                value,
            } => (section, name, Some(value)),
            PatchOp::Remove { section, name } => (section, name, None),
        };
        if value.is_some_and(|v| v["name"].as_str() != Some(tag.as_str())) {
            return Err(vec![
                self.doc.diagnostic("", "upsert name must match address"),
            ]);
        }
        let key = if *kind == ComponentSection::DnsServers {
            "servers"
        } else {
            kind.key()
        };
        let (parent, path) = if *kind == ComponentSection::DnsServers {
            match self.child_object(root, "dns", "/dns")? {
                Some(dns) => (dns, "/dns/servers".to_owned()),
                None => {
                    if let Some(value) = value {
                        let mut dns = Map::new();
                        dns.insert("servers".into(), Value::Array(vec![value.clone()]));
                        let dns = Value::Object(dns);
                        self.order.alias(value, &dns["servers"][0]);
                        self.append_field(root, "dns", &dns);
                    }
                    return Ok(());
                }
            }
        } else {
            (root.clone(), format!("/{key}"))
        };
        self.edit_tagged(&parent, key, &path, tag.as_str(), value)
    }

    /// Updates the addressed entry in a tagged array, creating it as needed.
    fn edit_tagged(
        &self,
        parent: &CstObject,
        key: &str,
        path: &str,
        tag: &str,
        value: Option<&Value>,
    ) -> Result<(), Vec<Diagnostic>> {
        let array = match parent.get(key) {
            Some(prop) => match prop.value().and_then(|v| v.as_array()) {
                Some(array) => array,
                None => return Err(vec![self.doc.diagnostic(path, "expected array")]),
            },
            None => {
                if let Some(value) = value {
                    let list = Value::Array(vec![value.clone()]);
                    self.order.alias(value, &list[0]);
                    self.append_field(parent, key, &list);
                }
                return Ok(());
            }
        };
        let old = self.doc.value.pointer(path).and_then(Value::as_array);
        let position = old.and_then(|items| {
            items
                .iter()
                .position(|v| v.get("name").and_then(Value::as_str) == Some(tag))
        });
        match (position, value) {
            (Some(i), Some(value)) => {
                let element = array.elements()[i].clone();
                self.update(element, &old.unwrap()[i], value);
            }
            (None, Some(value)) => self.append(&array, value),
            (Some(i), None) => remove(array.elements()[i].clone()),
            (None, None) => {}
        }
        Ok(())
    }

    /// Applies `op`, if it changes which rules there are of some, to the
    /// source `text` and returns the new one: what is written around the
    /// rules is changed only where they are.
    fn rules(
        &self,
        text: &str,
        index: usize,
        op: &PatchOp,
        moving: &mut Moving,
    ) -> Result<Option<String>, Vec<Diagnostic>> {
        let section = match op {
            PatchOp::InsertRule { section, .. } | PatchOp::RemoveRule { section, .. } => *section,
            PatchOp::Set { section, .. } => match section {
                Section::Rules => RuleSection::Rules,
                Section::Dns => RuleSection::DnsRules,
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        let old = layout::values(self.doc, section);
        let position = rule_position(op, old).and_then(Result::ok);
        let Some(mut list) = moving.read(self.doc, section) else {
            return Ok(None);
        };
        match (op, position) {
            (PatchOp::RemoveRule { .. }, Some(at)) => {
                if !list.splits(at) {
                    moving.shared = Some((index + 1, section, at - 1));
                }
                let rule = list.remove(at);
                moving.taken.push((section, old[at].clone(), rule));
                Ok(Some(list.write()))
            }
            (
                PatchOp::InsertRule {
                    before,
                    after,
                    value,
                    comment,
                    ..
                },
                Some(at),
            ) => {
                let mut taken = moving.taken.iter();
                let again = taken.position(|(s, v, _)| *s == section && v == value);
                let rule = match again {
                    Some(at) => moving.taken.remove(at).2,
                    None if old.is_empty() => return Ok(None),
                    None => {
                        let mut new = self.written(text, section, &[value])?;
                        new.pop().expect("one rule")
                    }
                };
                let side = match (before, after) {
                    (Some(_), _) => Side::Before {
                        shared: again.is_some() && moving.shared == Some((index, section, at)),
                    },
                    (_, Some(_)) => Side::After,
                    _ => Side::Last,
                };
                list.insert(at, side, &rule, comment.is_none());
                if let Some(comment) = comment {
                    list.comment(at, comment);
                }
                Ok(Some(list.write()))
            }
            (PatchOp::Set { value, .. }, _) => {
                let new = match section {
                    RuleSection::Rules => Some(value),
                    RuleSection::DnsRules => value.get("rules"),
                };
                match new.and_then(Value::as_array) {
                    Some(new)
                        if !(old.is_empty() || new.is_empty())
                            && let Some(gaps) = gaps(old, new) =>
                    {
                        self.set_rules(text, section, value, new, gaps, list.spread)
                            .map(Some)
                    }
                    _ => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }

    /// Makes the rules of `section`, which has some, those of `new`, a part
    /// of `value`, which the section is set to. See [`Self::update_array`].
    fn set_rules(
        &self,
        text: &str,
        section: RuleSection,
        value: &Value,
        new: &[Value],
        gaps: Vec<Gap>,
        spread: bool,
    ) -> Result<String, Vec<Diagnostic>> {
        let old = layout::values(self.doc, section);
        let root = syntax_tree(text)?;
        let object = root.object_value().expect("it is one");
        if section == RuleSection::DnsRules {
            // The other settings, and the rules as they are.
            let mut rest = value.clone();
            self.order.alias(value, &rest);
            rest["rules"] = old.into();
            self.set_field(&object, "dns", "/dns", &rest);
        }
        let array = rules_of(&object, section).expect("it has rules");
        let moves = pairs(old, new, &gaps);
        let elements = array.elements();
        let (mut gone, mut added) = (Vec::new(), Vec::new());
        for (olds, news) in gaps {
            let mut left = olds.filter(|i| !moves.iter().any(|(_, from)| from == i));
            let mut fresh = news.filter(|j| !moves.iter().any(|(to, _)| to == j));
            loop {
                match (left.next(), fresh.next()) {
                    (Some(i), Some(j)) => self.update(elements[i].clone(), &old[i], &new[j]),
                    (Some(i), None) => gone.push(i),
                    (None, Some(j)) => added.push(j),
                    (None, None) => break,
                }
            }
        }
        let text = root.to_string();
        let values: Vec<&Value> = added.iter().map(|j| &new[*j]).collect();
        let mut rules: Vec<(usize, Written)> = added
            .iter()
            .copied()
            .zip(self.written(&text, section, &values)?)
            .collect();
        let doc = source::parse(&text).map_err(|e| vec![e])?;
        let mut list = List::read(&doc, section).expect("it has rules");
        list.spread = spread;
        gone.extend(moves.iter().map(|(_, from)| *from));
        gone.sort_unstable();
        for i in gone.into_iter().rev() {
            let rule = list.remove(i);
            if let Some((to, _)) = moves.iter().find(|(_, from)| *from == i) {
                rules.push((*to, rule));
            }
        }
        rules.sort_by_key(|(to, _)| *to);
        for (to, rule) in rules {
            list.insert(to, Side::After, &rule, true);
        }
        Ok(list.write())
    }

    /// How `values` are written when they are added to the rules of
    /// `section` in `text`, which has some.
    fn written(
        &self,
        text: &str,
        section: RuleSection,
        values: &[&Value],
    ) -> Result<Vec<Written>, Vec<Diagnostic>> {
        if values.is_empty() {
            return Ok(Vec::new());
        }
        let root = syntax_tree(text)?;
        let array = root
            .object_value()
            .and_then(|object| rules_of(&object, section))
            .expect("it has rules");
        for value in values {
            self.append(&array, value);
        }
        let doc = source::parse(&root.to_string()).map_err(|e| vec![e])?;
        let list = List::read(&doc, section).expect("it has rules");
        let first = list.len() - values.len();
        Ok((first..list.len())
            .map(|at| Written::new(list.text(at).to_owned()))
            .collect())
    }

    /// Applies a rule operation to `section.rules`: inserts or replaces with
    /// `value`, or removes without one.
    fn rule(
        &self,
        root: &CstObject,
        op: &PatchOp,
        section: RuleSection,
        value: Option<&Value>,
    ) -> Result<(), Vec<Diagnostic>> {
        let key = "dns";
        let path = if section == RuleSection::Rules {
            "/rules"
        } else {
            "/dns/rules"
        };
        let old: &[Value] = self
            .doc
            .value
            .pointer(path)
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice);
        let at = rule_position(op, old)
            .expect("a rule operation")
            .map_err(|(_, message)| vec![self.doc.diagnostic(path, message)])?;
        let inserting = matches!(op, PatchOp::InsertRule { .. });
        let parent = match if section == RuleSection::Rules {
            Some(root.clone())
        } else {
            self.child_object(root, key, "/dns")?
        } {
            Some(parent) => parent,
            None => {
                // Only an insert gets here: there were no rules to address.
                let mut section = Map::new();
                section.insert(
                    "rules".into(),
                    Value::Array(value.into_iter().cloned().collect()),
                );
                let section = Value::Object(section);
                if let Some(value) = value {
                    self.order.alias(value, &section["rules"][0]);
                }
                self.append_field(root, key, &section);
                return Ok(());
            }
        };
        let array = match parent.get("rules") {
            Some(prop) => match prop.value().and_then(|v| v.as_array()) {
                Some(array) => array,
                None => return Err(vec![self.doc.diagnostic(path, "expected array")]),
            },
            None => {
                let rules = Value::Array(value.into_iter().cloned().collect());
                if let Some(value) = value {
                    self.order.alias(value, &rules[0]);
                }
                self.append_field(&parent, "rules", &rules);
                return Ok(());
            }
        };
        match value {
            Some(value) if inserting => self.insert(&array, at, value),
            Some(value) => self.update(array.elements()[at].clone(), &old[at], value),
            None => remove(array.elements()[at].clone()),
        }
        Ok(())
    }

    /// The object at `root.key`, `None` when the key is absent.
    fn child_object(
        &self,
        root: &CstObject,
        key: &str,
        path: &str,
    ) -> Result<Option<CstObject>, Vec<Diagnostic>> {
        match root.get(key) {
            None => Ok(None),
            Some(prop) => match prop.value().and_then(|v| v.as_object()) {
                Some(object) => Ok(Some(object)),
                None => Err(vec![self.doc.diagnostic(path, "expected object")]),
            },
        }
    }

    /// Sets `object.key` to `value`, updating an existing value in place.
    fn set_field(&self, object: &CstObject, key: &str, path: &str, value: &Value) {
        match object.get(key).and_then(|p| p.value()) {
            Some(node) => {
                let old = self.doc.value.pointer(path).unwrap_or(&Value::Null);
                self.update(node, old, value);
            }
            None => self.append_field(object, key, value),
        }
    }

    fn append_field(&self, object: &CstObject, key: &str, value: &Value) {
        self.add_fields(object, &[(key, value)]);
    }

    /// Appends fields to `object`. An object written on one line stays on
    /// one line: the fields go after its existing text, which keeps its key
    /// order and anything written inside it.
    fn add_fields(&self, object: &CstObject, fields: &[(&str, &Value)]) {
        if fields.is_empty() {
            return;
        }
        let text = object.to_string();
        if !text.contains('\n') && text.trim_end().ends_with('}') {
            let body = text.trim_end();
            let inner = body[..body.len() - 1].trim_end();
            let sep = if inner.ends_with('{') {
                if self.pad { " " } else { "" }
            } else if inner.ends_with(',') {
                " "
            } else {
                ", "
            };
            let added: Vec<String> = fields
                .iter()
                .map(|(k, v)| {
                    format!(
                        "{}: {}",
                        Value::String((*k).to_owned()),
                        compact(v, self.pad, &self.order)
                    )
                })
                .collect();
            let close = if self.pad { " }" } else { "}" };
            let raw = format!("{inner}{sep}{}{close}", added.join(", "));
            if let Some(CstNode::Leaf(CstLeafNode::StringLit(s))) = object
                .clone()
                .replace_with(CstInputValue::String(String::new()))
            {
                s.set_raw_value(raw);
            }
            return;
        }
        let container = CstContainerNode::Object(object.clone());
        for (key, value) in fields {
            let one_line = is_container(value) && one_line(&container);
            let empty = object.properties().is_empty();
            let prop = object.append(key, placeholder(value, one_line, &self.order));
            if let Some(node) = prop.value() {
                self.fill(&node, value, one_line);
            }
            if empty && !one_line {
                self.style(&CstNode::Container(container.clone()));
            }
        }
    }

    fn append(&self, array: &CstArray, value: &Value) {
        let index = array.elements().len();
        self.insert(array, index, value);
    }

    fn insert(&self, array: &CstArray, index: usize, value: &Value) {
        let container = CstContainerNode::Array(array.clone());
        let one_line = is_container(value) && one_line(&container);
        let empty = array.elements().is_empty();
        let line = take_line(array, index);
        let node = array.insert(index, placeholder(value, one_line, &self.order));
        self.fill(&node, value, one_line);
        if let Some(line) = line {
            put_line(&node, &line);
        }
        if empty && !one_line {
            self.style(&CstNode::Container(container));
        }
    }

    /// Completes a value inserted with [`placeholder`].
    fn fill(&self, node: &CstNode, value: &Value, one_line: bool) {
        match node {
            CstNode::Leaf(CstLeafNode::StringLit(s)) if one_line => {
                s.set_raw_value(compact(value, self.pad, &self.order))
            }
            node => self.style(node),
        }
    }

    /// Gives new multi-line content the file's trailing commas.
    fn style(&self, node: &CstNode) {
        if !self.trailing {
            return;
        }
        match node {
            CstNode::Container(CstContainerNode::Object(o)) => {
                o.set_trailing_commas(TrailingCommaMode::IfMultiline)
            }
            CstNode::Container(CstContainerNode::Array(a)) => {
                a.set_trailing_commas(TrailingCommaMode::IfMultiline)
            }
            _ => {}
        }
    }

    /// Rewrites `node`, whose current content is `old`, to `new`, touching
    /// only what differs.
    fn update(&self, node: CstNode, old: &Value, new: &Value) {
        if old == new {
            return;
        }
        match (&node, old, new) {
            (
                CstNode::Container(CstContainerNode::Object(object)),
                Value::Object(old),
                Value::Object(new),
            ) => {
                for prop in object.properties() {
                    let Some(name) = prop.name().and_then(|n| n.decoded_value().ok()) else {
                        continue;
                    };
                    match (new.get(&name), prop.value()) {
                        (Some(value), Some(child)) => {
                            self.update(child, old.get(&name).unwrap_or(&Value::Null), value)
                        }
                        (Some(value), None) => prop.set_value(input(value, &self.order)),
                        (None, _) => remove(CstNode::Container(CstContainerNode::ObjectProp(prop))),
                    }
                }
                let added: Vec<(&str, &Value)> = self
                    .order
                    .entries(new)
                    .into_iter()
                    .filter(|(k, _)| !old.contains_key(*k))
                    .map(|(k, v)| (k.as_str(), v))
                    .collect();
                self.add_fields(object, &added);
            }
            (
                CstNode::Container(CstContainerNode::Array(array)),
                Value::Array(old),
                Value::Array(new),
            ) if let Some(gaps) = gaps(old, new) => self.update_array(array, old, new, gaps),
            _ => {
                let one_line =
                    is_container(new) && enclosing(node.parent()).is_some_and(|c| one_line(&c));
                if let Some(replaced) = replace(node, placeholder(new, one_line, &self.order)) {
                    self.fill(&replaced, new, one_line);
                }
            }
        }
    }

    /// Aligns the elements by their longest common subsequence: equal
    /// elements stay untouched, those that are equal elsewhere are taken out
    /// there and put in here, and between two kept elements the other old
    /// ones are updated in place by the new ones in order, with the surplus
    /// removed or inserted.
    fn update_array(&self, array: &CstArray, old: &[Value], new: &[Value], gaps: Vec<Gap>) {
        let moves = pairs(old, new, &gaps);
        // Last gap first, so earlier element positions stay valid.
        for (olds, news) in gaps.into_iter().rev() {
            let elements = array.elements();
            let left: Vec<usize> = olds
                .clone()
                .filter(|i| !moves.iter().any(|(_, from)| from == i))
                .collect();
            let fresh: Vec<usize> = news
                .clone()
                .filter(|j| !moves.iter().any(|(to, _)| to == j))
                .collect();
            let paired = left.len().min(fresh.len());
            for (&i, &j) in left.iter().zip(&fresh) {
                self.update(elements[i].clone(), &old[i], &new[j]);
            }
            for i in olds.clone().rev().filter(|i| !left[..paired].contains(i)) {
                remove(elements[i].clone());
            }
            for j in news.clone().filter(|j| !fresh[..paired].contains(j)) {
                self.insert(array, olds.start + (j - news.start), &new[j]);
            }
        }
    }
}

/// Where two lists differ: elements of the old one, and of the new one in
/// their place.
pub(crate) type Gap = (Range<usize>, Range<usize>);

/// The parts of `old` and `new` between the elements of their longest
/// common subsequence, in order (Myers, "An O(ND) Difference Algorithm and
/// Its Variations"). `None` when so much differs that it is better to write
/// the list anew than to look for what stayed and change it one by one: a
/// rule may name every domain of a list somebody publishes.
pub(crate) fn gaps<T: PartialEq>(old: &[T], new: &[T]) -> Option<Vec<Gap>> {
    const MOST_CHANGES: usize = 1 << 11;
    /// Elements to go past, all changes together.
    const MOST_STEPS: usize = 1 << 24;
    let (n, m) = (old.len(), new.len());
    let most = (n + m).min(MOST_CHANGES);
    // How far in `old` one gets with so many changes, by how far that is
    // ahead of `new` (plus `most` + 1).
    let mut furthest = vec![0u32; 2 * most + 3];
    let mut rounds = Vec::new();
    let from = |furthest: &[u32], middle: usize, changes: usize, at: usize| {
        let added = at == middle - changes
            || (at != middle + changes && furthest[at - 1] < furthest[at + 1]);
        let i = furthest[if added { at + 1 } else { at - 1 }] as usize;
        (i, added)
    };
    let middle = most + 1;
    'search: loop {
        let changes = rounds.len();
        if changes > most {
            return None;
        }
        // What the round starts with, as its places in the middle.
        rounds.push(furthest[middle - changes - 1..=middle + changes + 1].to_vec());
        for at in (middle - changes..=middle + changes).step_by(2) {
            let mut i = match (changes, from(&furthest, middle, changes, at)) {
                (0, _) => 0,
                (_, (i, added)) => i + usize::from(!added),
            };
            let mut j = i + middle - at;
            while i < n && j < m && old[i] == new[j] {
                i += 1;
                j += 1;
            }
            furthest[at] = i as u32;
            if i == n && j == m {
                break 'search;
            }
        }
    }
    let changes = rounds.len() - 1;
    if changes.saturating_mul(n.max(m)) > MOST_STEPS {
        return None;
    }
    // Back from the ends, one change a round.
    let mut gaps: Vec<Gap> = Vec::new();
    let (mut i, mut j) = (n, m);
    for changes in (1..=changes).rev() {
        let middle = changes + 1;
        let at = i + middle - j;
        let (before, added) = from(&rounds[changes], middle, changes, at);
        let ahead = if added { at + 1 } else { at - 1 };
        (i, j) = (before, before + middle - ahead);
        let (olds, news) = (i..i + usize::from(!added), j..j + usize::from(added));
        match gaps.last_mut() {
            Some(next) if next.0.start == olds.end && next.1.start == news.end => {
                (next.0.start, next.1.start) = (i, j);
            }
            _ => gaps.push((olds, news)),
        }
    }
    gaps.reverse();
    Some(gaps)
}

/// The elements of `new` that are at another place in `old`, with it.
fn pairs(old: &[Value], new: &[Value], gaps: &[Gap]) -> Vec<(usize, usize)> {
    let mut left: Vec<usize> = gaps.iter().flat_map(|(olds, _)| olds.clone()).collect();
    gaps.iter()
        .flat_map(|(_, news)| news.clone())
        .filter_map(|j| {
            let at = left.iter().position(|&i| old[i] == new[j])?;
            Some((j, left.remove(at)))
        })
        .collect()
}

/// The array of the rules of `section`.
fn rules_of(root: &CstObject, section: RuleSection) -> Option<CstArray> {
    let parent = match section {
        RuleSection::Rules => root.clone(),
        RuleSection::DnsRules => root.get("dns")?.value()?.as_object()?,
    };
    parent.get("rules")?.value()?.as_array()
}

fn is_container(value: &Value) -> bool {
    matches!(value, Value::Object(m) if !m.is_empty())
        || matches!(value, Value::Array(a) if !a.is_empty())
}

/// The nearest object or array at or above `node`.
fn enclosing(mut node: Option<CstContainerNode>) -> Option<CstContainerNode> {
    while let Some(n) = node {
        match n {
            CstContainerNode::Object(_) | CstContainerNode::Array(_) => return Some(n),
            CstContainerNode::Root(_) => return None,
            CstContainerNode::ObjectProp(p) => node = p.parent(),
        }
    }
    None
}

/// Whether new content in `container` goes on one line: its items are all
/// on one line each, or, when it has none, the container it sits in is on
/// one line.
fn one_line(container: &CstContainerNode) -> bool {
    let items: Vec<String> = match container {
        CstContainerNode::Object(o) => o
            .properties()
            .iter()
            .filter_map(|p| p.value())
            .map(|v| v.to_string())
            .collect(),
        CstContainerNode::Array(a) => a.elements().iter().map(ToString::to_string).collect(),
        _ => return false,
    };
    if items.is_empty() {
        enclosing(container.parent()).is_some_and(|c| !c.to_string().contains('\n'))
    } else {
        items.iter().all(|t| !t.contains('\n'))
    }
}

/// What to insert for `value`: the value itself, or for one-line content a
/// string literal whose raw text [`Editor::fill`] then replaces, since the
/// syntax tree writes every new non-empty container over several lines.
fn placeholder(value: &Value, one_line: bool, order: &Order) -> CstInputValue {
    if one_line {
        CstInputValue::String(String::new())
    } else {
        input(value, order)
    }
}

/// `value` on one line, as `{"type": "direct", "name": "a"}`, or with
/// `pad` as `{ "type": "direct", "name": "a" }`.
fn compact(value: &Value, pad: bool, order: &Order) -> String {
    match value {
        Value::Object(map) if !map.is_empty() => {
            let fields = order
                .entries(map)
                .into_iter()
                .map(|(k, v)| format!("{}: {}", Value::String(k.clone()), compact(v, pad, order)))
                .collect::<Vec<_>>()
                .join(", ");
            if pad {
                format!("{{ {fields} }}")
            } else {
                format!("{{{fields}}}")
            }
        }
        Value::Array(items) if !items.is_empty() => format!(
            "[{}]",
            items
                .iter()
                .map(|v| compact(v, pad, order))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        other => other.to_string(),
    }
}

/// Removes an array element or object property together with the comments
/// that describe it: those directly above it and those behind it on its last
/// line, but for what is commented out. A comment on the line of the previous
/// item belongs to that item and stays.
fn remove(node: CstNode) {
    let mut above: Vec<CstNode> = node
        .previous_siblings()
        .take_while(CstNode::is_trivia)
        .collect();
    above.reverse();
    let words = |comments: &[CstNode]| -> Vec<String> {
        comments
            .iter()
            .map(|c| comments::words(&c.to_string()).join("\n"))
            .collect()
    };
    // Without those that are a commented-out item.
    let describing = |comments: Vec<CstNode>| -> Vec<CstNode> {
        let out = comments::commented_out(&words(&comments), false);
        let kept = comments.into_iter().zip(out).filter(|(_, out)| !out);
        kept.map(|(comment, _)| comment).collect()
    };
    let mut behind = Vec::new();
    for next in node.next_siblings() {
        if next.is_comment() {
            // On its line, even a commented-out item is about it.
            behind.push(next);
        } else if !(next.is_whitespace() || next.is_comma()) {
            break;
        }
    }
    for comment in behind {
        let space = comment.previous_sibling().filter(CstNode::is_whitespace);
        comment.remove();
        if let Some(space) = space {
            space.remove();
        }
    }
    if let Some(first_line) = above.iter().position(CstNode::is_newline) {
        let mut own = &above[first_line + 1..];
        // A blank line sets off what is before it.
        let mut empty = false;
        for (i, node) in own.iter().enumerate().rev() {
            if node.is_newline() {
                if std::mem::replace(&mut empty, true) {
                    own = &own[i + 1..];
                    break;
                }
            } else if node.is_comment() {
                empty = false;
            }
        }
        // Each comment goes with its line: its indentation and the line
        // break before it. The break after the last one ends the line
        // before them.
        let own = own.iter().filter(|n| n.is_comment()).cloned().collect();
        for comment in describing(own) {
            let mut line = Vec::new();
            for previous in comment.previous_siblings() {
                if previous.is_whitespace() {
                    line.push(previous);
                    continue;
                }
                if previous.is_newline() {
                    line.push(previous);
                }
                break;
            }
            for node in line {
                node.remove();
            }
            comment.remove();
        }
    }
    node.remove();
}

/// Takes out the comments that stay on the line of what an element inserted
/// at `index` comes after, where the syntax tree would put it before them:
/// those of the opening bracket, and those of the element before when the
/// line goes on.
fn take_line(array: &CstArray, index: usize) -> Option<String> {
    let elements = array.elements();
    let before = match index.checked_sub(1) {
        Some(before) => {
            let element = elements.get(before)?.clone();
            element
                .trailing_comma()
                .map_or(element, |comma| CstNode::Leaf(CstLeafNode::Token(comma)))
        }
        None if elements.is_empty() => return None,
        None => array.children().into_iter().next()?,
    };
    let mut line = Vec::new();
    let mut goes_on = true;
    for next in before.next_siblings() {
        if next.is_newline() {
            goes_on = false;
        }
        if !(next.is_comment() || next.is_whitespace()) {
            break;
        }
        line.push(next);
    }
    if !line.iter().any(CstNode::is_comment) || (index > 0 && !goes_on) {
        return None;
    }
    let text: String = line.iter().map(ToString::to_string).collect();
    for node in line {
        node.remove();
    }
    Some(text.trim_end().to_owned())
}

/// Puts what [`take_line`] took before the new element `node`.
fn put_line(node: &CstNode, line: &str) {
    match node.previous_sibling() {
        Some(CstNode::Leaf(CstLeafNode::Whitespace(space))) => {
            let newline = space.previous_sibling().filter(CstNode::is_newline);
            let end = newline.as_ref().map(ToString::to_string);
            if let Some(newline) = newline {
                newline.remove();
            }
            space.set_value(format!(
                "{line}{}{}",
                end.unwrap_or_default(),
                space.value()
            ));
        }
        _ => {
            if let CstNode::Leaf(CstLeafNode::StringLit(value)) = node {
                value.set_raw_value(format!("{line} {}", value.raw_value()));
            }
        }
    }
}

/// Replaces a value node, returning the new one.
fn replace(node: CstNode, value: CstInputValue) -> Option<CstNode> {
    match node {
        CstNode::Container(CstContainerNode::Object(n)) => n.replace_with(value),
        CstNode::Container(CstContainerNode::Array(n)) => n.replace_with(value),
        CstNode::Leaf(CstLeafNode::StringLit(n)) => n.replace_with(value),
        CstNode::Leaf(CstLeafNode::NumberLit(n)) => n.replace_with(value),
        CstNode::Leaf(CstLeafNode::BooleanLit(n)) => n.replace_with(value),
        CstNode::Leaf(CstLeafNode::NullKeyword(n)) => n.replace_with(value),
        CstNode::Leaf(CstLeafNode::WordLit(n)) => n.replace_with(value),
        _ => None,
    }
}

fn input(value: &Value, order: &Order) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(b) => CstInputValue::Bool(*b),
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::String(s) => CstInputValue::String(s.clone()),
        Value::Array(items) => {
            CstInputValue::Array(items.iter().map(|v| input(v, order)).collect())
        }
        Value::Object(map) => CstInputValue::Object(
            order
                .entries(map)
                .into_iter()
                .map(|(k, v)| (k.clone(), input(v, order)))
                .collect(),
        ),
    }
}
