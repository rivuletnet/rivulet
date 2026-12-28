//! One full client flight followed by the authenticated server key and
//! ticket, or a ticket prefix carried on the first data record.
use super::{
    Client, Ticket,
    cipher::{Cipher, Mask, TAG, failure, invalid},
    config::{Appearance, Config, PublicKey},
    record::{self, Reading, Writing},
};
use rivulet_core::stream::Duplex;
use rivulet_tls::crypto::{self, MLKEM768_CIPHERTEXT_LEN, MlKem768, X25519_LEN};
use rivulet_transport::exchange::Exchange;
use std::{
    io,
    sync::Arc,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const REPLY_LEN: usize = MLKEM768_CIPHERTEXT_LEN + X25519_LEN;
const TICKET_LEN: usize = 16;
const LENGTH_LEN: usize = 2 + TAG;

fn join(secret: &[u8; 64], fresh: &[u8; 32]) -> Zeroizing<[u8; 96]> {
    let mut combined = Zeroizing::new([0; 96]);
    combined[..64].copy_from_slice(secret);
    combined[64..].copy_from_slice(fresh);
    combined
}

impl Config {
    /// Bind a relay to the next public key. The final key authenticates the
    /// server's hybrid key exchange even on an otherwise untrusted carrier.
    fn route(&self, iv: &[u8; 16], hello: &mut Vec<u8>) -> io::Result<Zeroizing<[u8; 32]>> {
        let mut previous: Option<Box<Mask>> = None;
        for (index, key) in self.keys.iter().enumerate() {
            let start = hello.len();
            let shared = match key {
                PublicKey::X25519(peer) => {
                    let (private, public) = crypto::x25519_keypair();
                    hello.extend_from_slice(&public);
                    Zeroizing::new(crypto::x25519(&Zeroizing::new(private), peer).map_err(failure)?)
                }
                PublicKey::MlKem(peer) => {
                    let (bytes, secret) = crypto::mlkem768_encapsulate(peer).map_err(failure)?;
                    hello.extend_from_slice(&bytes);
                    Zeroizing::new(secret)
                }
            };
            if self.appearance != Appearance::Native {
                Mask::new(key.as_bytes(), iv)?.apply(&mut hello[start..]);
            }
            if let Some(mut link) = previous.take() {
                link.apply(&mut hello[start..start + 32]);
            }
            let Some(next) = self.keys.get(index + 1) else {
                return Ok(shared);
            };
            let mut link = Mask::new(&shared[..], iv)?;
            let mut hash = crypto::blake3_hash(&[next.as_bytes()]);
            link.apply(&mut hash);
            hello.extend_from_slice(&hash);
            previous = Some(link);
        }
        Err(invalid("missing VLESS public key"))
    }
}

impl Client {
    pub(super) async fn handshake(&self, stream: Duplex) -> io::Result<Duplex> {
        let (generation, ticket) = self.resume();
        let mut iv = [0; 16];
        crypto::random(&mut iv);
        let mut hello = Vec::with_capacity(4096);
        hello.extend_from_slice(&iv);
        let fresh = self.config.route(&iv, &mut hello)?;
        let mut bootstrap = Cipher::new(&iv, &fresh[..])?;
        let masked = self.config.appearance == Appearance::Random;
        if let Some(ticket) = ticket {
            let combined = join(&ticket.secret, &fresh);
            bootstrap.append(&mut hello, &((TICKET_LEN + TAG) as u16).to_be_bytes())?;
            let start = hello.len();
            bootstrap.append(&mut hello, &ticket.id[..])?;
            let write = Writing::new(
                Cipher::new(&hello[start..], &combined[..])?,
                masked,
                &combined[..],
                &iv,
                hello,
            )?;
            let read = Reading::resuming(combined, masked, self.tickets.clone(), ticket);
            return Ok(record::duplex(stream, self.pool.clone(), write, read));
        }

        let kem = MlKem768::generate().map_err(failure)?;
        let (private, public) = crypto::x25519_keypair();
        let private = Zeroizing::new(private);
        let mut offer = kem.public().to_vec();
        offer.extend_from_slice(&public);
        bootstrap.append(&mut hello, &((offer.len() + TAG) as u16).to_be_bytes())?;
        bootstrap.append(&mut hello, &offer)?;
        let mut exchange = Exchange::new(stream, self.pool.clone());
        send_flight(&mut exchange, hello, &mut bootstrap, &self.config).await?;

        let reply = exchange
            .need(REPLY_LEN + TAG + TICKET_LEN + TAG + LENGTH_LEN)
            .await?;
        let (sealed, tail) = reply.split_at(REPLY_LEN + TAG);
        let response = bootstrap.open::<REPLY_LEN>(sealed, true)?;
        let (encapsulation, peer) = response.split_at(MLKEM768_CIPHERTEXT_LEN);
        let mut secret = Zeroizing::new([0; 64]);
        secret[..32]
            .copy_from_slice(&Zeroizing::new(kem.decapsulate(encapsulation).map_err(failure)?)[..]);
        let peer = peer.try_into().expect("X25519 reply");
        secret[32..]
            .copy_from_slice(&Zeroizing::new(crypto::x25519(&private, peer).map_err(failure)?)[..]);
        let combined = join(&secret, &fresh);

        let mut inbound = Cipher::new(&response, &combined[..])?;
        let (ticket, length) = tail.split_at(TICKET_LEN + TAG);
        let id = Zeroizing::new(inbound.open::<TICKET_LEN>(ticket, false)?);
        let seconds = u16::from_be_bytes([id[0], id[1]]);
        let padding = usize::from(u16::from_be_bytes(
            inbound.open(&length[..LENGTH_LEN], false)?,
        ));
        if padding < TAG + 1 {
            return Err(invalid("invalid VLESS server padding length"));
        }
        exchange.consume(REPLY_LEN + TAG + TICKET_LEN + TAG + LENGTH_LEN);
        // Finish without waiting for delayed peer padding. Authenticate
        // that flight before exposing any inner VLESS data to the caller.
        let read = Reading::padded(inbound, masked, &combined[..], &id, padding)?;
        let write = Writing::new(
            Cipher::new(&offer, &combined[..])?,
            masked,
            &combined[..],
            &iv,
            Vec::new(),
        )?;
        if self.config.resume && seconds > 0 {
            let expires = Instant::now() + Duration::from_secs(u64::from(seconds));
            self.tickets.lock().expect("VLESS ticket cache").install(
                generation,
                Arc::new(Ticket {
                    id,
                    secret,
                    expires,
                }),
            );
        }
        Ok(record::duplex(
            exchange.into_duplex(),
            self.pool.clone(),
            write,
            read,
        ))
    }
}

async fn send_flight(
    exchange: &mut Exchange,
    mut hello: Vec<u8>,
    cipher: &mut Cipher,
    config: &Config,
) -> io::Result<()> {
    let mut schedule = config.schedule();
    let total: usize = schedule.iter().map(|(len, _)| len).sum();
    schedule[0].0 += hello.len();
    // The configured size includes the encrypted length and both tags.
    let length =
        u16::try_from(total - LENGTH_LEN).map_err(|_| invalid("VLESS padding too long"))?;
    cipher.append(&mut hello, &length.to_be_bytes())?;
    let start = hello.len();
    hello.resize(start + usize::from(length) - TAG, 0);
    let tag = cipher.seal(&mut hello[start..], &[])?;
    hello.extend_from_slice(&tag);
    let mut rest = &hello[..];
    for (count, delay) in schedule {
        if count > 0 {
            let (part, tail) = rest.split_at(count);
            exchange.send(part).await?;
            rest = tail;
        }
        if rest.is_empty() {
            break;
        }
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }
    Ok(())
}
