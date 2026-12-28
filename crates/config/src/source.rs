//! JSONC input and source-mapped diagnostics.
use jsonc_parser::{Scanner, ScannerOptions, tokens::Token};
use rivulet_core::reason::Reason;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use std::{cell::RefCell, collections::HashMap};

/// A diagnostic at a JSON Pointer (RFC 6901) with one-based source coordinates.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Diagnostic {
    /// One-based source line.
    pub line: usize,
    /// One-based column in Unicode scalar values.
    pub column: usize,
    /// Pointer to the offending or missing value. Empty denotes the root.
    pub path: String,
    /// Description of the problem.
    pub message: String,
    /// The text cannot be read past here, whatever it was to say.
    #[serde(skip)]
    pub syntax: bool,
}

impl Diagnostic {
    /// Stable reason, for the words shown to people. The message says more,
    /// for who writes configurations.
    pub fn reason(&self) -> Reason {
        let (path, line, column) = (self.path.clone(), self.line, self.column);
        let says = |starts: &[&str]| starts.iter().any(|start| self.message.starts_with(start));
        if self.syntax {
            Reason::config_syntax(line, column)
        } else if self.message.ends_with(crate::follow::THEIRS) {
            Reason::follow_read_only()
        } else if self.message == crate::patch::COMMENTED_OUT {
            Reason::rules_commented_out()
        } else if self.message == crate::layout::COMMENT_BETWEEN {
            Reason::rules_comment_between()
        } else if self.message == crate::layout::COMMENT_SHARED {
            Reason::rules_comment_shared()
        } else if says(&["unknown field", "unknown condition field"]) {
            Reason::config_unknown_field(path, line, column)
        } else if says(&["missing"]) {
            Reason::config_missing_field(path, line, column)
        } else if says(&["unknown "])
            && self.message.ends_with('\'')
            && !self.message.contains(" type ")
        {
            Reason::config_unknown_reference(path, line, column)
        } else if says(&["duplicate "]) {
            Reason::config_duplicate(path, line, column)
        } else {
            Reason::config_invalid_value(path, line, column)
        }
    }
}

/// A diagnostic at the JSON Pointer `path` of the configuration source
/// `text`, located like parse diagnostics; at line 1, column 1 without a
/// text or when it does not parse.
pub fn diagnostic_at(text: Option<&str>, path: &str, message: impl Into<String>) -> Diagnostic {
    match text.map(parse) {
        Some(Ok(doc)) => doc.diagnostic(path, message),
        _ => Diagnostic {
            line: 1,
            column: 1,
            path: path.into(),
            message: message.into(),
            syntax: false,
        },
    }
}

fn child(path: &str, key: &str) -> String {
    format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"))
}
#[derive(Debug)]
pub(crate) struct Document {
    pub value: Value,
    pub locations: Locations,
}

impl Document {
    pub fn diagnostic(&self, path: &str, message: impl Into<String>) -> Diagnostic {
        self.locations.diagnostic(path, message)
    }
    pub fn root<'a>(&'a self, errors: &'a RefCell<Vec<Diagnostic>>) -> Node<'a> {
        self.locations.root(&self.value, errors)
    }
    /// Byte offset of the value at `path`, if the document has one there.
    pub fn value_offset(&self, path: &str) -> Option<usize> {
        self.locations.offsets.get(path).copied()
    }
    pub fn text(&self) -> &str {
        &self.locations.text
    }
}

