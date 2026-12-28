//! Local HTTPS server identity for download tests.
use boring::{
    asn1::Asn1Time,
    bn::BigNum,
    ec::{EcGroup, EcKey},
    hash::MessageDigest,
    nid::Nid,
    pkey::{PKey, Private},
    x509::{
        X509, X509Name,
        extension::{BasicConstraints, KeyUsage, SubjectAlternativeName},
    },
};

fn key() -> PKey<Private> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap()
}
fn cert(key: &PKey<Private>, issuer: Option<(&X509, &PKey<Private>)>) -> X509 {
    let mut name = X509Name::builder().unwrap();
    name.append_entry_by_text(
        "CN",
        if issuer.is_none() {
            "Test CA"
        } else {
            "rules.test"
        },
    )
    .unwrap();
    let name = name.build();
    let mut x = X509::builder().unwrap();
    x.set_version(2).unwrap();
    let serial = BigNum::from_u32(if issuer.is_some() { 2 } else { 1 })
        .unwrap()
        .to_asn1_integer()
        .unwrap();
    x.set_serial_number(&serial).unwrap();
    x.set_subject_name(&name).unwrap();
    x.set_issuer_name(issuer.map_or(&*name, |(ca, _)| ca.subject_name()))
        .unwrap();
    x.set_pubkey(key).unwrap();
    x.set_not_before(&Asn1Time::from_unix(1).unwrap()).unwrap();
    x.set_not_after(&Asn1Time::days_from_now(1).unwrap())
        .unwrap();
    if let Some((ca, _)) = issuer {
        let san = SubjectAlternativeName::new()
            .ip("127.0.0.1")
            .dns("example.org")
            .dns("www.example.org")
            .build(&x.x509v3_context(Some(ca), None))
            .unwrap();
        x.append_extension(&san).unwrap();
    } else {
        x.append_extension(&BasicConstraints::new().critical().ca().build().unwrap())
            .unwrap();
        x.append_extension(&KeyUsage::new().critical().key_cert_sign().build().unwrap())
            .unwrap();
    }
    x.sign(issuer.map_or(key, |(_, k)| k), MessageDigest::sha256())
        .unwrap();
    x.build()
}
/// A CA (PEM) and a server configuration for the test hosts offering `alpn`.
pub fn tls(alpn: &[&[u8]]) -> (Vec<u8>, rivulet_tls::ServerConfig) {
    let ca_key = key();
    let ca = cert(&ca_key, None);
    let leaf_key = key();
    let leaf = cert(&leaf_key, Some((&ca, &ca_key)));
    let server = rivulet_tls::ServerConfig::builder(
        &leaf.to_pem().unwrap(),
        &leaf_key.private_key_to_pem_pkcs8().unwrap(),
    )
    .alpn(alpn)
    .build()
    .unwrap();
    (ca.to_pem().unwrap(), server)
}
