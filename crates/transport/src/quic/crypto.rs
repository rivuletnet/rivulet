use super::Handshake;
use bytes::BytesMut;
use quinn_proto::{
    ConnectError, ConnectionId, Side, TransportError, TransportErrorCode,
    crypto::{self, CryptoError, ExportKeyingMaterialError, KeyPair, Keys},
    transport_parameters::TransportParameters,
};
use rivulet_tls::{
    ServerName, crypto as primitives,
    quic::{self, Level, TrafficSecret},
};
use std::{any::Any, sync::Arc};
use zeroize::Zeroizing;

pub(super) struct ClientCrypto {
    pub tls: quic::ClientConfig,
    pub port: u16,
}

impl crypto::ClientConfig for ClientCrypto {
    fn start_session(
        self: Arc<Self>,
        version: u32,
        server_name: &str,
        params: &TransportParameters,
    ) -> Result<Box<dyn crypto::Session>, ConnectError> {
        if version != 1 {
            return Err(ConnectError::UnsupportedVersion);
        }
        let name = match server_name.parse() {
            Ok(ip) => ServerName::Ip(ip),
            Err(_) => ServerName::Dns(server_name.into()),
        };
        let mut encoded = Vec::new();
        params.write(&mut encoded);
        let tls = self
            .tls
            .start(&name, self.port, &encoded)
            .map_err(|error| {
                // Quinn's connect error does not carry local TLS setup errors.
                tracing::debug!(%error, "could not initialize QUIC TLS");
                match error {
                    rivulet_tls::Error::Configuration(_) => {
                        ConnectError::InvalidServerName(server_name.into())
                    }
                    _ => ConnectError::EndpointStopping,
                }
            })?;
        Ok(Box::new(Session {
            tls,
            level: Level::Initial,
            data_ready: false,
            secrets: None,
        }))
    }
}

struct Session {
    tls: quic::ClientSession,
    level: Level,
    data_ready: bool,
    secrets: Option<KeyPair<TrafficSecret>>,
}

impl crypto::Session for Session {
    fn initial_keys(&self, dcid: &ConnectionId, side: Side) -> Keys {
        let (client, server) = quic::initial_secrets(dcid);
        if side.is_client() {
            pair(&client, &server)
        } else {
            pair(&server, &client)
        }
    }

    fn handshake_data(&self) -> Option<Box<dyn Any>> {
        self.data_ready.then(|| {
            Box::new(Handshake {
                alpn: self.tls.alpn().map(<[u8]>::to_vec),
                resumed: self.tls.resumed(),
            }) as Box<dyn Any>
        })
    }

    fn peer_identity(&self) -> Option<Box<dyn Any>> {
        self.tls
            .peer_identity()
            .map(|certs| Box::new(certs) as Box<dyn Any>)
    }

    fn early_crypto(&self) -> Option<(Box<dyn crypto::HeaderKey>, Box<dyn crypto::PacketKey>)> {
        let (packet, header) = self.tls.early_keys()?;
        Some((Box::new(Header(header)), Box::new(Packet(packet))))
    }

    fn early_data_accepted(&self) -> Option<bool> {
        Some(self.tls.early_data_accepted())
    }

    fn is_handshaking(&self) -> bool {
        self.tls.is_handshaking()
    }

