use super::{initial::Packet, *};
use rivulet_tls::crypto::{Aes256Gcm, mlkem768_encapsulate, x25519_keypair};
use std::time::{SystemTime, UNIX_EPOCH};

fn psk() -> Psk {
    Psk(Zeroizing::new([9; 32]))
}

#[test]
fn rfc9001_server_initial() {
    // RFC 9001 Appendix A.3.
    let protected = concat!(
        "cf000000010008f067a5502a4262b5004075c0d95a482cd0991cd25b0aac406a",
        "5816b6394100f37a1c69797554780bb38cc5a99f5ede4cf73c3ec2493a1839b3",
        "dbcba3f6ea46c5b7684df3548e7ddeb9c3bf9c73cc3f3bded74b562bfb19fb84",
        "022f8ef4cdd93795d77d06edbb7aaf2f58891850abbdca3d20398c276456cbc4",
        "2158407dd074ee",
    );
    let mut bytes: Vec<u8> = (0..protected.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&protected[i..i + 2], 16).unwrap())
        .collect();
    let server = Keys::from(initial_secrets(&0x8394c8f03e515708u64.to_be_bytes()).1);
    for n in 0..bytes.len() {
        assert!(Packet::next(&mut &bytes[..n]).is_none());
    }
    let packet = Packet::next(&mut &bytes[..]).unwrap();
    let (pn, plain) = server.open(&packet).unwrap();
    assert_eq!(pn, 1);
    let hello = initial::crypto_prefix(&plain).unwrap();
    assert_eq!(hello.len(), 90);
    assert_eq!(&hello[..6], &[2, 0, 0, 86, 3, 3]);
    bytes[30] ^= 1;
    assert!(
        server
            .open(&Packet::next(&mut &bytes[..]).unwrap())
            .is_none()
    );
}

#[test]
fn client_initial_and_retransmission_reassemble_the_same_hello() {
    let hybrid = psk().hybrid(0).unwrap();
    let hello = client_hello(&hybrid, "example.test", &[], true).unwrap();
    let dcid = [8; 8];
    let client = Keys::from(initial_secrets(&dcid).0);
    let mut pieces = Vec::new();
    for (pn, frames) in initial::flight(&hello, 55)
        .unwrap()
        .into_iter()
        .chain(initial::flight(&hello, 55).unwrap())
        .enumerate()
    {
        let wire = client.seal(&dcid, pn as u8, &frames).unwrap();
        assert_eq!(wire.len(), 1250);
        let packet = Packet::next(&mut &wire[..]).unwrap();
        assert_eq!(packet.destination, dcid);
        assert!(packet.source.is_empty());
        let (number, plain) = client.open(&packet).unwrap();
        assert_eq!(number, pn as u32);
        assert_eq!(plain.len(), if pn == 1 { 1214 } else { 1215 });
        pieces.push(plain);
    }
    assert_eq!(initial::crypto_prefix(&pieces[0]).unwrap(), hello[..55]);
    assert_eq!(
        initial::crypto_prefix(&[&pieces[3][..], &pieces[0]].concat()).unwrap(),
        hello
    );
    assert_eq!(
        initial::crypto_prefix(&[&pieces[1][..], &pieces[2]].concat()).unwrap(),
        hello
    );
    assert!(initial::crypto_prefix(&[6, 0, 1, 33, 6, 0, 1, 34]).is_none());
    assert!(initial::crypto_prefix(&[6, 0xff, 255, 255, 255, 255, 255, 255, 255, 1, 3]).is_none());
    for size in [39, 73, 89] {
        let wire = initial::finished(&dcid, size);
        let mut input = wire.as_slice();
        assert_eq!(wire.len(), size);
        assert_eq!(Packet::next(&mut input).unwrap().destination, dcid);
        assert!(input.is_empty());
    }
}

