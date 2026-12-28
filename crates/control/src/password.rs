//! Argon2id password hashes and random tokens. The primitives come from
//! `rivulet_tls::crypto`, the only cryptography entry point.
use rivulet_config::control::PasswordHash;
use rivulet_tls::crypto::{Argon2Params, argon2id_heap, constant_time_eq};

pub(crate) use rivulet_tls::crypto::random;

/// Memory cost of new hashes in KiB (the OWASP minimum for Argon2id).
pub const DEFAULT_MEMORY_KIB: u32 = 19 * 1024;
/// Passes of new hashes.
pub const DEFAULT_TIME: u32 = 2;
/// Lanes of new hashes.
pub const DEFAULT_LANES: u32 = 1;
const SALT_LEN: usize = 16;
const HASH_LEN: usize = 32;

fn derive(password: &[u8], hash: &PasswordHash, out: &mut [u8]) -> bool {
    let params = Argon2Params {
        time: hash.time,
        memory_kib: hash.memory_kib,
        lanes: hash.lanes,
    };
    argon2id_heap(password, &hash.salt, params, out).is_ok()
}

/// Hashes `password` with a fresh salt and the default cost, returning the
/// PHC string for the configuration.
pub fn hash_password(password: &str) -> String {
    hash_password_with(password, DEFAULT_MEMORY_KIB, DEFAULT_TIME, DEFAULT_LANES)
        .expect("default Argon2 parameters are valid")
}

/// Hashes `password` with a fresh salt and the given cost, or `None` when
/// the configuration would not accept the parameters. Low costs are for tests.
pub fn hash_password_with(
    password: &str,
    memory_kib: u32,
    time: u32,
    lanes: u32,
) -> Option<String> {
    let mut salt = vec![0; SALT_LEN];
    random(&mut salt);
    let mut hash = PasswordHash {
        memory_kib,
        time,
        lanes,
        salt,
        hash: vec![0; HASH_LEN],
    };
    let mut out = vec![0; HASH_LEN];
    if !derive(password.as_bytes(), &hash, &mut out) {
        return None;
    }
    hash.hash = out;
    let phc = hash.to_string();
    // Only hand out what the configuration accepts.
    PasswordHash::parse(&phc).ok().map(|_| phc)
}

/// Whether `password` matches `hash`, comparing in constant time.
pub fn verify_password(password: &str, hash: &PasswordHash) -> bool {
    let mut out = vec![0; hash.hash.len()];
    derive(password.as_bytes(), hash, &mut out) && constant_time_eq(&out, &hash.hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_and_verify() {
        let phc = hash_password("correct horse");
        assert!(phc.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{phc}");
        let hash = PasswordHash::parse(&phc).unwrap();
        assert!(verify_password("correct horse", &hash));
        assert!(!verify_password("correct horse ", &hash));
        assert_ne!(hash_password("correct horse"), phc, "salts differ");
    }

    #[test]
    fn reference_vector() {
        // From the Argon2 reference implementation's test suite.
        let hash = PasswordHash::parse(
            "$argon2id$v=19$m=256,t=2,p=1$c29tZXNhbHQ$nf65EOgLrQMR/uIPnA4rEsF5h7TKyQwu9U1bMCHGi/4",
        )
        .unwrap();
        assert!(verify_password("password", &hash));
        assert!(!verify_password("passwore", &hash));
    }

    #[test]
    fn custom_cost() {
        let phc = hash_password_with("pw", 8, 1, 1).unwrap();
        assert!(phc.starts_with("$argon2id$v=19$m=8,t=1,p=1$"), "{phc}");
        assert!(verify_password("pw", &PasswordHash::parse(&phc).unwrap()));
        assert!(hash_password_with("pw", 4, 1, 1).is_none());
    }
}
