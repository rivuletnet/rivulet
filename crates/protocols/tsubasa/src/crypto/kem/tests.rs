use super::*;
use crate::crypto::{
    HANDSHAKE, Psk, crypto,
    tests::{ID, response},
};
use rivulet_tls::crypto::{MLKEM768_PUBLIC_LEN, x25519, x25519_public};

const PRIVATE: [u8; 32] = [19; 32];

fn psk() -> Psk {
    Psk(Zeroizing::new([7; 32]))
}

// Peer-side schedule from the wire transcript, never the session's keys.
fn transcript(client: &[u8; 32]) -> ([u8; 32], Vec<u8>) {
    let dh = x25519(&PRIVATE, client).unwrap();
    let prk = hmac_sha256(&psk().0[..], &dh);
    let bytes = [client.as_slice(), &x25519_public(&PRIVATE), &[2]].concat();
    (prk, bytes)
}

fn verify_traffic(
    session: &mut Session,
    client: &[u8; 32],
    ek: &[u8],
    ct: &[u8],
    shared: &[u8],
    domain: &[u8],
) {
    assert!(!session.needs_kem());
    assert_eq!(session.id(), ID);
    assert_eq!(session.capabilities(), 0x10001);
    assert!(session.kem_flight().is_err());
    assert!(session.seal(0, &[0xce]).is_err());
    let (prk, bytes) = transcript(client);
    let chain = hmac_sha256(
        &prk,
        &[
            b"tsubasa chain v1|".as_slice(),
            &bytes,
            &0x10001_u64.to_le_bytes(),
            &[1],
        ]
        .concat(),
    );
    let prk2 = hmac_sha256(&chain, shared);
    let hash = sha256(&[domain, ek, ct]);
    let mut rx = expand(&prk2, &[b"tsubasa key c2s pq v1|", &hash]).unwrap();
    let mut tx = expand(&prk2, &[b"tsubasa key s2c pq v1|", &hash]).unwrap();
    let sent = session.seal(0, &[3]).unwrap();
    assert_eq!(unseal(&mut rx, &sent, 1 << 63), [3]);
    let old_phase = seal(&mut tx, 0, &[3]);
    assert!(session.open(&old_phase).is_err());
    let kem = seal(&mut tx, (1 << 63) + 1, &[0x4e]);
    assert!(session.open(&kem).is_err());
    let data = seal(&mut tx, 1 << 63, &[3]);
    assert_eq!(session.open(&data).unwrap(), (0, 0, vec![3]));
    assert!(session.open(&data).is_err());
}

fn seal(key: &mut Aes256Gcm, counter: u64, data: &[u8]) -> Vec<u8> {
    let mut nonce = [0; 12];
    nonce[4..].copy_from_slice(&counter.to_be_bytes());
    let mut packet = vec![0; data.len() + 28];
    let (aad, sealed) = packet.split_at_mut(12);
    aad[..4].copy_from_slice(&ID);
    aad[4..].copy_from_slice(&counter.to_be_bytes());
    key.seal_to(&nonce, data, aad, sealed).unwrap();
    packet
}

fn unseal(key: &mut Aes256Gcm, packet: &[u8], counter: u64) -> Vec<u8> {
    assert_eq!(packet[..4], ID);
    assert_eq!(packet[4..12], counter.to_be_bytes());
    let mut nonce = [0; 12];
    nonce[4..].copy_from_slice(&counter.to_be_bytes());
    let mut plain = vec![0; packet.len() - 28];
    key.open_to(&nonce, &packet[12..], &packet[..12], &mut plain)
        .unwrap();
    plain
}