    fn read_handshake(&mut self, input: &[u8]) -> Result<bool, TransportError> {
        self.tls
            .read_handshake(input)
            .map_err(|error| TransportError {
                code: TransportErrorCode::crypto(error.alert),
                frame: None,
                reason: error.reason,
            })?;
        if !self.data_ready && self.tls.peer_parameters().is_some() && self.tls.alpn().is_some() {
            self.data_ready = true;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn transport_parameters(&self) -> Result<Option<TransportParameters>, TransportError> {
        let parameters = self.tls.peer_parameters().or_else(|| {
            // Quinn asks for the cached limits when preparing 0-RTT.
            self.tls
                .is_handshaking()
                .then(|| self.tls.remembered_parameters())
                .flatten()
        });
        parameters
            .map(|mut bytes| TransportParameters::read(Side::Client, &mut bytes))
            .transpose()
            .map_err(Into::into)
    }

    fn write_handshake(&mut self, output: &mut Vec<u8>) -> Option<Keys> {
        self.tls.write_handshake(self.level, output);
        let next = match self.level {
            Level::Initial => Level::Handshake,
            Level::Handshake => Level::Application,
            _ => return None,
        };
        let (local, remote) = self.tls.take_secrets(next)?;
        let keys = pair(&local, &remote);
        if next == Level::Application {
            self.secrets = Some(KeyPair { local, remote });
        }
        self.level = next;
        Some(keys)
    }

    fn next_1rtt_keys(&mut self) -> Option<KeyPair<Box<dyn crypto::PacketKey>>> {
        let secrets = self.secrets.as_mut()?;
        Some(KeyPair {
            local: Box::new(Packet(secrets.local.update())),
            remote: Box::new(Packet(secrets.remote.update())),
        })
    }

    fn is_valid_retry(&self, dcid: &ConnectionId, header: &[u8], payload: &[u8]) -> bool {
        quic::valid_retry(dcid, header, payload)
    }

    fn export_keying_material(
        &self,
        output: &mut [u8],
        label: &[u8],
        context: &[u8],
    ) -> Result<(), ExportKeyingMaterialError> {
        self.tls
            .export(output, label, context)
            .map_err(|_| ExportKeyingMaterialError)
    }
}

fn pair(local: &TrafficSecret, remote: &TrafficSecret) -> Keys {
    let (lp, lh) = local.keys();
    let (rp, rh) = remote.keys();
    Keys {
        header: KeyPair {
            local: Box::new(Header(lh)),
            remote: Box::new(Header(rh)),
        },
        packet: KeyPair {
            local: Box::new(Packet(lp)),
            remote: Box::new(Packet(rp)),
        },
    }
}

struct Header(quic::HeaderKey);

impl Header {
    fn apply(&self, pn_offset: usize, packet: &mut [u8], encrypt: bool) {
        // Quinn validates the incoming sample bounds before calling this trait.
        let (header, payload) = packet.split_at_mut(pn_offset + 4);
        let mask = self
            .0
            .mask(payload.first_chunk().expect("QUIC header sample"));
        let bits = if header[0] & 0x80 != 0 { 0x0f } else { 0x1f };
        let masked = header[0] ^ (mask[0] & bits);
        let first = if encrypt { header[0] } else { masked };
        let pn_len = usize::from(first & 3) + 1;
        header[0] = masked;
        for (byte, mask) in header[pn_offset..pn_offset + pn_len]
            .iter_mut()
            .zip(&mask[1..])
        {
            *byte ^= mask;
        }
    }
}

impl crypto::HeaderKey for Header {
    fn encrypt(&self, pn_offset: usize, packet: &mut [u8]) {
        self.apply(pn_offset, packet, true);
    }

    fn decrypt(&self, pn_offset: usize, packet: &mut [u8]) {
        self.apply(pn_offset, packet, false);
    }

    fn sample_size(&self) -> usize {
        quic::SAMPLE_LEN
    }
}

struct Packet(quic::PacketKey);

impl crypto::PacketKey for Packet {
    fn encrypt(&self, packet: u64, buffer: &mut [u8], header_len: usize) {
        let (header, payload) = buffer.split_at_mut(header_len);
        self.0.seal(packet, header, payload);
    }

    fn decrypt(
        &self,
        packet: u64,
        header: &[u8],
        payload: &mut BytesMut,
    ) -> Result<(), CryptoError> {
        let len = self
            .0
            .open(packet, header, payload)
            .map_err(|_| CryptoError)?;
        payload.truncate(len);
        Ok(())
    }

    fn tag_len(&self) -> usize {
        quic::TAG_LEN
    }

    fn confidentiality_limit(&self) -> u64 {
        self.0.confidentiality_limit()
    }

    fn integrity_limit(&self) -> u64 {
        self.0.integrity_limit()
    }
}

pub(super) struct ResetKey(Zeroizing<[u8; 32]>);

impl ResetKey {
    pub(super) fn new() -> Self {
        let mut key = Zeroizing::new([0; 32]);
        primitives::random(key.as_mut());
        Self(key)
    }
}

impl crypto::HmacKey for ResetKey {
    fn sign(&self, data: &[u8], signature: &mut [u8]) {
        signature.copy_from_slice(&primitives::hmac_sha256(self.0.as_slice(), data));
    }

    fn signature_len(&self) -> usize {
        primitives::HMAC_SHA256_LEN
    }

    fn verify(&self, data: &[u8], signature: &[u8]) -> Result<(), CryptoError> {
        if primitives::constant_time_eq(
            &primitives::hmac_sha256(self.0.as_slice(), data),
            signature,
        ) {
            Ok(())
        } else {
            Err(CryptoError)
        }
    }
}
