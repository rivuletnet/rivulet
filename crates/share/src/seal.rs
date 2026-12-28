//! A configuration as a text that means nothing without its passphrase:
//!
//! ```text
//! rivulet-share:<base64url>.
//! ```
//!
//! The bytes are a version, the salt, and the deflated JSON of [`Opened`]
//! under ChaCha20-Poly1305 with a key Argon2id makes of the passphrase and
//! the salt. The key serves this one text, so its nonce is zero. The full
//! stop at the end tells a text cut off on its way from a wrong passphrase.
use crate::{LONGEST_TEXT, clean_name};
use base64ct::{Base64UrlUnpadded, Encoding};
use rivulet_tls::crypto::{self, Argon2Params, ChaCha20Poly1305};
use serde::{Deserialize, Serialize};
use std::fmt;

/// What a sealed text begins with.
pub const MARK: &str = "rivulet-share:";
const VERSION: u8 = rivulet_config::structure::PROFILE_FORMAT;
const SALT: usize = 16;
const TAG: usize = 16;
const NONCE: [u8; 12] = [0; 12];
/// The recommendation of OWASP; the passphrase alone has 59 bits.
const COST: Argon2Params = Argon2Params {
    time: 2,
    memory_kib: 19 << 10,
    lanes: 1,
};
/// Without letters and digits that look alike.
const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
const LETTERS: usize = 12;

/// A sealed configuration.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sealed {
    /// What opens it, to be told apart from it: `k7mp-3xqd-9rwt`.
    pub passphrase: String,
    /// What is sent.
    pub text: String,
}

impl fmt::Debug for Sealed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sealed")
    }
}

/// What was sealed.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    /// The configuration's name where it came from; can be empty.
    pub name: String,
    /// The configuration.
    pub text: String,
}

impl fmt::Debug for Opened {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Opened")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// Why a sealed text was not opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum Unopened {
    /// There is no sealed configuration in the text.
    #[error("there is no shared configuration in this text")]
    Absent,
    /// Some of it is missing.
    #[error("the shared configuration is not complete")]
    Incomplete,
    /// It takes a newer version to read.
    #[error("a newer version made this shared configuration, update Rivulet to open it")]
    Newer,
    /// The passphrase is another one.
    #[error("the passphrase does not open this shared configuration")]
    Passphrase,
}

fn key(passphrase: &str, salt: &[u8]) -> [u8; 32] {
    // As told on the phone, or typed with whatever a keyboard makes of it.
    let letters: Vec<u8> = passphrase
        .bytes()
        .filter(u8::is_ascii_alphanumeric)
        .map(|b| b.to_ascii_lowercase())
        .collect();
    let mut key = [0; 32];
    crypto::argon2id_heap(&letters, salt, COST, &mut key).expect("constant parameters");
    key
}

fn passphrase() -> String {
    let mut out = String::with_capacity(LETTERS + 2);
    let mut byte = [0];
    let fair = 256 - 256 % ALPHABET.len();
    for at in 0..LETTERS {
        if at > 0 && at % 4 == 0 {
            out.push('-');
        }
        loop {
            crypto::random(&mut byte);
            if usize::from(byte[0]) < fair {
                break;
            }
        }
        out.push(char::from(ALPHABET[usize::from(byte[0]) % ALPHABET.len()]));
    }
    out
}

/// Seals a configuration under a passphrase made for it.
pub fn seal(name: &str, text: &str) -> Sealed {
    seal_version(name, text, VERSION)
}

fn seal_version(name: &str, text: &str, version: u8) -> Sealed {
    let passphrase = passphrase();
    let what = Opened {
        name: clean_name(name),
        text: text.to_owned(),
    };
    let mut body =
        miniz_oxide::deflate::compress_to_vec(&serde_json::to_vec(&what).expect("two strings"), 9);
    let mut bytes = vec![version];
    bytes.resize(1 + SALT, 0);
    crypto::random(&mut bytes[1..]);
    let mut aead = ChaCha20Poly1305::new(&key(&passphrase, &bytes[1..]));
    let tag = aead.seal_in_place(&NONCE, &mut body, &bytes);
    bytes.extend(body);
    bytes.extend(tag);
    Sealed {
        passphrase,
        text: format!("{MARK}{}.", Base64UrlUnpadded::encode_string(&bytes)),
    }
}

/// The sealed configuration in a text, which can be a whole chat message
/// and broken into lines.
pub fn find(text: &str) -> Option<&str> {
    let text = &text[text.find(MARK)?..];
    Some(text.find('.').map_or(text, |end| &text[..=end]))
}

