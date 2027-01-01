use super::*;

pub(super) const ID: [u8; 4] = 0xdead_beef_u32.to_be_bytes();

pub(super) fn response(
    handshake: &Handshake,
    peer: &[u8; 32],
    mut key: Aes256Gcm,
    timestamp: u64,
    id: [u8; 4],
    fields: &[u8],
) -> Vec<u8> {
    handshake
        .obfs
        .encode(128, |packet| {
            packet[..32].copy_from_slice(peer);
            let (nonce, sealed) = packet[32..].split_first_chunk_mut::<12>().unwrap();
            random(nonce);
            let mut plain = [0; 68];
            plain[..8].copy_from_slice(&timestamp.to_be_bytes());
            plain[8..12].copy_from_slice(&id);
            plain[12..][..fields.len()].copy_from_slice(fields);
            key.seal_to(nonce, &plain, peer, sealed).unwrap();
            Ok(())
        })
        .unwrap()
}

// Generated independently with Python cryptography's Argon2id, X25519,
// HKDF, AESGCM and AES-CTR. Client and server private keys are 0x11 and
// 0x22 repeated 32 times. The timestamp and handshake nonce vary per run.
#[test]
fn known_response_key_and_wire_packets() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Psk>();
    let psk = Psk::derive("rivulet-test").unwrap();
    let peer = crypto::x25519_public(&[0x22; 32]);
    let key = b"\x6d\x64\x6a\x6a\xa1\x33\x54\xd6\xbd\xd2\x71\xc9\x35\x58\xdf\x7f\
                \x2d\x31\x5d\xe5\x89\xaf\x37\x16\xba\xe7\x2c\xc4\xea\x78\x0a\xe3";
    let client = b"\xde\xad\xbe\xef\x0f\x00\x00\x00\x00\x00\x00\x00\xa2\x99\xdd\xe1\
                \xea\x57\xc8\xe2\x52\xb5\xd5\x0e\x01\xf5\x50\x5f\xd9";
    let server = b"\xde\xad\xbe\xef\x0d\x00\x00\x00\x07\x5b\xcd\x15\xfa\xcc\xbc\x67\
                \xd9\xde\xec\x07\x07\x18\xa9\xc9\x34\x0a\xf8\x57\xbd";
    let wrapped = b"\x17\x03\x03\x00\x29\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\
                \x0b\x0c\x70\x88\x9d\x8c\x38\xc3\x34\x37\xe0\xb9\x7d\xb2\x0e\x34\
                \x6b\xa7\xd3\xb1\xdf\xa0\x0e\xb9\x5a\x18\xb2\xf0\xf0\x2f";
    for obfs in [false, true] {
        let handshake = Handshake {
            psk: psk.0.clone(),
            offered: 0,
            private: Mutex::new(Some(Zeroizing::new([0x11; 32]))),
            public: crypto::x25519_public(&[0x11; 32]),
            obfs: Obfs::new(&psk.0, obfs).unwrap(),
        };
        let packet = response(
            &handshake,
            &peer,
            Aes256Gcm::new(key).unwrap(),
            now().unwrap(),
            ID,
            &[99, 1, 0, 1, 1, 2, 2, 2, 1, 0x80],
        );
        let mut session = handshake.finish(&packet).unwrap();
        assert!(handshake.finish(&packet).is_err());
        let sent = session.seal(15, &[3]).unwrap();
        assert_eq!(handshake.obfs.decode(&sent).unwrap().as_ref(), client);
        let received: &[u8] = if obfs { wrapped } else { server };
        for i in 0..received.len() {
            assert!(session.open(&received[..i]).is_err());
        }
        assert_eq!(session.open(received).unwrap(), (13, 123456789, vec![3]));
        assert!(session.open(received).is_err());
    }
}

#[test]
fn fresh_inits_announce_only_v2() {
    let psk = Psk(Zeroizing::new([5; 32]));
    let mut previous = [0; 32];
    for obfs in [true, false] {
        let (handshake, packet) = psk.initiate(obfs, 0).unwrap();
        let init = handshake.obfs.decode(&packet).unwrap();
        assert!((128..=280).contains(&init.len()));
        assert_eq!(&init[..4], &[0; 4]);
        let public = &init[4..36];
        assert_ne!(public, previous);
        previous.copy_from_slice(public);
        let key = hmac_sha256(
            &psk.0[..],
            &[b"tsubasa-handshake-v1|".as_slice(), public, &[1]].concat(),
        );
        let mut plain = vec![0; init.len() - 64];
        Aes256Gcm::new(&key)
            .unwrap()
            .open_to(
                init[36..48].try_into().unwrap(),
                &init[48..],
                public,
                &mut plain,
            )
            .unwrap();
        assert!(u64::from_be_bytes(plain[..8].try_into().unwrap()).abs_diff(now().unwrap()) <= 120);
        assert_eq!(&plain[8..14], &[1, 2, 2, 2, 2, 8]);
        assert!(plain[14..].iter().all(|&b| b == 0));
    }
}

