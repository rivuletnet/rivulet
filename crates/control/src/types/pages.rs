//! Configurations in pages: one of a few thousand nodes does not fit in a
//! message.
use super::ConfigView;
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::{
    borrow::Cow,
    hash::{DefaultHasher, Hasher},
    io::{self, Write},
};

/// Bytes of JSON text in a page. Inside the reply only its quotes and
/// backslashes take a second byte, so a page always fits.
pub const CONFIG_PAGE_BYTES: usize = crate::DEFAULT_MESSAGE_LIMIT * 3 / 8;

/// `config.get` parameters.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigQuery {
    /// The configuration to read, as `profile.list` names it; the one in
    /// use when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// A retained generation, as `config.history` lists them; the one in
    /// effect when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    /// Where the page starts: `next` of the page before, or 0.
    #[serde(default)]
    pub offset: u64,
}

/// A page of the JSON text of a [`ConfigView`]. The pages in order make the
/// whole text, as long as `revision` stays the same; when it changes, the
/// configuration did, and reading starts over.
#[derive(Clone, Debug)]
pub struct ConfigPage(Content);

#[derive(Clone, Debug)]
enum Content {
    /// Cut when it is sent, after what the caller may not see is hidden.
    View(Box<ConfigView>, u64),
    /// The same with every credential hidden.
    Hidden {
        generation: u64,
        view: Value,
        offset: u64,
    },
    Page(Page),
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
struct Page {
    /// Generation read.
    generation: u64,
    /// Identifies the whole text.
    revision: String,
    /// This part of the text.
    text: String,
    /// `offset` of the next page; absent in the last one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next: Option<u64>,
}

impl ConfigPage {
    /// The page of `view` that starts at `offset`.
    pub fn new(view: ConfigView, offset: u64) -> Self {
        Self(Content::View(Box::new(view), offset))
    }
    /// The configuration a page to send is cut from.
    pub fn view_mut(&mut self) -> Option<&mut ConfigView> {
        match &mut self.0 {
            Content::View(view, _) => Some(view),
            Content::Hidden { .. } | Content::Page(_) => None,
        }
    }
    /// Hides every credential of the configuration a page to send is cut
    /// from. In the page itself some are no longer known as one: its text
    /// can start in the middle of a password.
    pub(crate) fn hide_secrets(&mut self) -> serde_json::Result<()> {
        if let Content::View(view, offset) = &self.0 {
            let (generation, offset) = (view.generation, *offset);
            let mut view = serde_json::to_value(view)?;
            rivulet_config::secrets::hide(&mut view);
            self.0 = Content::Hidden {
                generation,
                view,
                offset,
            };
        }
        Ok(())
    }
    fn page(&self) -> io::Result<Cow<'_, Page>> {
        match &self.0 {
            Content::Page(page) => Ok(Cow::Borrowed(page)),
            Content::View(view, offset) => cut(view, view.generation, *offset).map(Cow::Owned),
            Content::Hidden {
                generation,
                view,
                offset,
            } => cut(view, *generation, *offset).map(Cow::Owned),
        }
    }
}

impl Serialize for ConfigPage {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.page().map_err(serde::ser::Error::custom)?.serialize(s)
    }
}
impl<'de> Deserialize<'de> for ConfigPage {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        Page::deserialize(de).map(|page| Self(Content::Page(page)))
    }
}
impl JsonSchema for ConfigPage {
    fn schema_name() -> Cow<'static, str> {
        "ConfigPage".into()
    }
    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let mut schema = Page::json_schema(generator);
        schema.insert(
            "description".into(),
            "A page of the JSON text of a `ConfigView`. The pages in order make the whole text, \
             as long as `revision` stays the same; when it changes, the configuration did, and \
             reading starts over."
                .into(),
        );
        schema
    }
}

