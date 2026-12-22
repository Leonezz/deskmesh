use crate::{CryptoError, Fingerprint};
use deskmesh_protocol::NodeId;
use rcgen::{CertificateParams, KeyPair, PKCS_ED25519};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

const CERT_FILE_NAME: &str = "identity.cert.pem";
const KEY_FILE_NAME: &str = "identity.key.pem";

/// Compute the lowercase hex SHA-256 fingerprint of a DER-encoded X.509 certificate.
pub fn fingerprint_from_cert_der(der: &[u8]) -> Fingerprint {
    let digest = Sha256::digest(der);
    Fingerprint::new(hex::encode(digest))
}

/// Self-signed Ed25519 X.509 certificate and private key representing a DeskMesh peer.
#[derive(Debug, Clone)]
pub struct NodeCertificate {
    pub cert_der: Vec<u8>,
    pub cert_pem: String,
    pub key_der: Vec<u8>,
    pub key_pem: String,
    pub fingerprint: Fingerprint,
}

impl NodeCertificate {
    /// Generate a fresh self-signed Ed25519 certificate bound to `node_id`.
    pub fn generate(node_id: &NodeId) -> Result<Self, CryptoError> {
        let key_pair = KeyPair::generate_for(&PKCS_ED25519)
            .map_err(|err| CryptoError::KeyGeneration(err.to_string()))?;
        let params =
            CertificateParams::new(vec!["deskmesh.local".to_string(), node_id.as_str().to_string()])
                .map_err(|err| CryptoError::KeyGeneration(err.to_string()))?;
        let cert = params
            .self_signed(&key_pair)
            .map_err(|err| CryptoError::KeyGeneration(err.to_string()))?;

        let cert_der = cert.der().to_vec();
        let cert_pem = cert.pem();
        let key_der = key_pair.serialize_der();
        let key_pem = key_pair.serialize_pem();
        let fingerprint = fingerprint_from_cert_der(&cert_der);

        Ok(Self {
            cert_der,
            cert_pem,
            key_der,
            key_pem,
            fingerprint,
        })
    }

    /// Load an existing Ed25519 identity from `dir`, or generate and persist one if absent.
    pub fn load_or_generate(dir: &Path, node_id: &NodeId) -> Result<Self, CryptoError> {
        let cert_path = dir.join(CERT_FILE_NAME);
        let key_path = dir.join(KEY_FILE_NAME);

        if cert_path.exists() && key_path.exists() {
            let cert_pem = fs::read_to_string(&cert_path)
                .map_err(|err| CryptoError::Io(format!("read {}: {err}", cert_path.display())))?;
            let key_pem = fs::read_to_string(&key_path)
                .map_err(|err| CryptoError::Io(format!("read {}: {err}", key_path.display())))?;

            let cert_der = CertificateDer::from_pem_slice(cert_pem.as_bytes())
                .map_err(|err| CryptoError::Certificate(format!("parse cert PEM: {err}")))?
                .to_vec();
            let key_der = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
                .map_err(|err| CryptoError::Certificate(format!("parse key PEM: {err}")))?
                .secret_der()
                .to_vec();
            let fingerprint = fingerprint_from_cert_der(&cert_der);

            return Ok(Self {
                cert_der,
                cert_pem,
                key_der,
                key_pem,
                fingerprint,
            });
        }

        fs::create_dir_all(dir)
            .map_err(|err| CryptoError::Io(format!("create dir {}: {err}", dir.display())))?;

        let generated = Self::generate(node_id)?;
        write_file_atomic(&cert_path, generated.cert_pem.as_bytes(), false)?;
        write_file_atomic(&key_path, generated.key_pem.as_bytes(), true)?;
        Ok(generated)
    }

    /// Return the certificate as a `rustls_pki_types::CertificateDer`.
    pub fn certificate_der(&self) -> CertificateDer<'static> {
        CertificateDer::from(self.cert_der.clone())
    }

    /// Return the private key as a `rustls_pki_types::PrivateKeyDer` (PKCS#8).
    pub fn private_key_der(&self) -> Result<PrivateKeyDer<'static>, CryptoError> {
        PrivateKeyDer::from_pem_slice(self.key_pem.as_bytes())
            .map_err(|err| CryptoError::Certificate(format!("parse private key PEM: {err}")))
    }
}

fn write_file_atomic(path: &Path, bytes: &[u8], secret: bool) -> Result<(), CryptoError> {
    let tmp_path = path.with_extension("tmp");
    fs::write(&tmp_path, bytes)
        .map_err(|err| CryptoError::Io(format!("write {}: {err}", tmp_path.display())))?;

    #[cfg(unix)]
    if secret {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))
            .map_err(|err| CryptoError::Io(format!("chmod {}: {err}", tmp_path.display())))?;
    }

    #[cfg(not(unix))]
    let _ = secret;

    fs::rename(&tmp_path, path)
        .map_err(|err| CryptoError::Io(format!("rename to {}: {err}", path.display())))?;
    Ok(())
}
