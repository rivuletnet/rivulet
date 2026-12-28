//! HTTPS discovery is restricted to the observed root and its www host.
//! Every redirect, HTML link and persisted asset passes the same gate.
use super::{MAX_BYTES, cache::Asset, site_name};
use crate::download::{Client, IconResponse, Validators};
use base64ct::{Base64, Encoding};
use html5gum::{DefaultEmitter, Token, Tokenizer};
use image::{ImageFormat, ImageReader, Limits};
use rivulet_config::rules::HttpUrl;
use rivulet_control::RuleSetErrorKind;
use rivulet_core::reason::ReasonCode;
use std::io::Cursor;
use tokio::time::{Instant, timeout_at};

const MAX_URL: usize = 2048;
const MAX_REQUESTS: usize = 12;

pub(super) enum Outcome {
    New(Asset),
    Unchanged,
    Missing,
    Failed,
}

pub(super) fn asset_url(domain: &str, text: &str) -> Option<HttpUrl> {
    if text.len() > MAX_URL || !text.is_ascii() || text.contains('\\') {
        return None;
    }
    let url = HttpUrl::parse(text).ok()?;
    (url.tls
        && url.port == 443
        && !url.path.starts_with("//")
        && (url.host == domain || url.host.strip_prefix("www.") == Some(domain)))
    .then_some(url)
}

fn link(domain: &str, base: &HttpUrl, href: &str) -> Option<HttpUrl> {
    let href = href.trim();
    if href.is_empty()
        || href.len() > MAX_URL
        || href.starts_with('#')
        || (href.split(['/', '?', '#']).next()?.contains(':') && !href.contains("://"))
    {
        return None;
    }
    asset_url(domain, &base.join(href).ok()?.to_string())
}

fn size(value: &str) -> Option<u32> {
    let (w, h) = value.split_once(['x', 'X'])?;
    let (w, h) = (w.parse::<u32>().ok()?, h.parse::<u32>().ok()?);
    dimensions(w, h).then(|| w * h)
}

fn declared(
    domain: &str,
    base: &HttpUrl,
    bytes: &[u8],
    tried: &[HttpUrl],
) -> (Option<HttpUrl>, Option<String>) {
    let mut head = site_name::Head::default();
    let mut eligible = base.path == "/" && std::str::from_utf8(bytes).is_ok();
    let mut name = None;
    let mut emitter = DefaultEmitter::default();
    emitter.naively_switch_states(true);
    let mut best = None;
    for token in Tokenizer::new_with_emitter(bytes, emitter)
        .take(2048)
        .flatten()
    {
        if matches!(&token, Token::EndTag(t) if t.name == b"head")
            || matches!(&token, Token::StartTag(t) if t.name == b"body")
        {
            if eligible {
                name = head.finish();
            }
            break;
        }
        eligible = eligible && head.accept(&token);
        let tag = match token {
            Token::StartTag(t) if t.name == b"link" => t,
            _ => continue,
        };
        let attr = |key: &[u8]| {
            tag.attributes
                .get(key)
                .and_then(|v| std::str::from_utf8(&v.value).ok())
                .unwrap_or_default()
        };
        let rel = attr(b"rel");
        let has = |name: &str| {
            rel.split_ascii_whitespace()
                .any(|v| v.eq_ignore_ascii_case(name))
        };
        let apple = has("apple-touch-icon") || has("apple-touch-icon-precomposed");
        if (!apple && !has("icon")) || attr(b"type").eq_ignore_ascii_case("image/svg+xml") {
            continue;
        }
        let Some(url) = link(domain, base, attr(b"href")) else {
            continue;
        };
        if tried.contains(&url)
            || url
                .path
                .split('?')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .ends_with(".svg")
        {
            continue;
        }
        let sizes = attr(b"sizes");
        let area = sizes
            .split_ascii_whitespace()
            .filter_map(size)
            .max()
            .unwrap_or(0);
        let score = (apple, area);
        if best.as_ref().is_none_or(|(old, _)| score > *old) {
            best = Some((score, url));
        }
    }
    (best.map(|(_, url)| url), name)
}