#[test]
fn exchange_retries_repairs_and_replaces_phase_zero() {
    let (handshake, _) = psk().initiate(false, 0x10009).unwrap();
    let client = &handshake.public;
    let peer = x25519_public(&PRIVATE);
    let reply = |fields: &[u8]| {
        let key = expand(&psk().0, &[HANDSHAKE, client, &peer]).unwrap();
        response(
            &handshake,
            &peer,
            key,
            crate::crypto::now().unwrap(),
            ID,
            fields,
        )
    };
    assert!(handshake.finish(&reply(&[1, 1, 2, 2, 1, 0])).is_err());
    assert!(
        handshake
            .finish(&reply(&[1, 1, 2, 2, 1, 1, 2, 1, 1]))
            .is_err()
    );
    let mut session = handshake
        .finish(&reply(&[1, 1, 2, 2, 3, 17, 0, 1]))
        .unwrap();
    assert!(session.needs_kem());
    assert!(session.seal(0, &[3]).is_err());
    let (prk, bytes) = transcript(client);
    let mut rx = expand(&prk, &[b"tsubasa key c2s v0|", &bytes]).unwrap();
    let mut tx = expand(&prk, &[b"tsubasa key s2c v0|", &bytes]).unwrap();
    let first = session.kem_flight().unwrap();
    assert!((28..=32).contains(&first.len()));
    let mut ek = Vec::new();
    let mut seeds = std::collections::HashSet::new();
    for (i, packet) in first.iter().enumerate() {
        assert!((128..=280).contains(&packet.len()));
        let plain = unseal(&mut rx, packet, i as u64);
        if i < 14 {
            assert_eq!(plain[..4], [KEM, 1, 14, i as u8]);
            assert_eq!(plain[8], 89);
            ek.extend(&plain[9..98]);
        } else {
            assert_eq!(plain[..3], [KEM, 2, 14]);
            assert_eq!(plain[8], 91);
            assert!(seeds.insert(plain[4..8].to_vec()));
        }
    }
    assert!(ek[MLKEM768_PUBLIC_LEN..].iter().all(|&b| b == 0));
    ek.truncate(MLKEM768_PUBLIC_LEN);
    let retry = session.kem_flight().unwrap();
    assert!((15..=19).contains(&retry.len()));
    for (i, packet) in retry.iter().enumerate() {
        let plain = unseal(&mut rx, packet, (first.len() + i) as u64);
        if i == 0 {
            assert_eq!(plain[..4], [KEM, 5, 0, 1]);
        } else {
            assert_eq!(plain[..3], [KEM, 2, 14]);
            assert!(seeds.insert(plain[4..8].to_vec()));
        }
    }

    let (ct, shared) = crypto::mlkem768_encapsulate(&ek).unwrap();
    let mut pieces = [[0; PIECE]; 13];
    for (chunk, piece) in ct.chunks(PIECE).zip(&mut pieces) {
        piece[..chunk.len()].copy_from_slice(chunk);
    }
    let old = seal(&mut tx, 0, &[3]);
    assert!(session.open(&old).is_err());
    assert!(session.kem_receive(&old).is_err());
    let malformed = seal(
        &mut tx,
        1,
        &frame(crate::crypto::OVERHEAD, 3, 13, 13, 0, &pieces[0]),
    );
    assert!(session.kem_receive(&malformed).is_err());
    let coded = frame(
        crate::crypto::OVERHEAD,
        4,
        13,
        0,
        1234,
        &fec::repair(&pieces, 1234),
    );
    let repair = seal(&mut tx, 2, &coded);
    let mut damaged = repair.clone();
    damaged[18] ^= 1;
    assert!(session.kem_receive(&damaged).is_err());
    assert!(!session.kem_receive(&repair).unwrap());
    assert!(session.kem_receive(&repair).is_err());
    assert!(!session.kem_receive(&seal(&mut tx, 3, &coded)).unwrap());
    let partial = session.kem_flight().unwrap();
    assert_eq!(partial.len(), 1);
    assert_eq!(
        unseal(&mut rx, &partial[0], (first.len() + retry.len()) as u64)[..4],
        [KEM, 5, 1, 2]
    );
    // Deliver the remaining pieces out of order. Source 0 is lost.
    for i in (1..13).rev() {
        let packet = seal(
            &mut tx,
            4 + i as u64,
            &frame(crate::crypto::OVERHEAD, 3, 13, i as u8, 0, &pieces[i]),
        );
        assert_eq!(session.kem_receive(&packet).unwrap(), i == 1);
    }
    assert!(session.open(&repair).is_err());
    assert!(session.kem_receive(&repair).is_err());
    verify_traffic(&mut session, client, &ek, &ct, &shared, b"");
}

#[test]
fn hybrid_binds_both_key_shares_and_starts_in_phase_one() {
    let hybrid = psk().hybrid(0x10000).unwrap();
    let (client, ek) = hybrid.public();
    assert!(hybrid.init(91).is_err());
    let mut key = expand(
        &psk().0,
        &[b"tsubasa-handshake-v1|tsubasa-hybrid-v1|init|", client],
    )
    .unwrap();
    for len in [144, 176, 208, 240] {
        let packet = hybrid.init(len).unwrap();
        assert_eq!(packet.len(), len);
        let mut plain = vec![0; len - 28];
        key.open_to(
            packet[..12].try_into().unwrap(),
            &packet[12..],
            &[client.as_slice(), ek].concat(),
            &mut plain,
        )
        .unwrap();
        assert_eq!(plain[8..14], [1, 2, 2, 2, 2, 8]);
        assert_eq!(plain[14..22], 0x10000_u64.to_le_bytes());
    }

    let peer = x25519_public(&PRIVATE);
    let (mut ct, shared) = crypto::mlkem768_encapsulate(ek).unwrap();
    let mut key = expand(
        &psk().0,
        &[
            b"tsubasa-handshake-v1|tsubasa-hybrid-v1|reply|",
            client,
            &peer,
        ],
    )
    .unwrap();
    let mut plain = [0; 28];
    plain[..8].copy_from_slice(&crate::crypto::now().unwrap().to_be_bytes());
    plain[8..12].copy_from_slice(&ID);
    plain[12..20].copy_from_slice(&[1, 1, 2, 2, 3, 0, 0, 1]);
    let mut reply = [0; 56];
    key.seal_to(
        &[0; 12],
        &plain,
        &[peer.as_slice(), &ct].concat(),
        &mut reply[12..],
    )
    .unwrap();
    assert!(hybrid.finish(&peer, &ct, &reply[..55]).is_err());
    assert!(hybrid.finish(&peer, &ct[1..], &reply).is_err());
    ct[10] ^= 1;
    assert!(hybrid.finish(&peer, &ct, &reply).is_err());
    ct[10] ^= 1;
    let mut session = hybrid.finish(&peer, &ct, &reply).unwrap();
    assert!(hybrid.finish(&peer, &ct, &reply).is_err());
    verify_traffic(
        &mut session,
        client,
        ek,
        &ct,
        &shared,
        b"tsubasa-hybrid-v1|",
    );
}