#[test]
fn tls_carriers_offer_sni_hybrid_and_outer_ech() {
    let hybrid = psk().hybrid(0).unwrap();
    let (pk, ek) = hybrid.public();
    let key = [ek, pk].concat();
    let name = "example.test";
    for (sid, quic) in [(&[][..], true), (&[12; 32][..], false)] {
        let hello = client_hello(&hybrid, name, sid, quic).unwrap();
        assert_eq!(hello[0], 1);
        assert_eq!(
            hello.len() - 4,
            usize::from(u16::from_be_bytes([hello[2], hello[3]]))
        );
        assert_eq!(&hello[39..39 + sid.len()], sid);
        assert!(hello.windows(name.len()).any(|s| s == name.as_bytes()));
        assert!(hello.windows(key.len()).any(|s| s == key));
        let offset = 51 + sid.len();
        let mut exts = &hello[offset..];
        let mut ech = false;
        let mut transport = false;
        while !exts.is_empty() {
            let n = usize::from(u16::from_be_bytes([exts[2], exts[3]]));
            let value = &exts[4..4 + n];
            match &exts[..2] {
                [0, 57] => transport = true,
                [0xfe, 13] => {
                    assert_eq!(&value[..5], &[0, 0, 1, 0, 1]);
                    assert_eq!(&value[6..8], &[0, 32]);
                    assert!(matches!(n - 42, 144 | 176 | 208 | 240));
                    assert_eq!(value[41] as usize, n - 42);
                    ech = true;
                }
                _ => {}
            }
            exts = &exts[4 + n..];
        }
        assert!(ech);
        assert_eq!(transport, quic);
    }
    for name in ["", "127.0.0.1", "a..b", "bad\0.test"] {
        assert!(client_hello(&hybrid, name, &[], true).is_err());
    }
}

fn server_message(sid: &[u8], ct: &[u8], peer: &[u8; 32]) -> Vec<u8> {
    let mut hello = vec![2, 0, 0, 0, 3, 3];
    hello.extend([7; 32]);
    hello.push(sid.len() as u8);
    hello.extend_from_slice(sid);
    // AES-256, null compression, supported_versions and key_share.
    hello.extend([
        0x13, 2, 0, 4, 110, 0, 43, 0, 2, 3, 4, 0, 51, 4, 100, 0x11, 0xec, 4, 96,
    ]);
    hello.extend_from_slice(ct);
    hello.extend(peer);
    let len = (hello.len() - 4) as u16;
    hello[2..4].copy_from_slice(&len.to_be_bytes());
    hello
}

#[test]
fn rejects_bad_server_hello_and_echo() {
    let sid = [33; 32];
    let ct = [45; 1088];
    let peer = [55; 32];
    let hello = server_message(&sid, &ct, &peer);
    assert_eq!(server_hello(&hello, &sid).unwrap(), (&peer, &ct[..]));
    assert!(server_hello(&hello, &[1; 32]).is_err());
    for i in 0..hello.len() {
        assert!(server_hello(&hello[..i], &sid).is_err());
    }
    for i in [0, 4, 38, 71, 73, 75, 77, 81, 83, 87, 89] {
        let mut bad = hello.clone();
        bad[i] ^= 0x40;
        assert!(server_hello(&bad, &sid).is_err());
    }
}

#[test]
fn data_uses_distinct_directional_headers() {
    let psk = psk();
    let look = Look::new(&psk, [1, 2, 3, 4], 12).unwrap();
    let mut packet = vec![1, 2, 3, 4, 128];
    packet.resize(80, 0x65);
    let wire = look.wrap(&packet).unwrap();
    assert_eq!(wire.len(), packet.len() + 9);
    assert_eq!(wire[0] & 0xe0, 0x40);
    assert_ne!(&wire[9..21], &packet[..12]);
    assert_eq!(&wire[21..], &packet[12..]);
    let mut server = wire[8..].to_vec();
    server[0] = 0x7f;
    assert_eq!(look.unwrap(&server).unwrap(), packet);
    server[0] = 0xc0;
    assert!(look.unwrap(&server).is_err());
    assert!(look.wrap(&[0; 1242]).is_err());
    assert!(look.unwrap(&[0x40; 28]).is_err());
}

