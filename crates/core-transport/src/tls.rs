use crate::{ALPN_CONTROL, ALPN_PAIRING, TransportError};
use deskmesh_crypto::{Fingerprint, NodeCertificate, TrustStore, fingerprint_from_cert_der};
use quinn::crypto::rustls::{HandshakeData, QuicClientConfig, QuicServerConfig};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, ring, verify_tls12_signature, verify_tls13_signature};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error as TlsError,
    ServerConfig, SignatureScheme,
};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Explicit ring crypto provider so tests and binaries never rely on global installation.
/// `ring` is chosen intentionally over `aws-lc-rs` to avoid native CMake/NASM build deps.
#[allow(deprecated)]
pub fn ring_provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

/// Extract the peer's leaf X.509 certificate SHA-256 fingerprint from an established QUIC connection.
pub fn extract_peer_fingerprint(conn: &quinn::Connection) -> Result<Fingerprint, TransportError> {
    let identity = conn
        .peer_identity()
        .ok_or_else(|| TransportError::Tls("peer presented no certificate".to_string()))?;
    let certs = identity
        .downcast::<Vec<CertificateDer<'static>>>()
        .map_err(|_| TransportError::Tls("unexpected peer identity type".to_string()))?;
    let leaf = certs
        .first()
        .ok_or_else(|| TransportError::Tls("peer certificate chain is empty".to_string()))?;
    Ok(fingerprint_from_cert_der(leaf.as_ref()))
}

/// Extract the negotiated ALPN protocol bytes from an established QUIC connection.
pub fn extract_alpn(conn: &quinn::Connection) -> Option<Vec<u8>> {
    conn.handshake_data()
        .and_then(|data| data.downcast::<HandshakeData>().ok())
        .and_then(|hs| hs.protocol)
}

enum ServerVerifyMode {
    Pinned(Arc<dyn TrustStore>),
    BootstrapPairing,
}

struct PinnedServerVerifier {
    mode: ServerVerifyMode,
    provider: Arc<CryptoProvider>,
}

impl fmt::Debug for PinnedServerVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mode = match &self.mode {
            ServerVerifyMode::Pinned(_) => "Pinned",
            ServerVerifyMode::BootstrapPairing => "BootstrapPairing",
        };
        f.debug_struct("PinnedServerVerifier")
            .field("mode", &mode)
            .finish()
    }
}

impl ServerCertVerifier for PinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        match &self.mode {
            ServerVerifyMode::BootstrapPairing => Ok(ServerCertVerified::assertion()),
            ServerVerifyMode::Pinned(store) => {
                let fp = fingerprint_from_cert_der(end_entity.as_ref());
                let trusted = store
                    .contains(&fp)
                    .map_err(|err| TlsError::General(err.to_string()))?;
                if trusted {
                    Ok(ServerCertVerified::assertion())
                } else {
                    Err(TlsError::InvalidCertificate(
                        CertificateError::UnknownIssuer,
                    ))
                }
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

struct PinnedClientVerifier {
    trust_store: Arc<dyn TrustStore>,
    pairing_enabled: Arc<AtomicBool>,
    provider: Arc<CryptoProvider>,
    hint_subjects: Vec<DistinguishedName>,
}

impl fmt::Debug for PinnedClientVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinnedClientVerifier")
            .field(
                "pairing_enabled",
                &self.pairing_enabled.load(Ordering::SeqCst),
            )
            .finish()
    }
}

impl ClientCertVerifier for PinnedClientVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &self.hint_subjects
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        let fp = fingerprint_from_cert_der(end_entity.as_ref());
        let trusted = self
            .trust_store
            .contains(&fp)
            .map_err(|err| TlsError::General(err.to_string()))?;
        if trusted {
            return Ok(ClientCertVerified::assertion());
        }
        // Only allow untrusted client certificates through the TLS handshake while a pairing
        // ticket is actively open; the connection handler then enforces ALPN_PAIRING + SPAKE2.
        if self.pairing_enabled.load(Ordering::SeqCst) {
            return Ok(ClientCertVerified::assertion());
        }
        Err(TlsError::InvalidCertificate(
            CertificateError::UnknownIssuer,
        ))
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Build a QUIC `ServerConfig` accepting `ALPN_CONTROL` (and `ALPN_PAIRING` when a ticket is active).
pub fn build_server_config(
    cert: &NodeCertificate,
    trust_store: Arc<dyn TrustStore>,
    pairing_enabled: Arc<AtomicBool>,
) -> Result<quinn::ServerConfig, TransportError> {
    let provider = ring_provider();
    let verifier = Arc::new(PinnedClientVerifier {
        trust_store,
        pairing_enabled,
        provider: provider.clone(),
        hint_subjects: Vec::new(),
    });

    let key = cert
        .private_key_der()
        .map_err(|err| TransportError::Tls(err.to_string()))?;

    let mut tls_config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| TransportError::Tls(err.to_string()))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![cert.certificate_der()], key)
        .map_err(|err| TransportError::Tls(err.to_string()))?;

    tls_config.alpn_protocols = vec![ALPN_CONTROL.to_vec(), ALPN_PAIRING.to_vec()];

    let quic_crypto = QuicServerConfig::try_from(tls_config)
        .map_err(|err| TransportError::Tls(err.to_string()))?;
    Ok(quinn::ServerConfig::with_crypto(Arc::new(quic_crypto)))
}

/// Build a QUIC `ClientConfig` for either pinned mTLS (`ALPN_CONTROL`) or bootstrap pairing (`ALPN_PAIRING`).
pub fn build_client_config(
    cert: &NodeCertificate,
    trust_store: Option<Arc<dyn TrustStore>>,
    alpn: &[u8],
) -> Result<quinn::ClientConfig, TransportError> {
    let provider = ring_provider();
    let mode = match trust_store {
        Some(store) => ServerVerifyMode::Pinned(store),
        None => ServerVerifyMode::BootstrapPairing,
    };
    let verifier = Arc::new(PinnedServerVerifier {
        mode,
        provider: provider.clone(),
    });

    let key = cert
        .private_key_der()
        .map_err(|err| TransportError::Tls(err.to_string()))?;

    let mut tls_config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| TransportError::Tls(err.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![cert.certificate_der()], key)
        .map_err(|err| TransportError::Tls(err.to_string()))?;

    tls_config.alpn_protocols = vec![alpn.to_vec()];

    let quic_crypto = QuicClientConfig::try_from(tls_config)
        .map_err(|err| TransportError::Tls(err.to_string()))?;
    Ok(quinn::ClientConfig::new(Arc::new(quic_crypto)))
}