/// A projected execution tree has no source text. Its diagnostics are mapped
/// back to the input documents by the profile's pointer table.
#[derive(Debug, Default)]
pub(crate) struct Locations {
    offsets: HashMap<String, usize>,
    lines: Vec<usize>,
    text: String,
}
impl Locations {
    fn at(&self, offset: usize, path: &str, message: impl Into<String>) -> Diagnostic {
        let line = self.lines.partition_point(|start| *start <= offset);
        let column = self.text[self.lines[line - 1]..offset].chars().count() + 1;
        Diagnostic {
            line,
            column,
            path: path.into(),
            message: message.into(),
            syntax: false,
        }
    }
    pub fn diagnostic(&self, path: &str, message: impl Into<String>) -> Diagnostic {
        if self.offsets.is_empty() {
            return Diagnostic {
                line: 1,
                column: 1,
                path: path.into(),
                message: message.into(),
                syntax: false,
            };
        }
        let mut parent = path;
        let offset = loop {
            if let Some(pos) = self.offsets.get(parent) {
                break *pos;
            }
            let Some((prefix, _)) = parent.rsplit_once('/') else {
                break 0;
            };
            parent = prefix;
        };
        self.at(offset, path, message)
    }
    pub fn into_lines(mut self) -> HashMap<String, usize> {
        for offset in self.offsets.values_mut() {
            *offset = self.lines.partition_point(|start| *start <= *offset);
        }
        self.offsets
    }
    pub fn root<'a>(&'a self, value: &'a Value, errors: &'a RefCell<Vec<Diagnostic>>) -> Node<'a> {
        Node {
            value,
            path: String::new(),
            doc: self,
            errors,
        }
    }
}
// The scanner owns JSONC lexing. Track the pointer while consuming its tokens so
// even an incomplete value has a location and duplicate keys are never collapsed.
struct Parser<'a, 'd> {
    scanner: Scanner<'a>,
    doc: &'d mut Locations,
}
impl<'a> Parser<'a, '_> {
    fn token(&mut self, path: &str) -> Result<Option<Token<'a>>, Diagnostic> {
        loop {
            let previous_end = self.scanner.token_end();
            let token = self.scanner.scan();
            // The scanner also recognizes JSON5 whitespace and literal control
            // characters. Only comments and trailing commas extend JSON here.
            let start = self.scanner.token_start();
            if let Some(index) = self.doc.text[previous_end..start]
                .find(|c: char| !matches!(c, ' ' | '\r' | '\t' | '\n'))
            {
                return Err(self.broken(previous_end + index, path, "invalid JSON whitespace"));
            }
            match token {
                Ok(Some(t @ Token::String(_))) => {
                    let raw = &self.doc.text[start..self.scanner.token_end()];
                    if let Some(offset) = raw.bytes().position(|b| b < 0x20) {
                        return Err(self.broken(
                            start + offset,
                            path,
                            "unescaped control character in string",
                        ));
                    }
                    return Ok(Some(t));
                }
                Ok(Some(Token::CommentLine(_) | Token::CommentBlock(_))) => continue,
                Ok(t) => return Ok(t),
                Err(e) => return Err(self.broken(e.range().start, path, &e.kind().to_string())),
            }
        }
    }
    fn broken(&self, offset: usize, path: &str, message: &str) -> Diagnostic {
        Diagnostic {
            syntax: true,
            ..self.doc.at(offset, path, message)
        }
    }
    fn error(&self, path: &str, message: &str) -> Diagnostic {
        let pos = if self.scanner.token().is_none() {
            self.doc.text.len()
        } else {
            self.scanner.token_start()
        };
        self.broken(pos, path, message)
    }
    fn value(
        &mut self,
        token: Option<Token<'a>>,
        path: &str,
        depth: usize,
    ) -> Result<Value, Diagnostic> {
        if depth > 96 {
            return Err(self.error(path, "maximum configuration nesting exceeded"));
        }
        self.doc
            .offsets
            .insert(path.into(), self.scanner.token_start());
        match token {
            Some(Token::OpenBrace) => {
                let mut map = Map::new();
                loop {
                    let key = self.token(path)?;
                    if key == Some(Token::CloseBrace) {
                        break;
                    }
                    let Some(Token::String(key)) = key else {
                        return Err(self.error(path, "expected object key"));
                    };
                    let field = child(path, &key);
                    if map.contains_key(key.as_ref()) {
                        return Err(self.error(&field, "duplicate object key"));
                    }
                    if self.token(&field)? != Some(Token::Colon) {
                        return Err(self.error(&field, "expected colon"));
                    }
                    let token = self.token(&field)?;
                    map.insert(key.into_owned(), self.value(token, &field, depth + 1)?);
                    match self.token(path)? {
                        Some(Token::CloseBrace) => break,
                        Some(Token::Comma) => (),
                        _ => return Err(self.error(path, "expected comma or closing brace")),
                    }
                }
                Ok(Value::Object(map))
            }
            Some(Token::OpenBracket) => {
                let mut items = Vec::new();
                loop {
                    let field = format!("{path}/{}", items.len());
                    let token = self.token(&field)?;
                    if token == Some(Token::CloseBracket) {
                        break;
                    }
                    items.push(self.value(token, &field, depth + 1)?);
                    match self.token(path)? {
                        Some(Token::CloseBracket) => break,
                        Some(Token::Comma) => (),
                        _ => return Err(self.error(path, "expected comma or closing bracket")),
                    }
                }
                Ok(Value::Array(items))
            }
            Some(Token::String(s)) => Ok(Value::String(s.into_owned())),
            Some(Token::Number(n)) => n
                .parse::<serde_json::Number>()
                .map(Value::Number)
                .map_err(|_| self.error(path, "invalid JSON number")),
            Some(Token::Boolean(b)) => Ok(Value::Bool(b)),
            Some(Token::Null) => Ok(Value::Null),
            _ => Err(self.error(path, "expected JSON value")),
        }
    }
}
pub(crate) fn parse(text: &str) -> Result<Document, Diagnostic> {
    let mut doc = Locations {
        text: text.into(),
        offsets: HashMap::new(),
        lines: std::iter::once(0)
            .chain(text.bytes().enumerate().filter_map(|(i, b)| {
                (b == b'\n' || (b == b'\r' && text.as_bytes().get(i + 1) != Some(&b'\n')))
                    .then_some(i + 1)
            }))
            .collect(),
    };
    let options = ScannerOptions {
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
        allow_bare_decimal_point_numbers: false,
        allow_non_finite_numbers: false,
        allow_extended_string_escapes: false,
    };
    let mut parser = Parser {
        scanner: Scanner::new(text, &options),
        doc: &mut doc,
    };
    let first = parser.token("")?;
    let value = parser.value(first, "", 0)?;
    if parser.token("")?.is_some() {
        return Err(parser.error("", "unexpected second root value"));
    }
    Ok(Document {
        value,
        locations: doc,
    })
}