#[test]
fn bad_responses_do_not_consume_the_handshake() {
    let psk = Psk(Zeroizing::new([7; 32]));
    let (handshake, _) = psk.initiate(true, 0).unwrap();
    let reply = |peer: &[u8; 32], time, id, fields: &[u8]| {
        let key = expand(&psk.0, &[HANDSHAKE, &handshake.public, peer]).unwrap();
        response(&handshake, peer, key, time, id, fields)
    };
    let peer = crypto::x25519_public(&[9; 32]);
    let time = now().unwrap();
    let v2 = &[1, 1, 2];
    for packet in [
        reply(&[0; 32], time, ID, v2),
        reply(&peer, 0, ID, v2),
        reply(&peer, u64::MAX, ID, v2),
        reply(&peer, time, [0; 4], &[1, 2, 1, 1]),
        reply(&peer, time, ID, &[]),
        reply(&peer, time, ID, &[1, 1, 1]),
        reply(&peer, time, ID, &[1, 1, 2, 1, 1, 2]),
        reply(&peer, time, ID, &[1, 1, 2, 99, 255]),
        reply(&peer, time, ID, &[1, 1, 2, 0, 99]),
    ] {
        assert!(handshake.finish(&packet).is_err());
    }
    let mut packet = reply(&peer, time, ID, v2);
    for i in 0..packet.len() {
        assert!(handshake.finish(&packet[..i]).is_err());
    }
    let (other, _) = psk.initiate(true, 0).unwrap();
    assert!(other.finish(&packet).is_err());
    packet[80] ^= 1;
    assert!(handshake.finish(&packet).is_err());
    packet[80] ^= 1;
    handshake.finish(&packet).unwrap();
}

#[test]
fn authentication_precedes_replay_and_counters_are_per_path() {
    let mut session = Session {
        id: ID,
        capabilities: 0,
        kem: None,
        send: Aes256Gcm::new(&[2; 32]).unwrap(),
        recv: Aes256Gcm::new(&[2; 32]).unwrap(),
        next: [0; PATHS],
        received: Default::default(),
        obfs: Obfs::new(&[0; 32], false).unwrap(),
    };
    assert!(session.seal(0, &[]).is_err());
    let first = session.seal(0, &[3]).unwrap();
    let second = session.seal(0, &[3]).unwrap();
    let other = session.seal(1, &[3]).unwrap();
    for (index, mask) in [(0, 1), (4, 0x80), (4, 16), (5, 1), (12, 1), (28, 1)] {
        let mut bad = first.clone();
        bad[index] ^= mask;
        assert!(session.open(&bad).is_err());
    }
    assert_eq!(session.open(&second).unwrap(), (0, 1, vec![3]));
    assert_eq!(session.open(&first).unwrap(), (0, 0, vec![3]));
    assert!(session.open(&first).is_err());
    assert_eq!(session.open(&other).unwrap(), (1, 0, vec![3]));
    assert!(session.seal(16, &[3]).is_err());
    session.next[0] = NUMBER_LIMIT - 1;
    let last = session.seal(0, &[3]).unwrap();
    assert_eq!(session.open(&last).unwrap(), (0, NUMBER_LIMIT - 1, vec![3]));
    assert!(session.seal(0, &[3]).is_err());
    assert!(session.open(&second).is_err());
    assert!(session.seal(1, &[3]).is_ok());
}

impl Psk {
    pub(crate) fn test_reply(&self, init: &[u8], capabilities: u64) -> Vec<u8> {
        assert_eq!(&init[..4], &[0; 4]);
        let responder = self.handshake(false, capabilities).unwrap();
        let peer = &responder.public;
        let key = expand(&self.0, &[HANDSHAKE, &init[4..36], peer]).unwrap();
        let mut fields = vec![1, 1, VERSION, 2, 8];
        fields.extend(capabilities.to_le_bytes());
        response(&responder, peer, key, now().unwrap(), ID, &fields)
    }
}

