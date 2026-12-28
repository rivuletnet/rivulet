//! Untrusted display hints from explicit HTML head metadata only.
use html5gum::{StartTag, Token};

pub(super) fn valid(value: &str) -> bool {
    // A small display alphabet excludes markup, URLs, bidi controls, invisible
    // formatting, combining marks and line breaks, even after entity decoding.
    value.len() <= 128
        && value.chars().count() <= 48
        && value.trim() == value
        && value.chars().any(char::is_alphabetic)
        && value.chars().all(|c| {
            matches!(
                c,
                ' ' | '-' | '&' | '+' | '\'' | '’' | '·' | '・' | '(' | ')'
            ) || (c.is_alphanumeric()
                && matches!(c, '0'..='9' | 'A'..='Z' | 'a'..='z'
                        | '\u{c0}'..='\u{2af}' | '\u{370}'..='\u{52f}'
                        | '\u{3041}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}'
                        | '\u{ac00}'..='\u{d7a3}' | '\u{20000}'..='\u{323af}'))
        })
}

#[derive(Default)]
pub(super) struct Head {
    opened: bool,
    text: bool,
    name: Option<String>,
}

impl Head {
    // The download layer gives us a bounded prefix without a MIME type.
    // Require an explicit head and stop on ambiguous markup or implied body.
    // Icon discovery can still use links even when this stricter check fails.
    pub fn accept(&mut self, token: &Token) -> bool {
        match token {
            Token::Comment(_) => true,
            Token::Doctype(d) => !self.opened && d.name == b"html",
            Token::String(s) => self.text || s.value.iter().all(u8::is_ascii_whitespace),
            Token::StartTag(tag) => match tag.name.as_slice() {
                b"html" => !self.opened,
                b"head" if !self.opened && !tag.self_closing => {
                    self.opened = true;
                    true
                }
                b"meta" if self.opened => self.meta(tag),
                b"base" | b"link" => self.opened,
                b"title" | b"script" | b"style" | b"noscript" => {
                    self.text = true;
                    self.opened
                }
                _ => false,
            },
            Token::EndTag(tag)
                if self.text
                    && matches!(
                        tag.name.as_slice(),
                        b"title" | b"script" | b"style" | b"noscript"
                    ) =>
            {
                self.text = false;
                true
            }
            _ => false,
        }
    }

    fn meta(&mut self, tag: &StartTag<()>) -> bool {
        let attr = |key: &[u8]| tag.attributes.get(key).map(|v| v.value.as_slice());
        if attr(b"charset").is_some_and(|s| !s.eq_ignore_ascii_case(b"utf-8"))
            || attr(b"http-equiv").is_some_and(|s| s.eq_ignore_ascii_case(b"refresh"))
        {
            return false;
        }
        if !attr(b"property").is_some_and(|s| s.eq_ignore_ascii_case(b"og:site_name"))
            && !attr(b"name").is_some_and(|s| s.eq_ignore_ascii_case(b"application-name"))
        {
            return true;
        }
        let Some(value) = attr(b"content").and_then(|s| std::str::from_utf8(s).ok()) else {
            return false;
        };
        if !valid(value) || self.name.as_deref().is_some_and(|old| old != value) {
            return false;
        }
        self.name = Some(value.to_owned());
        true
    }

    pub fn finish(self) -> Option<String> {
        self.name
    }
}
