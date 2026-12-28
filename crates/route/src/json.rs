//! sing-box source rule sets, taken in rule by rule. Names and addresses go
//! through one packed list per field, never through a tree of values.
use crate::{
    Error, Result, RuleSet,
    index::Room,
    set::{Builder, Groups, SetExpr, field, invalid},
};
use rivulet_config::rules::prefix;
use serde::de::{
    DeserializeSeed, Deserializer, Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor,
};
use serde_json::Value;
use std::{collections::BTreeMap, fmt, io::BufRead};

pub(crate) fn read(input: &mut impl BufRead, room: Room) -> Result<RuleSet> {
    let mut builder = Builder::new(room);
    let mut failed = None;
    let mut document = serde_json::Deserializer::from_reader(input);
    let source = Source {
        builder: &mut builder,
        failed: &mut failed,
    };
    let read = source
        .deserialize(&mut document)
        .and_then(|source| document.end().map(|()| source));
    if let Some(e) = failed.take_if(|e| e.is_too_large()) {
        return Err(e);
    }
    let (version, rules) = read.map_err(|e| Error::new(e.to_string()))?;
    if !(1..=5).contains(&version) {
        return Err(Error::new("/version: unsupported rule-set version"));
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(builder.finish(SetExpr::Any(rules))),
    }
}

/// The document. What is wrong with a rule is said only when the document
/// itself is right, and reading stops early only for want of memory.
struct Source<'a> {
    builder: &'a mut Builder,
    failed: &'a mut Option<Error>,
}
impl<'de> DeserializeSeed<'de> for Source<'_> {
    type Value = (u8, Vec<SetExpr>);
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<Self::Value, D::Error> {
        d.deserialize_map(self)
    }
}
impl<'de> Visitor<'de> for Source<'_> {
    type Value = (u8, Vec<SetExpr>);
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a rule set")
    }
    fn visit_map<A: MapAccess<'de>>(
        self,
        mut map: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        let (mut version, mut rules) = (None, None);
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "version" if version.is_none() => version = Some(map.next_value()?),
                "rules" if rules.is_none() => {
                    rules = Some(map.next_value_seed(Rules {
                        builder: self.builder,
                        failed: self.failed,
                    })?);
                }
                "version" => return Err(A::Error::duplicate_field("version")),
                "rules" => return Err(A::Error::duplicate_field("rules")),
                _ => return Err(A::Error::unknown_field(&key, &["version", "rules"])),
            }
        }
        let version = version.ok_or_else(|| A::Error::missing_field("version"))?;
        Ok((version, rules.unwrap_or_default()))
    }
}

struct Rules<'a> {
    builder: &'a mut Builder,
    failed: &'a mut Option<Error>,
}
impl<'de> DeserializeSeed<'de> for Rules<'_> {
    type Value = Vec<SetExpr>;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<Self::Value, D::Error> {
        d.deserialize_seq(self)
    }
}
impl<'de> Visitor<'de> for Rules<'_> {
    type Value = Vec<SetExpr>;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of rules")
    }
    fn visit_seq<A: SeqAccess<'de>>(
        self,
        mut list: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        let mut rules = Vec::new();
        let mut i = 0;
        while let Some(fields) = list.next_element_seed(Rule(&mut { self.builder.room }))? {
            if self.failed.is_none() {
                match rule(fields, self.builder).map_err(|e| e.at(format!("/rules/{i}"))) {
                    Ok(rule) => rules.push(rule),
                    Err(e) => *self.failed = Some(e),
                }
            }
            if self.failed.as_ref().is_some_and(Error::is_too_large) {
                return Err(A::Error::custom("too large"));
            }
            i += 1;
        }
        Ok(rules)
    }
}

/// The fields of a rule by name, or none when it is not an object. Lists
/// that may be long are packed.
type Fields = Option<BTreeMap<String, Field>>;
enum Field {
    Texts(Texts),
    Rules(Vec<Fields>),
    Other(Value),
}