fn dimensions(w: u32, h: u32) -> bool {
    w.min(h) >= 16 && w.max(h) <= 1024 && w.max(h) <= 2 * w.min(h)
}

pub(super) fn valid_image(bytes: &[u8]) -> bool {
    if bytes.len() > MAX_BYTES || bytes.len() < 32 {
        return false;
    }
    let Ok(format) = image::guess_format(bytes) else {
        return false;
    };
    match format {
        ImageFormat::Png if bytes.ends_with(b"\0\0\0\0IEND\xaeB`\x82") => {}
        ImageFormat::Ico => {
            let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
            let end = 6 + 16 * count;
            if !(1..=64).contains(&count) || end > bytes.len() {
                return false;
            }
            for entry in bytes[6..end].as_chunks::<16>().0 {
                let size = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
                let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
                if offset < end
                    || size < 40
                    || offset.checked_add(size).is_none_or(|n| n > bytes.len())
                {
                    return false;
                }
            }
        }
        ImageFormat::Jpeg if bytes.ends_with(&[0xff, 0xd9]) => {}
        ImageFormat::WebP
            if u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize == bytes.len() - 8 => {}
        _ => return false,
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(12 << 20);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    reader.decode().is_ok_and(|image| {
        dimensions(image.width(), image.height())
            && (!image.color().has_alpha()
                || image.into_rgba8().pixels().any(|pixel| pixel[3] != 0))
    })
}

pub(super) fn safe_validators(v: &Validators) -> bool {
    [&v.etag, &v.last_modified]
        .into_iter()
        .flatten()
        .all(|s| !s.is_empty() && s.len() <= 512 && s.bytes().all(|b| (32..127).contains(&b)))
}

struct Search<'a> {
    domain: &'a str,
    client: &'a Client<'a>,
    allowed: &'a (dyn Fn() -> bool + Sync),
    tried: Vec<HttpUrl>,
    unavailable: Vec<String>,
    failed: bool,
    stop: bool,
    /// What the home pages read say the site is called.
    name: Option<String>,
    /// A home page answered.
    home: bool,
}

impl Search<'_> {
    async fn get(
        &mut self,
        mut url: HttpUrl,
        old: Option<&Asset>,
        homepage: bool,
    ) -> Option<(HttpUrl, IconResponse)> {
        let empty = Validators::default();
        for hop in 0..=2 {
            if self.stop
                || !(self.allowed)()
                || self.tried.len() >= MAX_REQUESTS
                || self.tried.contains(&url)
                || self.unavailable.contains(&url.host)
            {
                return None;
            }
            self.tried.push(url.clone());
            // A validator belongs to exactly one URL, never a redirect target.
            let validators = old.filter(|_| hop == 0).map_or(&empty, |a| &a.validators);
            let response = match self.client.icon(&url, validators, homepage).await {
                Ok(response) => response,
                Err(e) => {
                    if e.kind != RuleSetErrorKind::TooLarge {
                        self.failed = true;
                        self.stop = e.reason.code == ReasonCode::KernelPolicyDenied;
                        if matches!(
                            e.kind,
                            RuleSetErrorKind::Connect
                                | RuleSetErrorKind::Tls
                                | RuleSetErrorKind::Timeout
                        ) {
                            self.unavailable.push(url.host);
                        }
                    }
                    return None;
                }
            };
            match response.status {
                200 => return Some((url, response)),
                304 if validators != &empty => return Some((url, response)),
                301 | 302 | 303 | 307 | 308 => {
                    url = link(self.domain, &url, response.location.as_deref()?)?;
                }
                404 | 410 | 204 => return None,
                status => {
                    self.failed = true;
                    if status == 429 {
                        self.stop = true;
                    }
                    return None;
                }
            }
        }
        None
    }

    async fn image(&mut self, url: HttpUrl, old: Option<&Asset>) -> Option<Outcome> {
        let (url, mut response) = self.get(url, old, false).await?;
        if response.status == 304 {
            return Some(Outcome::Unchanged);
        }
        if !safe_validators(&response.validators) {
            response.validators = Validators::default();
        }
        let image = tokio::task::spawn_blocking(move || {
            valid_image(&response.bytes).then(|| Base64::encode_string(&response.bytes))
        })
        .await
        .ok()??;
        Some(Outcome::New(Asset {
            url: url.to_string(),
            image,
            validators: response.validators,
        }))
    }
}