#[derive(Clone)]
pub(crate) struct Node<'a> {
    pub value: &'a Value,
    pub path: String,
    doc: &'a Locations,
    errors: &'a RefCell<Vec<Diagnostic>>,
}
impl<'a> Node<'a> {
    pub fn field(&self, key: &str) -> Self {
        Self {
            value: &self.value[key],
            path: child(&self.path, key),
            ..self.clone()
        }
    }
    pub fn has(&self, key: &str) -> bool {
        self.value.get(key).is_some()
    }
    pub fn error(&self, message: impl Into<String>) {
        self.errors
            .borrow_mut()
            .push(self.doc.diagnostic(&self.path, message));
    }
    /// A diagnostic at `path` below this node, to be reported later.
    pub fn relative_diagnostic(&self, path: &str, message: impl Into<String>) -> Diagnostic {
        self.doc
            .diagnostic(&format!("{}{path}", self.path), message)
    }
    pub fn relative_error(&self, path: &str, message: impl Into<String>) {
        self.errors.borrow_mut().push(
            self.doc
                .diagnostic(&format!("{}{path}", self.path), message),
        );
    }
    pub fn read<T: DeserializeOwned>(&self) -> Option<T> {
        match T::deserialize(self.value) {
            Ok(item) => Some(item),
            Err(e) => {
                // A field left out reads as null.
                let text = e.to_string();
                self.error(match text.strip_prefix("invalid type: null, ") {
                    Some(expected) => format!("missing, {expected}"),
                    None => text,
                });
                None
            }
        }
    }
    pub fn object(&self) -> bool {
        if self.value.is_object() {
            true
        } else {
            self.error("expected object");
            false
        }
    }
    pub fn fields(&self, allowed: &[&str]) {
        if let Some(obj) = self.value.as_object() {
            for key in obj.keys().filter(|k| !allowed.contains(&k.as_str())) {
                self.field(key).error("unknown field");
            }
        }
    }
    pub fn array(&self) -> Vec<Self> {
        let Some(items) = self.value.as_array() else {
            self.error("expected array");
            return Vec::new();
        };
        items
            .iter()
            .enumerate()
            .map(|(i, value)| Self {
                value,
                path: format!("{}/{i}", self.path),
                ..self.clone()
            })
            .collect()
    }
    pub fn array_field(&self, key: &str) -> Vec<Self> {
        if self.has(key) {
            self.field(key).array()
        } else {
            Vec::new()
        }
    }
    pub fn choices(&self) -> Vec<Self> {
        if self.value.is_array() {
            self.array()
        } else {
            vec![self.clone()]
        }
    }
}