/// Texts one after the other, each with its length before it.
#[derive(Default)]
struct Texts {
    bytes: Vec<u8>,
    count: usize,
    /// The first item that is not a text.
    invalid: Option<usize>,
}
impl Texts {
    fn push<E: serde::de::Error>(
        &mut self,
        text: Option<&str>,
        room: &mut Room,
    ) -> std::result::Result<(), E> {
        if let Some(text) = text.filter(|_| self.invalid.is_none()) {
            // Twice: it is copied into the rule set.
            room.take(2 * text.len() + 24).map_err(E::custom)?;
            if self.bytes.capacity() - self.bytes.len() < text.len() + 4 {
                // An eighth at a time, not twice as much.
                self.bytes
                    .reserve_exact(self.bytes.len() / 8 + text.len() + 64);
            }
            self.bytes
                .extend_from_slice(&(text.len() as u32).to_le_bytes());
            self.bytes.extend_from_slice(text.as_bytes());
        } else {
            self.invalid.get_or_insert(self.count);
        }
        self.count += 1;
        Ok(())
    }
    /// Gives each text with its place. Fails at the first item that is not
    /// one, or that `take` finds wrong.
    fn each(&self, mut take: impl FnMut(usize, &str) -> Result<()>) -> Result<()> {
        let mut left = &self.bytes[..];
        let mut i = 0;
        while let Some((len, rest)) = left.split_first_chunk::<4>() {
            let (text, rest) = rest.split_at(u32::from_le_bytes(*len) as usize);
            left = rest;
            take(i, std::str::from_utf8(text).expect("pushed as text"))?;
            i += 1;
        }
        self.invalid.map_or(Ok(()), |i| Err(invalid(i)))
    }
}

/// Reads one rule in the room there is.
struct Rule<'a>(&'a mut Room);
impl<'de> DeserializeSeed<'de> for Rule<'_> {
    type Value = Fields;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<Fields, D::Error> {
        d.deserialize_any(self)
    }
}
impl<'de> Visitor<'de> for Rule<'_> {
    type Value = Fields;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a rule")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Fields, A::Error> {
        let mut fields = BTreeMap::new();
        while let Some(key) = map.next_key::<String>()? {
            let field = match key.as_str() {
                "domain" | "domain_suffix" | "ip_cidr" | "source_ip_cidr" => {
                    Field::Texts(map.next_value_seed(List(self.0))?)
                }
                "rules" => Field::Rules(map.next_value_seed(Nested(self.0))?),
                _ => Field::Other(map.next_value()?),
            };
            fields.insert(key, field);
        }
        Ok(Some(fields))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, list: A) -> std::result::Result<Fields, A::Error> {
        IgnoredAny.visit_seq(list).map(|_| None)
    }
    fn visit_str<E>(self, _: &str) -> std::result::Result<Fields, E> {
        Ok(None)
    }
    fn visit_bool<E>(self, _: bool) -> std::result::Result<Fields, E> {
        Ok(None)
    }
    fn visit_u64<E>(self, _: u64) -> std::result::Result<Fields, E> {
        Ok(None)
    }
    fn visit_i64<E>(self, _: i64) -> std::result::Result<Fields, E> {
        Ok(None)
    }
    fn visit_f64<E>(self, _: f64) -> std::result::Result<Fields, E> {
        Ok(None)
    }
    fn visit_unit<E>(self) -> std::result::Result<Fields, E> {
        Ok(None)
    }
}

/// The rules of a logical one.
struct Nested<'a>(&'a mut Room);
impl<'de> DeserializeSeed<'de> for Nested<'_> {
    type Value = Vec<Fields>;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<Vec<Fields>, D::Error> {
        d.deserialize_seq(self)
    }
}
impl<'de> Visitor<'de> for Nested<'_> {
    type Value = Vec<Fields>;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of rules")
    }
    fn visit_seq<A: SeqAccess<'de>>(
        self,
        mut list: A,
    ) -> std::result::Result<Vec<Fields>, A::Error> {
        let mut rules = Vec::new();
        while let Some(rule) = list.next_element_seed(Rule(self.0))? {
            rules.push(rule);
        }
        Ok(rules)
    }
}

