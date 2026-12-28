//! Chromium source references are relative to src/ at the generated naiveproxy tag.
use boring::error::ErrorStack;
use boring::ssl::{
    CertificateCompressionAlgorithm, CertificateCompressor, Ssl, SslContextBuilder,
    SslSignatureAlgorithm as Sig, SslVersion,
};
use foreign_types::ForeignType;
use std::io::{self, Write};

#[path = "data/anchors.rs"]
mod data;

/// A complete set of Chrome TLS client settings matching one naiveproxy release tag.
#[derive(Debug)]
pub struct ChromeProfile {
    pub(super) roots: &'static super::BundledRoots,
}

impl ChromeProfile {
    /// The profile for naiveproxy v154.0.8037.49-5.
    pub fn v154() -> &'static Self {
        static ROOTS: super::BundledRoots = super::BundledRoots::new(|| {
            super::certificates(include_bytes!("data/roots.pem")).map_err(|e| e.to_string())
        });
        static PROFILE: ChromeProfile = ChromeProfile { roots: &ROOTS };
        &PROFILE
    }
    /// The naiveproxy tag the settings and generated data come from.
    pub fn upstream_tag(&self) -> &'static str {
        data::TAG
    }
    /// Chrome's reduced `User-Agent` for this platform at the profile's
    /// major version (components/embedder_support/user_agent_utils.cc),
    /// for HTTP requests that should look like the browser's.
    pub fn user_agent(&self) -> &'static str {
        if cfg!(target_os = "macos") || cfg!(target_os = "ios") {
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/154.0.0.0 Safari/537.36"
        } else if cfg!(target_os = "windows") {
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/154.0.0.0 Safari/537.36"
        } else if cfg!(target_os = "android") {
            "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/154.0.0.0 Mobile Safari/537.36"
        } else {
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/154.0.0.0 Safari/537.36"
        }
    }
    pub(crate) fn configure(&self, ctx: &mut SslContextBuilder) -> Result<(), ErrorStack> {
        // net/ssl/ssl_config.cc:13-14; net/socket/ssl_client_socket_impl.cc:698-790.
        ctx.set_min_proto_version(Some(SslVersion::TLS1_2))?;
        ctx.set_max_proto_version(Some(SslVersion::TLS1_3))?;
        ctx.set_cipher_list("ALL:!aPSK:!ECDSA+SHA1:!3DES")?;
        // ssl_client_socket_impl.cc:210-214,864; net/base/features.cc:1022.
        ctx.set_grease_enabled(true);
        ctx.set_permute_extensions(true);
        // net/ssl/ssl_config_service.cc:19-35; ssl_client_socket_impl.cc:704-717.
        ctx.set_curves_list("X25519MLKEM768:X25519:P-256:P-384")?;
        // ssl_client_socket_impl.cc:796-813; third_party/boringssl/src/ssl/extensions.cc:1013-1044.
        ctx.set_verify_algorithm_prefs(&[
            Sig::ML_DSA_44,
            Sig::ML_DSA_65,
            Sig::ML_DSA_87,
            Sig::ECDSA_SECP256R1_SHA256,
            Sig::RSA_PSS_RSAE_SHA256,
            Sig::RSA_PKCS1_SHA256,
            Sig::ECDSA_SECP384R1_SHA384,
            Sig::RSA_PSS_RSAE_SHA384,
            Sig::RSA_PKCS1_SHA384,
            Sig::RSA_PSS_RSAE_SHA512,
            Sig::RSA_PKCS1_SHA512,
        ])?;
        // ssl_client_socket_impl.cc:815-839; net/ssl/cert_compression.cc:46-55.
        ctx.enable_signed_cert_timestamps();
        ctx.enable_ocsp_stapling();
        ctx.add_certificate_compression_algorithm(Brotli)?;
        Ok(())
    }
    pub(crate) fn configure_connection(
        &self,
        ssl: &mut Ssl,
        offer_h2: bool,
    ) -> Result<(), ErrorStack> {
        self.configure_hello(ssl, offer_h2.then_some(b"h2"))
    }

    pub(crate) fn configure_quic(&self, ctx: &mut SslContextBuilder) -> Result<(), ErrorStack> {
        // net/third_party/quiche/src/quiche/quic/core/crypto/tls_connection.cc
        // and tls_client_handshaker.cc.
        ctx.set_min_proto_version(Some(SslVersion::TLS1_3))?;
        ctx.set_max_proto_version(Some(SslVersion::TLS1_3))?;
        ctx.set_grease_enabled(false);
        ctx.set_permute_extensions(true);
        ctx.set_curves_list("X25519MLKEM768:X25519:P-256:P-384")?;
        ctx.set_verify_algorithm_prefs(&[
            Sig::ECDSA_SECP256R1_SHA256,
            Sig::RSA_PSS_RSAE_SHA256,
            Sig::RSA_PKCS1_SHA256,
            Sig::ECDSA_SECP384R1_SHA384,
            Sig::RSA_PSS_RSAE_SHA384,
            Sig::RSA_PKCS1_SHA384,
            Sig::RSA_PSS_RSAE_SHA512,
            Sig::RSA_PKCS1_SHA512,
            Sig::RSA_PKCS1_SHA1,
        ])?;
        ctx.add_certificate_compression_algorithm(Brotli)?;
        Ok(())
    }

    pub(crate) fn configure_hello(
        &self,
        ssl: &mut Ssl,
        alps: Option<&[u8]>,
    ) -> Result<(), ErrorStack> {
        // ssl_client_socket_impl.cc:1821-1845; naive_proxy_bin.cc:292-294.
        // ALPS: net/http/http_network_session.cc:211-220 and net/base/features.cc:32,435.
        // Trust IDs: net/cert/internal/trust_store_chrome.cc:710-724, net/cert/x509_util.cc:709-717,
        // ssl_client_socket_impl.cc:866-885 and net/tools/naive/naive_proxy_bin.cc:261-279.
        // ECH GREASE lengths and algorithms: third_party/boringssl/src/ssl/encrypted_client_hello.cc:730-785.
        // Other first-flight fields are emitted by third_party/boringssl/src/ssl/handshake_client.cc:86-179,340-398
        // and extensions.cc:4499-4554 (GREASE placement and padding); net/base/features.cc:978.
        ssl.set_enable_ech_grease(true);
        let shares = [
            boring_sys::SSL_GROUP_X25519_MLKEM768 as u16,
            boring_sys::SSL_GROUP_X25519 as u16,
        ];
        // SAFETY: ssl is live and exclusively configured here. Each input slice
        // outlives the call, which copies its contents into the SSL configuration.
        unsafe {
            let ptr = ssl.as_ptr();
            boring_sys::SSL_set_alps_use_new_codepoint(ptr, 1);
            if alps.is_some_and(|protocol| {
                boring_sys::SSL_add_application_settings(
                    ptr,
                    protocol.as_ptr(),
                    protocol.len(),
                    b"".as_ptr(),
                    0,
                ) != 1
            }) || boring_sys::SSL_set1_client_key_shares(ptr, shares.as_ptr(), shares.len()) != 1
                || boring_sys::SSL_set1_requested_trust_anchors(
                    ptr,
                    data::IDS.as_ptr(),
                    data::IDS.len(),
                ) != 1
            {
                return Err(ErrorStack::get());
            }
        }
        Ok(())
    }
}
struct Brotli;

impl CertificateCompressor for Brotli {
    const ALGORITHM: CertificateCompressionAlgorithm = CertificateCompressionAlgorithm::BROTLI;
    const CAN_COMPRESS: bool = false;
    const CAN_DECOMPRESS: bool = true;

    fn decompress<W: Write>(&self, mut input: &[u8], output: &mut W) -> io::Result<()> {
        brotli_decompressor::BrotliDecompress(&mut input, output)
    }
}