/// Opens the sealed configuration in `text` ([`find`]).
pub fn open(text: &str, passphrase: &str) -> Result<Opened, Unopened> {
    let sealed = find(text).ok_or(Unopened::Absent)?;
    let encoded: String = sealed[MARK.len()..]
        .strip_suffix('.')
        .ok_or(Unopened::Incomplete)?
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let bytes = Base64UrlUnpadded::decode_vec(&encoded).map_err(|_| Unopened::Incomplete)?;
    if bytes.first().is_some_and(|version| *version > VERSION) {
        return Err(Unopened::Newer);
    }
    if bytes.len() < 1 + SALT + TAG || bytes[0] == 0 {
        return Err(Unopened::Incomplete);
    }
    let (head, body) = bytes.split_at(1 + SALT);
    let (body, tag) = body.split_at(body.len() - TAG);
    let mut body = body.to_vec();
    ChaCha20Poly1305::new(&key(passphrase, &head[1..]))
        .open_in_place(&NONCE, &mut body, tag.try_into().expect("its length"), head)
        .map_err(|_| Unopened::Passphrase)?;
    // JSON can take six bytes for one.
    let json = miniz_oxide::inflate::decompress_to_vec_with_limit(&body, LONGEST_TEXT * 6)
        .map_err(|_| Unopened::Incomplete)?;
    let mut opened: Opened = serde_json::from_slice(&json).map_err(|_| Unopened::Incomplete)?;
    opened.name = clean_name(&opened.name);
    opened.text = rivulet_config::structure::prerelease::received(opened.text, head[0]);
    Ok(opened)
}

#[cfg(test)]
#[path = "../../core/tests/support/damage.rs"]
mod damage;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_original_shares_upgrade_private_spellings() {
        let text = r#"{/*note*/"groups":[{"subscriptions":["s"],"exclude":"slow"}]}"#;
        let original = seal_version("a", text, 1);
        let opened = open(&original.text, &original.passphrase).unwrap();
        assert!(opened.text.contains("/*note*/"));
        assert_eq!(
            rivulet_config::structure::document(&opened.text).unwrap()["groups"][0],
            serde_json::json!({"members":[{"subscription":"s","exclude":"slow"}]})
        );
        let current = seal("a", text);
        assert_eq!(open(&current.text, &current.passphrase).unwrap().text, text);
        let future = seal_version("a", text, VERSION + 1);
        assert_eq!(open(&future.text, "").unwrap_err(), Unopened::Newer);
    }

    #[test]
    fn what_is_sealed_opens_from_a_chat_message() {
        let text = "{ // 注释\n \"nodes\": [] }".repeat(50);
        let sealed = seal("日常", &text);
        assert!(sealed.text.len() < 300, "deflated: {}", sealed.text.len());
        let (head, tail) = sealed.text.split_at(100);
        let message = format!("复制整段，在「导入」里粘贴。\n{head}\n  {tail} 看到了吗");
        let typed = format!(" {} ", sealed.passphrase.to_uppercase().replace('-', " "));
        let opened = open(&message, &typed).unwrap();
        assert_eq!((opened.name.as_str(), opened.text), ("日常", text));
    }

    /// A message with something wrong in it, and a sealed one that was never
    /// a configuration: whoever sends it knows the passphrase.
    #[test]
    fn damaged_messages_do_not_open() {
        let sealed = seal("a", "{}");
        let mut damage = damage::Damage::new(5);
        for _ in 0..20 {
            let bytes = damage.of(sealed.text.as_bytes());
            let _ = open(&String::from_utf8_lossy(&bytes), &sealed.passphrase);
        }
        let deflated = |bytes: &[u8]| miniz_oxide::deflate::compress_to_vec(bytes, 1);
        let salt = [0; SALT];
        for mut body in [
            damage.noise(200),
            // Far more than it takes itself.
            deflated(&vec![b' '; LONGEST_TEXT * 7]),
            deflated(&vec![b'['; 1 << 20]),
        ] {
            let head = [&[VERSION][..], &salt].concat();
            let tag =
                ChaCha20Poly1305::new(&key("aaaa", &salt)).seal_in_place(&NONCE, &mut body, &head);
            let bytes = [head, body, tag.to_vec()].concat();
            let text = format!("{MARK}{}.", Base64UrlUnpadded::encode_string(&bytes));
            assert!(matches!(open(&text, "aaaa"), Err(Unopened::Incomplete)));
        }
    }

    #[test]
    fn a_passphrase_is_new_each_time_and_easy_to_tell() {
        let (a, b) = (seal("a", "{}"), seal("a", "{}"));
        assert_ne!(a.passphrase, b.passphrase);
        assert_eq!(a.passphrase.len(), 14);
        assert!(
            a.passphrase
                .split('-')
                .all(|part| part.len() == 4 && part.bytes().all(|b| ALPHABET.contains(&b)))
        );
    }

    #[test]
    fn says_why_it_does_not_open() {
        let sealed = seal("a", "{}");
        let with = |text: &str| open(text, &sealed.passphrase).unwrap_err();
        assert_eq!(
            open(&sealed.text, "nope").unwrap_err(),
            Unopened::Passphrase
        );
        assert_eq!(with("{\"nodes\": []}"), Unopened::Absent);
        assert_eq!(with(&sealed.text[..60]), Unopened::Incomplete);
        assert_eq!(with("rivulet-share:AQ."), Unopened::Incomplete);
        assert_eq!(with("rivulet-share:."), Unopened::Incomplete);
        assert_eq!(with(&sealed.text.replacen(":A", ":C", 1)), Unopened::Newer);
    }

    #[test]
    fn neither_name_nor_passphrase_is_in_what_is_sent_or_logged() {
        let sealed = seal("secret-name", "{}");
        assert!(!sealed.text.contains("secret") && !sealed.text.contains(&sealed.passphrase));
        assert_eq!(format!("{sealed:?}"), "Sealed");
    }
}