/// One text or a list of them.
struct List<'a>(&'a mut Room);
impl<'de> DeserializeSeed<'de> for List<'_> {
    type Value = Texts;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<Texts, D::Error> {
        let mut texts = Texts::default();
        d.deserialize_any(Item {
            texts: &mut texts,
            room: self.0,
            list: true,
        })?;
        Ok(texts)
    }
}
struct Item<'a> {
    texts: &'a mut Texts,
    room: &'a mut Room,
    /// Whether it may be a list.
    list: bool,
}
impl<'de> DeserializeSeed<'de> for Item<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_any(self)
    }
}
impl<'de> Visitor<'de> for Item<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a text")
    }
    fn visit_str<E: serde::de::Error>(self, text: &str) -> std::result::Result<(), E> {
        self.texts.push(Some(text), self.room)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> std::result::Result<(), A::Error> {
        if !self.list {
            IgnoredAny.visit_seq(list)?;
            return self.texts.push(None, self.room);
        }
        while let Some(()) = list.next_element_seed(Item {
            texts: self.texts,
            room: self.room,
            list: false,
        })? {}
        Ok(())
    }
    fn visit_map<A: MapAccess<'de>>(self, map: A) -> std::result::Result<(), A::Error> {
        IgnoredAny.visit_map(map)?;
        self.texts.push(None, self.room)
    }
    fn visit_bool<E: serde::de::Error>(self, _: bool) -> std::result::Result<(), E> {
        self.texts.push(None, self.room)
    }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> std::result::Result<(), E> {
        self.texts.push(None, self.room)
    }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> std::result::Result<(), E> {
        self.texts.push(None, self.room)
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> std::result::Result<(), E> {
        self.texts.push(None, self.room)
    }
    fn visit_unit<E: serde::de::Error>(self) -> std::result::Result<(), E> {
        self.texts.push(None, self.room)
    }
}

fn children(rules: Vec<Fields>, builder: &mut Builder) -> Result<Vec<SetExpr>> {
    rules
        .into_iter()
        .enumerate()
        .map(|(i, v)| rule(v, builder).map_err(|e| e.at(format!("/rules/{i}"))))
        .collect()
}
fn rule(fields: Fields, builder: &mut Builder) -> Result<SetExpr> {
    let mut fields = fields.ok_or_else(|| Error::new("expected rule object"))?;
    // Its expression, and what the tables make of it.
    builder.keep(256)?;
    let mut other = |name| match fields.remove(name) {
        Some(Field::Other(value)) => Some(value),
        _ => None,
    };
    let invert = match other("invert") {
        Some(Value::Bool(invert)) => invert,
        Some(_) => return Err(Error::new("/invert: expected boolean")),
        None => false,
    };
    let kind = other("type");
    match kind.as_ref().map(Value::as_str) {
        Some(Some("logical")) => {
            let mode = other("mode");
            let Some(Field::Rules(rules)) = fields.remove("rules") else {
                return Err(Error::new("/rules: expected array"));
            };
            if rules.is_empty() || !fields.is_empty() {
                return Err(Error::new("empty or invalid logical rule"));
            }
            let parts = children(rules, builder)?;
            Ok(match mode.as_ref().and_then(Value::as_str) {
                Some("and") => SetExpr::All(parts),
                Some("or") => SetExpr::Any(parts),
                _ => return Err(Error::new("/mode: expected and or or")),
            }
            .inverted(invert))
        }
        None | Some(Some("default")) => {
            let mut groups = Groups::default();
            for (key, value) in fields {
                let expr = match value {
                    Field::Texts(texts) => listed(&key, &texts, builder),
                    Field::Rules(_) => Err(Error::new(format!("unsupported headless field {key}"))),
                    Field::Other(Value::Array(v)) => field(builder, &key, v),
                    Field::Other(v) => field(builder, &key, vec![v]),
                };
                if let Some(expr) = expr.map_err(|e| e.at(format!("/{key}")))? {
                    groups.add(expr)
                }
            }
            groups.finish(invert)
        }
        _ => Err(Error::new("/type: unknown rule type")),
    }
}
fn listed(key: &str, texts: &Texts, builder: &mut Builder) -> Result<Option<SetExpr>> {
    if texts.count == 0 {
        return Ok(None);
    }
    Ok(Some(match key {
        "domain" | "domain_suffix" => {
            let field = builder.names();
            texts.each(|i, name| match (name, key) {
                ("", _) => Err(invalid(i)),
                (name, "domain") => builder.exact(field, name),
                (name, _) => builder.suffix(field, name),
            })?;
            SetExpr::Names(field)
        }
        _ => {
            let source = key == "source_ip_cidr";
            let field = builder.addresses(source);
            texts.each(|i, text| {
                let net = prefix(text).ok_or_else(|| invalid(i))?;
                builder.net(source, field, &net)
            })?;
            SetExpr::Ranges { source, field }
        }
    }))
}