// Loopback peer for tunnel tests. Use the public key from the actual init,
// so another attempt's response cannot accidentally win the race.
impl Psk {
    pub(crate) fn test_peer(&self, init: &[u8]) -> (Vec<u8>, Session) {
        self.test_peer_with_caps(init, 0)
    }

    pub(crate) fn test_peer_with_caps(&self, init: &[u8], caps: u64) -> (Vec<u8>, Session) {
        let client: &[u8; 32] = init[4..36].try_into().unwrap();
        let (private, public) = crypto::x25519_keypair();
        let key = expand(&self.0, &[HANDSHAKE, client, &public]).unwrap();
        let mut fields = vec![1, 1, VERSION, 2, 8];
        fields.extend(caps.to_le_bytes());
        let reply = response(
            &self.handshake(false, 0).unwrap(),
            &public,
            key,
            now().unwrap(),
            ID,
            &fields,
        );
        let dh = crypto::x25519(&private, client).unwrap();
        let prk = hmac_sha256(&self.0[..], &dh);
        let traffic = |label: &[u8]| expand(&prk, &[label, client, &public, &[VERSION]]).unwrap();
        (
            reply,
            Session {
                id: ID,
                capabilities: caps,
                kem: None,
                send: traffic(b"tsubasa key s2c v0|"),
                recv: traffic(b"tsubasa key c2s v0|"),
                next: [0; PATHS],
                received: Default::default(),
                obfs: Obfs::new(&self.0, false).unwrap(),
            },
        )
    }
}

// Independent AES-GCM and AES-256 mask vectors. The nonce includes bit
// 24 of the packet number, while the authenticated header omits it.
#[test]
fn short_nonce_reconstruction_survives_wrap_reordering_and_forgery() {
    for wrapped in [false, true] {
        let mut session = Session {
            id: [0x11, 0x22, 0x33, 0x44],
            capabilities: SHORT | PQ,
            kem: None,
            send: Aes256Gcm::new(&[2; 32]).unwrap(),
            recv: Aes256Gcm::new(&[2; 32]).unwrap(),
            next: [0; PATHS],
            received: Default::default(),
            obfs: Obfs::new(&[0; 32], wrapped).unwrap(),
        };
        session.next[3] = 0xff_fffe;
        let late = session.seal(3, &[3]).unwrap();
        session.next[3] = 0x100_0002;
        let packet = session.seal(3, &[3]).unwrap();
        let header = if wrapped {
            [0x5a, 0xb6, 0x0d, 0x3c, 0x25, 0x00, 0x6f, 0xcc]
        } else {
            [0x11, 0x22, 0x33, 0x44, 0x83, 0, 0, 2]
        };
        assert_eq!(packet[..8], header);
        assert_eq!(
            packet[8..],
            [
                0x7f, 0x7a, 0x27, 0xdd, 0xf8, 0x32, 0xff, 0x67, 0x35, 0x7f, 0x5d, 0x3e, 0x99, 0x78,
                0x4e, 0x18, 0xbd
            ]
        );
        assert!(session.open(&packet).is_err());
        assert!(session.received[3].is_none());
        session.received[3]
            .get_or_insert_default()
            .accept(0xff_ffff);
        let mut forged = packet.clone();
        forged[5] ^= 0x70;
        assert!(session.open(&forged).is_err());
        assert_eq!(session.received[3].as_ref().unwrap().next(), 0x100_0000);
        let prefixed = [&[23, 3, 3, 0, 25][..], &packet].concat();
        assert_eq!(
            session
                .open(if wrapped { &prefixed } else { &packet })
                .unwrap(),
            (3, 0x100_0002, vec![3])
        );
        assert!(session.open(&packet).is_err());
        assert_eq!(session.open(&late).unwrap(), (3, 0xff_fffe, vec![3]));
        let other = session.seal(2, &[3]).unwrap();
        assert_eq!(session.open(&other).unwrap(), (2, 0, vec![3]));
        for i in 0..packet.len() {
            assert!(session.open(&packet[..i]).is_err());
        }
    }
}

#[test]
fn short_phase_zero_key_exchange_keeps_the_handshake_size_range() {
    let psk = Psk(Zeroizing::new([7; 32]));
    let (handshake, init) = psk.initiate(false, PQ | SHORT).unwrap();
    let mut session = handshake
        .finish(&psk.test_reply(&init, PQ | SHORT))
        .unwrap();
    for (i, packet) in session.kem_flight().unwrap().iter().enumerate() {
        assert!((128..=280).contains(&packet.len()));
        assert_eq!(&packet[4..8], &(i as u32).to_be_bytes());
    }
}