// Construct a responder flight from §8.1 and §8.2, without a network peer.
fn answer(psk: &Psk, hybrid: &Hybrid, dcid: &[u8; 8], cut: usize) -> (Vec<u8>, Vec<u8>) {
    let (eph, ek) = hybrid.public();
    let (_, peer) = x25519_keypair();
    let (ct, _) = mlkem768_encapsulate(ek).unwrap();
    let hello = server_message(&[], &ct, &peer);
    let prefix = &hello[..hello.len() - cut];
    let mut plain = vec![2, 1, 0, 0, 1, 6, 0];
    plain.extend((0x4000 | prefix.len() as u16).to_be_bytes());
    plain.extend_from_slice(prefix);
    let (packet, header) = initial_secrets(dcid).1.keys();
    let cid = Look::new(psk, [1, 2, 3, 4], 12).unwrap().cid;
    let mut initial = vec![0xc0, 0, 0, 0, 1, 0, 8];
    initial.extend(cid);
    initial.push(0);
    initial.extend((0x4000 | (plain.len() + 17) as u16).to_be_bytes());
    initial.push(0);
    plain.extend([0; 16]);
    packet.seal(0, &initial, &mut plain);
    let mask = header.mask(plain[3..].first_chunk().unwrap());
    initial[0] ^= mask[0] & 15;
    initial[18] ^= mask[1];
    initial.extend(plain);

    let info: &[&[u8]] = &[
        b"tsubasa-handshake-v1|tsubasa-hybrid-v1|reply|",
        eph,
        &peer,
        &[1],
    ];
    let key = hmac_sha256(&psk.0[..], &info.concat());
    let mut reply = vec![0; 128];
    let mut fields = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .to_be_bytes()
        .to_vec();
    fields.extend([1, 2, 3, 4, 1, 1, 2, 2, 8, 1, 0, 0, 0, 0, 0, 0, 0]);
    fields.resize(reply.len() - 28, 0);
    Aes256Gcm::new(&key)
        .unwrap()
        .seal_to(
            &[0; 12],
            &fields,
            &[&peer[..], &ct].concat(),
            &mut reply[12..],
        )
        .unwrap();
    let mut mask = *reply.first_chunk().unwrap();
    aes(psk, &[b"tsubasa handshake hp|", eph, &peer])
        .unwrap()
        .encrypt_block(&mut mask);
    let mut second = vec![0xe3 ^ (mask[0] & 15), 0, 0, 0, 1, 0, 8];
    second.extend(cid);
    second.extend((0x4000 | (4 + reply.len() + 64) as u16).to_be_bytes());
    second.extend(&mask[1..5]);
    second.extend(reply);
    let label = [&b"tsubasa hello tail|"[..], eph].concat();
    let one = hmac_sha256(&psk.0[..], &[&label[..], &[1]].concat());
    let two = hmac_sha256(&psk.0[..], &[&one[..], &label, &[2]].concat());
    second.extend(
        hello[hello.len() - 64..]
            .iter()
            .zip(one.into_iter().chain(two))
            .map(|(b, m)| b ^ m),
    );
    (initial, second)
}

#[test]
fn reordered_coalesced_and_forged_handshake_candidates() {
    for cut in [0, 32, 64] {
        let psk = psk();
        let hybrid = psk.hybrid(1).unwrap();
        let dcid = [99; 8];
        let mut rx = Responses::new(initial_secrets(&dcid).1.into(), &psk, hybrid.public().0);
        let (first, second) = answer(&psk, &hybrid, &dcid, cut);
        let (unrelated, _) = answer(&psk, &hybrid, &dcid, cut);
        assert!(rx.receive(&unrelated, &psk, &hybrid).is_none());
        let mut corrupt = second.clone();
        corrupt[50] ^= 1;
        assert!(rx.receive(&corrupt, &psk, &hybrid).is_none());
        let answer = if cut == 0 {
            assert!(rx.receive(&first, &psk, &hybrid).is_none());
            rx.receive(&second, &psk, &hybrid)
        } else if cut == 32 {
            let joined = [&first[..], &second, &[0; 5]].concat();
            rx.receive(&joined, &psk, &hybrid)
        } else {
            assert!(rx.receive(&second, &psk, &hybrid).is_none());
            rx.receive(&first, &psk, &hybrid)
        };
        let (mut session, pn, large) = answer.unwrap();
        assert_eq!(session.id(), [1, 2, 3, 4]);
        assert_eq!(pn, 0);
        assert!(large);
        let look = Look::new(&psk, session.id(), session.header_len()).unwrap();
        let packet = session.seal(0, &[3]).unwrap();
        assert_eq!(packet[4], 0x80);
        let data = look.wrap(&packet).unwrap();
        assert_eq!(&data[1..9], Packet::next(&mut &first[..]).unwrap().source);
    }
}

#[test]
fn short_look_masks_only_the_eight_byte_header() {
    let look = Look::new(&psk(), [1, 2, 3, 4], 8).unwrap();
    let packet: Vec<u8> = (0..25).collect();
    let wire = look.wrap(&packet).unwrap();
    assert_ne!(wire[9..17], packet[..8]);
    assert_eq!(wire[17..], packet[8..]);
    let mut reply = wire[8..].to_vec();
    reply[0] = 0x40;
    assert_eq!(look.unwrap(&reply).unwrap(), packet);
}
