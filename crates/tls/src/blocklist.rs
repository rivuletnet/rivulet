//! Chromium's built-in public key blocklist.
//!
//! Chromium rejects a certificate path when any certificate in it, the root
//! included, has a SubjectPublicKeyInfo whose SHA-256 is on the list
//! (net/cert/internal/revocation_checker.cc:335-395, fed by
//! net/cert/crl_set.cc:286-299 from net/cert/cert_verify_proc_blocklist.inc).
//! The hash covers the SPKI exactly as encoded in the certificate.
use boring::{
    nid::Nid,
    stack::StackRef,
    x509::{X509, X509Ref},
};

#[path = "data/blocklist.rs"]
mod data;

/// The generated blocklist, sorted.
pub(crate) const SPKIS: &[[u8; 32]] = data::SPKIS;

/// One DER TLV split off the front of an input: (tag, whole TLV, contents,
/// the rest of the input).
type Tlv<'a> = (u8, &'a [u8], &'a [u8], &'a [u8]);

fn tlv(input: &[u8]) -> Option<Tlv<'_>> {
    let (&tag, rest) = input.split_first()?;
    let (&first, mut rest) = rest.split_first()?;
    let len = if first < 0x80 {
        usize::from(first)
    } else {
        let n = usize::from(first & 0x7f);
        if n == 0 || n > 4 {
            return None;
        }
        let (bytes, tail) = rest.split_at_checked(n)?;
        rest = tail;
        bytes.iter().fold(0, |len, &b| (len << 8) | usize::from(b))
    };
    let header = input.len() - rest.len();
    let (contents, rest) = rest.split_at_checked(len)?;
    Some((tag, &input[..header + len], contents, rest))
}

/// The SubjectPublicKeyInfo TLV of a DER certificate.
pub(crate) fn spki(certificate: &[u8]) -> Option<&[u8]> {
    const SEQUENCE: u8 = 0x30;
    let (SEQUENCE, _, cert, _) = tlv(certificate)? else {
        return None;
    };
    let (SEQUENCE, _, tbs, _) = tlv(cert)? else {
        return None;
    };
    let mut rest = tbs;
    // Optional [0] version, then serial, signature, issuer, validity, subject.
    if rest.first() == Some(&0xa0) {
        rest = tlv(rest)?.3;
    }
    for _ in 0..5 {
        rest = tlv(rest)?.3;
    }
    match tlv(rest)? {
        (SEQUENCE, spki, _, _) => Some(spki),
        _ => None,
    }
}

fn name(cert: &X509Ref) -> String {
    let subject = cert.subject_name();
    [Nid::COMMONNAME, Nid::ORGANIZATIONNAME]
        .into_iter()
        .find_map(|nid| subject.entries_by_nid(nid).next())
        .and_then(|entry| entry.data().as_utf8().ok())
        .map_or_else(|| "(no subject name)".to_owned(), |n| n.to_string())
}

/// Describes the first certificate of `chain` whose public key is on
/// `blocked` (sorted), or `None` if none is.
pub(crate) fn find(chain: &StackRef<X509>, blocked: &[[u8; 32]]) -> Option<String> {
    chain.iter().find_map(|cert| {
        let der = cert.to_der().ok()?;
        let hash = boring::sha::sha256(spki(&der)?);
        blocked.binary_search(&hash).ok()?;
        Some(format!(
            "certificate \"{}\" (SHA-256 {}) has a public key on Chromium's blocklist",
            name(cert),
            hex(&boring::sha::sha256(&der))
        ))
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use boring::{
        asn1::Asn1Time,
        ec::{EcGroup, EcKey},
        hash::MessageDigest,
        pkey::PKey,
        x509::X509Name,
    };

    #[test]
    fn the_generated_list_is_sorted_and_has_the_emudhra_intermediates() {
        assert!(SPKIS.windows(2).all(|w| w[0] < w[1]));
        // Added by naiveproxy v154.0.8037.49-5 ("Block compromised eMudhra
        // intermediates").
        let emudhra = [
            0x49, 0xdd, 0x35, 0x3d, 0xc2, 0xb9, 0x19, 0xa3, 0x77, 0x06, 0x45, 0x11, 0x7d, 0x0e,
            0x60, 0xc1, 0x61, 0x15, 0xe7, 0xd1, 0xbc, 0x25, 0x9e, 0xef, 0xe7, 0x34, 0xb0, 0x0e,
            0xa4, 0x34, 0xfe, 0x5f,
        ];
        assert!(SPKIS.binary_search(&emudhra).is_ok());
    }

    #[test]
    fn extracts_the_encoded_public_key() {
        let key = PKey::from_ec_key(
            EcKey::generate(&EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap()).unwrap(),
        )
        .unwrap();
        let mut name = X509Name::builder().unwrap();
        name.append_entry_by_text("CN", "spki.test").unwrap();
        let name = name.build();
        let mut x = X509::builder().unwrap();
        x.set_version(2).unwrap();
        x.set_subject_name(&name).unwrap();
        x.set_issuer_name(&name).unwrap();
        x.set_pubkey(&key).unwrap();
        x.set_not_before(&Asn1Time::from_unix(1).unwrap()).unwrap();
        x.set_not_after(&Asn1Time::from_unix(2).unwrap()).unwrap();
        x.sign(&key, MessageDigest::sha256()).unwrap();
        let der = x.build().to_der().unwrap();
        assert_eq!(spki(&der).unwrap(), key.public_key_to_der().unwrap());
        assert_eq!(spki(&der[..der.len() - 1]), None);
        assert_eq!(spki(b"\x30\x00"), None);
    }
}