/// The icon and what the site calls itself, by `until`. An icon found
/// without the home page does not go without the name, so that a site has
/// one and a new one is noticed at the next check.
pub(super) async fn fetch(
    domain: &str,
    client: &Client<'_>,
    old: Option<&Asset>,
    allowed: &(dyn Fn() -> bool + Sync),
    until: Instant,
) -> (Outcome, Option<String>) {
    let mut search = Search {
        domain,
        client,
        allowed,
        tried: vec![],
        unavailable: vec![],
        failed: false,
        stop: false,
        name: None,
        home: false,
    };
    let outcome = timeout_at(until, search.icon(old))
        .await
        .unwrap_or(Outcome::Failed);
    let _ = timeout_at(until, search.read_home()).await;
    (outcome, search.name)
}

fn homes(domain: &str) -> impl Iterator<Item = HttpUrl> + use<> {
    ["", "www."]
        .map(|prefix| HttpUrl::parse(&format!("https://{prefix}{domain}/")))
        .into_iter()
        .map(|home| home.expect("validated domain"))
}

impl Search<'_> {
    async fn icon(&mut self, old: Option<&Asset>) -> Outcome {
        if let Some(asset) = old
            && let Some(url) = asset_url(self.domain, &asset.url)
            && let Some(outcome) = self.image(url, old).await
        {
            return outcome;
        }
        for home in homes(self.domain) {
            let touch = home.join("/apple-touch-icon.png").unwrap();
            if let Some(outcome) = self.image(touch, None).await {
                return outcome;
            }
            if let Some(url) = self.page(home.clone()).await
                && let Some(outcome) = self.image(url, None).await
            {
                return outcome;
            }
            let favicon = home.join("/favicon.ico").unwrap();
            if let Some(outcome) = self.image(favicon, None).await {
                return outcome;
            }
        }
        if self.failed {
            Outcome::Failed
        } else {
            Outcome::Missing
        }
    }

    async fn read_home(&mut self) {
        for home in homes(self.domain) {
            if self.home {
                return;
            }
            self.page(home).await;
        }
    }

    /// Reads a home page: the icon it declares, and its name.
    async fn page(&mut self, home: HttpUrl) -> Option<HttpUrl> {
        let start = self.tried.len();
        let (page, response) = self.get(home, None, true).await?;
        self.home = true;
        let (icon, name) = declared(self.domain, &page, &response.bytes, &self.tried);
        // Even an intermediate redirect to a path or query disqualifies
        // the name. Keep the existing, broader rules for icon links.
        if self.tried[start..].iter().all(|url| url.path == "/") {
            // The root and www may describe different services.
            self.name = match (self.name.take(), name) {
                (Some(a), Some(b)) if a != b => None,
                (a, b) => a.or(b),
            };
        }
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_obeys_the_origin_and_size_limits() {
        let domain = "example.org";
        let base = HttpUrl::parse("https://example.org/welcome/").unwrap();
        for href in [
            "http://example.org/x",
            "//attacker.org",
            "https://example.org:81/x",
            "https://user@example.org/",
            "https://example.org.invalid/",
            "//127.0.0.1",
            "https://cdn.example.org/a",
            "data:image/png,xx",
            "a\r\nb",
            "/\\evil.org",
            "#fragment",
        ] {
            assert!(link(domain, &base, href).is_none(), "{href}");
        }
        let html = br#"<!-- <link rel=apple-touch-icon sizes=256x256 href=/comment> -->
        <script>var x='<link rel=apple-touch-icon sizes=512x512 href=/script>';</script>
        <link rel=icon sizes=4294967295x2 href=/overflow>
        <link rel=icon sizes=512x512 href=/normal>
        <link rel=apple-touch-icon href='apple.png?v=1&amp;size=2' sizes=128x128>
        <body><link rel=apple-touch-icon sizes=256x256 href=/body>"#;
        assert_eq!(
            declared(domain, &base, html, &[]).0.unwrap().path,
            "/welcome/apple.png?v=1&size=2"
        );
    }

    #[test]
    fn site_names_require_explicit_unambiguous_head_metadata() {
        let base = HttpUrl::parse("https://www.example.org/").unwrap();
        let name = |html: &str| declared("example.org", &base, html.as_bytes(), &[]).1;
        let claim = "<META content='山海 &amp; River' PROPERTY='OG:site_name'>";
        assert_eq!(
            name(&format!(
                "<!doctype html><html><head><title>Other</title>{claim}</head>"
            ))
            .as_deref(),
            Some("山海 & River")
        );
        let app = "<meta name=application-name content=Example>";
        assert_eq!(
            name(&format!("<head>{app}<body>")).as_deref(),
            Some("Example")
        );
        for html in [
            "<head><title>Example</title></head>".into(),
            format!("<!-- {app} --><head></head>"),
            format!("<head><script>let x = '{app}'</script></head>"),
            format!("<head><noscript>{app}</noscript></head>"),
            format!("<head><template>{app}</template></head>"),
            format!("<head></head><body>{app}"),
            format!("<head><div>{app}</div></head>"),
            format!("var x = '<head>{app}</head>'"),
            format!("<head>{claim}{app}</head>"),
            format!("<head>{app}"),
            format!("<head><meta charset=gbk>{app}</head>"),
            format!("<head><meta http-equiv=refresh content='0; URL=/login'>{app}</head>"),
            "<head><meta name=application-name content=A content=B></head>".into(),
        ] {
            assert_eq!(name(&html), None, "{html}");
        }
        for bad in [
            "",
            "   ",
            "x\ny",
            "x\ty",
            "x\0y",
            "x&#x202e;y",
            "x&#x2066;y",
            "x&#x200B;y",
            "x&#x3164;y",
            "x&#xFEFF;y",
            "x&#xAD;y",
            "&lt;script&gt;",
            "https://example.org/",
            "example.org",
            "me@example.org",
            &"a".repeat(49),
            &"山".repeat(43),
        ] {
            let html = format!("<head><meta property=og:site_name content='{bad}'></head>");
            assert_eq!(name(&html), None, "{bad:?}");
        }
    }

    #[test]
    fn decoding_rejects_invisible_truncated_and_oversized_images() {
        for format in [ImageFormat::Png, ImageFormat::Ico] {
            let encode = |width, alpha| {
                let mut file = Cursor::new(Vec::new());
                image::RgbaImage::from_pixel(width, 32, image::Rgba([5, 2, 1, alpha]))
                    .write_to(&mut file, format)
                    .unwrap();
                file.into_inner()
            };
            let valid = encode(32, 255);
            assert!(valid_image(&valid));
            assert!(!valid_image(&valid[..valid.len() - 1]));
            assert!(!valid_image(&encode(32, 0)));
            assert!(!valid_image(&encode(128, 255)));
            assert!(!valid_image(&encode(1, 255)));
        }
        assert!(!valid_image(&[0; MAX_BYTES + 1]));
        assert!(!valid_image(
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0@\0\0\0@....IDAT.....\0\0\0\0IEND\xaeB`\x82"
        ));
    }
}