fn cut(view: &impl Serialize, generation: u64, offset: u64) -> io::Result<Page> {
    let mut window = Window {
        from: usize::try_from(offset).unwrap_or(usize::MAX),
        at: 0,
        text: Vec::new(),
        hash: DefaultHasher::new(),
    };
    serde_json::to_writer(&mut window, view)?;
    // A character cut at the end goes to the next page whole.
    if let Err(e) = std::str::from_utf8(&window.text)
        && e.error_len().is_none()
    {
        window.text.truncate(e.valid_up_to());
    }
    let end = window.from.saturating_add(window.text.len());
    Ok(Page {
        generation,
        revision: format!("{:016x}", window.hash.finish()),
        text: String::from_utf8(window.text)
            .map_err(|_| io::Error::other("the offset is not the start of a page"))?,
        next: (end < window.at).then_some(end as u64),
    })
}

/// Keeps one page of what is written through it.
struct Window {
    from: usize,
    at: usize,
    text: Vec<u8>,
    hash: DefaultHasher,
}
impl Write for Window {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.hash.write(bytes);
        let skip = self.from.saturating_sub(self.at).min(bytes.len());
        let room = CONFIG_PAGE_BYTES - self.text.len();
        self.text
            .extend_from_slice(&bytes[skip..][..room.min(bytes.len() - skip)]);
        self.at += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Puts the pages of one `config.get` back together.
#[derive(Debug, Default)]
pub struct ConfigPages {
    revision: String,
    text: String,
}
impl ConfigPages {
    /// Takes the reply for `offset`. Returns the next offset to ask for, 0
    /// when the configuration changed in between, or nothing after the last
    /// page.
    pub fn add(&mut self, offset: u64, page: &ConfigPage) -> io::Result<Option<u64>> {
        let page = page.page()?;
        if offset == 0 {
            self.revision.clone_from(&page.revision);
            self.text.clear();
        } else if page.revision != self.revision {
            return Ok(Some(0));
        }
        self.text.push_str(&page.text);
        Ok(page.next)
    }
    /// The whole text.
    pub fn into_text(self) -> String {
        self.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::FileLayer;
    use serde_json::json;

    fn view(nodes: usize, note: &str) -> ConfigView {
        let config = json!({"nodes": (0..nodes).map(|i| json!({
            "name": format!("香港 \"{i}\" \\ 😀"), "type": "socks", "server": "192.0.2.1:1080", "note": note,
        })).collect::<Vec<_>>()});
        ConfigView {
            generation: 7,
            file: FileLayer {
                profile: None,
                config: config.clone(),
                path: None,
                from_file: true,
                text: Some(serde_json::to_string_pretty(&config).unwrap()),
            },
            config,
            overlays: vec![],
            rule_blocks: vec![],
            rule_comments: vec![],
            managed_sections: vec![],
            subscriptions: Default::default(),
            conversion_report: None,
        }
    }

    #[test]
    fn pages_fit_in_a_message_and_make_the_whole_text() {
        // The width of the names moves where the pages cut.
        for note in ["", "a", "ab", "abc"] {
            let view = view(6000, note);
            let mut pages = ConfigPages::default();
            let (mut offset, mut count) = (0, 0);
            loop {
                let sent = serde_json::to_vec(&ConfigPage::new(view.clone(), offset)).unwrap();
                assert!(sent.len() < crate::DEFAULT_MESSAGE_LIMIT - 1024);
                let page = serde_json::from_slice(&sent).unwrap();
                count += 1;
                match pages.add(offset, &page).unwrap() {
                    Some(next) => offset = next,
                    None => break,
                }
            }
            assert!(count > 3, "{count}");
            assert_eq!(pages.into_text(), serde_json::to_string(&view).unwrap());
        }
    }

    #[test]
    fn a_change_between_pages_starts_over() {
        let mut pages = ConfigPages::default();
        let next = pages
            .add(0, &ConfigPage::new(view(6000, "a"), 0))
            .unwrap()
            .unwrap();
        let after = view(6000, "b");
        assert_eq!(
            pages
                .add(next, &ConfigPage::new(after.clone(), next))
                .unwrap(),
            Some(0)
        );
        // An offset inside a character is refused rather than answered wrongly.
        let text = serde_json::to_string(&after).unwrap();
        let inside = text.find('香').unwrap() as u64 + 1;
        assert!(serde_json::to_vec(&ConfigPage::new(after, inside)).is_err());
    }
}
