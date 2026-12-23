use crate::{CryptoError, Fingerprint, PeerIdentity, TrustedPeer};
use deskmesh_protocol::{Arch, NodeId, OsKind, PairingCode};
use hmac::{Hmac, KeyInit, Mac};
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

/// Default lifetime of a 6-digit pairing code (180 seconds).
pub const DEFAULT_PAIRING_TTL_SECS: u64 = 180;

/// Default maximum consecutive pairing attempts before invalidating a code.
pub const DEFAULT_MAX_PAIRING_ATTEMPTS: u8 = 5;

const PAIR_DOMAIN_TAG: &[u8] = b"deskmesh-pair-v1";
const ROLE_CONTROLLER: &[u8] = b"controller";
const ROLE_NODE: &[u8] = b"node";

/// Generate a cryptographically random 6-digit pairing code (`000000`–`999999`).
pub fn generate_pairing_code() -> PairingCode {
    let value: u32 = rand::rng().random_range(0..1_000_000);
    PairingCode::new(format!("{value:06}")).expect("formatted 6-digit pairing code is always valid")
}

/// Current UNIX timestamp in seconds.
pub fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// First message sent by the Controller over `deskmesh-pair/1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairInit {
    pub controller_id: NodeId,
    pub controller_name: String,
    pub controller_os: OsKind,
    pub controller_arch: Arch,
    pub controller_fp: Fingerprint,
    pub spake_msg_a: Vec<u8>,
}

/// Challenge sent back by the Node containing its SPAKE2 message and identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairChallenge {
    pub node_id: NodeId,
    pub node_name: String,
    pub node_os: OsKind,
    pub node_arch: Arch,
    pub node_fp: Fingerprint,
    pub spake_msg_b: Vec<u8>,
}

/// Key-confirmation MAC sent by the Controller proving knowledge of the pairing code and TLS certs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairConfirm {
    pub mac_a: Vec<u8>,
}

/// Final pairing response sent by the Node proving mutual key confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairComplete {
    pub accepted: bool,
    pub mac_b: Vec<u8>,
    pub error: Option<String>,
}

/// Tagged envelope unifying all messages exchanged on `deskmesh-pair/1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum PairingFrame {
    Init(PairInit),
    Challenge(PairChallenge),
    Confirm(PairConfirm),
    Complete(PairComplete),
    Error { reason: String },
}

/// One-time 6-digit pairing ticket held on the Node side.
#[derive(Debug, Clone)]
pub struct PairingTicket {
    pub code: PairingCode,
    pub expires_at_unix_secs: u64,
    pub attempts_remaining: u8,
    pub used: bool,
}

impl PairingTicket {
    pub fn new(code: PairingCode, now_unix_secs: u64) -> Self {
        Self {
            code,
            expires_at_unix_secs: now_unix_secs.saturating_add(DEFAULT_PAIRING_TTL_SECS),
            attempts_remaining: DEFAULT_MAX_PAIRING_ATTEMPTS,
            used: false,
        }
    }

    pub fn is_active(&self, now_unix_secs: u64) -> bool {
        !self.used && self.attempts_remaining > 0 && now_unix_secs < self.expires_at_unix_secs
    }

    /// Consume one pairing attempt, returning an error if expired, exhausted, or already used.
    pub fn consume_attempt(&mut self, now_unix_secs: u64) -> Result<(), CryptoError> {
        if self.used {
            return Err(CryptoError::PairingFailed(
                "pairing code already used".to_string(),
            ));
        }
        if now_unix_secs >= self.expires_at_unix_secs {
            return Err(CryptoError::PairingFailed(
                "pairing code expired".to_string(),
            ));
        }
        if self.attempts_remaining == 0 {
            return Err(CryptoError::PairingFailed(
                "pairing attempts exhausted".to_string(),
            ));
        }
        self.attempts_remaining -= 1;
        Ok(())
    }

    pub fn mark_used(&mut self) {
        self.used = true;
    }
}

fn compute_mac(
    shared_key: &[u8],
    role_tag: &[u8],
    controller_fp: &Fingerprint,
    node_fp: &Fingerprint,
    msg_a: &[u8],
    msg_b: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let mut mac = HmacSha256::new_from_slice(shared_key)
        .map_err(|err| CryptoError::PairingFailed(format!("HMAC init failed: {err}")))?;
    mac.update(PAIR_DOMAIN_TAG);
    mac.update(role_tag);
    mac.update(controller_fp.to_string().as_bytes());
    mac.update(node_fp.to_string().as_bytes());
    mac.update(&(msg_a.len() as u32).to_be_bytes());
    mac.update(msg_a);
    mac.update(&(msg_b.len() as u32).to_be_bytes());
    mac.update(msg_b);
    Ok(mac.finalize().into_bytes().to_vec())
}

fn verify_mac(
    shared_key: &[u8],
    role_tag: &[u8],
    controller_fp: &Fingerprint,
    node_fp: &Fingerprint,
    msg_a: &[u8],
    msg_b: &[u8],
    candidate: &[u8],
) -> Result<(), CryptoError> {
    let mut mac = HmacSha256::new_from_slice(shared_key)
        .map_err(|err| CryptoError::PairingFailed(format!("HMAC init failed: {err}")))?;
    mac.update(PAIR_DOMAIN_TAG);
    mac.update(role_tag);
    mac.update(controller_fp.to_string().as_bytes());
    mac.update(node_fp.to_string().as_bytes());
    mac.update(&(msg_a.len() as u32).to_be_bytes());
    mac.update(msg_a);
    mac.update(&(msg_b.len() as u32).to_be_bytes());
    mac.update(msg_b);
    mac.verify_slice(candidate)
        .map_err(|_| CryptoError::PairingFailed("pairing confirmation MAC mismatch".to_string()))
}

/// Controller-side SPAKE2 pairing session.
pub struct ControllerPairer {
    spake: Option<Spake2<Ed25519Group>>,
    controller_fp: Fingerprint,
    msg_a: Vec<u8>,
    expected_mac_b: Option<Vec<u8>>,
    pending_peer: Option<TrustedPeer>,
}

impl ControllerPairer {
    pub fn start(code: &PairingCode, identity: &PeerIdentity) -> (Self, PairInit) {
        let (spake, msg_a) = Spake2::<Ed25519Group>::start_a(
            &Password::new(code.as_str().as_bytes()),
            &Identity::new(ROLE_CONTROLLER),
            &Identity::new(ROLE_NODE),
        );

        let init = PairInit {
            controller_id: identity.node_id.clone(),
            controller_name: identity.display_name.clone(),
            controller_os: identity.os,
            controller_arch: identity.arch,
            controller_fp: identity.fingerprint.clone(),
            spake_msg_a: msg_a.clone(),
        };

        (
            Self {
                spake: Some(spake),
                controller_fp: identity.fingerprint.clone(),
                msg_a,
                expected_mac_b: None,
                pending_peer: None,
            },
            init,
        )
    }

    /// Process the node's challenge and bind the SPAKE2 key to the actual TLS server fingerprint.
    pub fn handle_challenge(
        &mut self,
        challenge: PairChallenge,
        actual_node_tls_fp: &Fingerprint,
    ) -> Result<PairConfirm, CryptoError> {
        if &challenge.node_fp != actual_node_tls_fp {
            return Err(CryptoError::PairingFailed(
                "node TLS certificate fingerprint does not match PairChallenge".to_string(),
            ));
        }

        let spake = self.spake.take().ok_or_else(|| {
            CryptoError::PairingFailed("SPAKE2 state already consumed".to_string())
        })?;
        let shared_key = spake
            .finish(&challenge.spake_msg_b)
            .map_err(|err| CryptoError::PairingFailed(format!("SPAKE2 finish failed: {err}")))?;

        let mac_a = compute_mac(
            &shared_key,
            ROLE_CONTROLLER,
            &self.controller_fp,
            actual_node_tls_fp,
            &self.msg_a,
            &challenge.spake_msg_b,
        )?;
        let mac_b = compute_mac(
            &shared_key,
            ROLE_NODE,
            &self.controller_fp,
            actual_node_tls_fp,
            &self.msg_a,
            &challenge.spake_msg_b,
        )?;

        self.expected_mac_b = Some(mac_b);
        self.pending_peer = Some(TrustedPeer {
            node_id: challenge.node_id,
            display_name: challenge.node_name,
            fingerprint: actual_node_tls_fp.clone(),
            os: challenge.node_os,
            arch: challenge.node_arch,
            paired_at_unix_secs: unix_now_secs(),
        });

        Ok(PairConfirm { mac_a })
    }

    /// Verify the node's final confirmation tag and yield the persisted `TrustedPeer`.
    pub fn verify_complete(self, complete: PairComplete) -> Result<TrustedPeer, CryptoError> {
        if !complete.accepted {
            return Err(CryptoError::PairingFailed(
                complete
                    .error
                    .unwrap_or_else(|| "node rejected pairing request".to_string()),
            ));
        }

        let expected = self.expected_mac_b.ok_or_else(|| {
            CryptoError::PairingFailed("challenge step not completed".to_string())
        })?;
        let mac_ok: bool = expected.as_slice().ct_eq(complete.mac_b.as_slice()).into();
        if !mac_ok {
            return Err(CryptoError::PairingFailed(
                "node confirmation MAC mismatch".to_string(),
            ));
        }

        self.pending_peer
            .ok_or_else(|| CryptoError::PairingFailed("missing pending peer metadata".to_string()))
    }
}

/// Node-side SPAKE2 pairing session.
pub struct NodePairer {
    shared_key: Vec<u8>,
    controller_fp: Fingerprint,
    node_fp: Fingerprint,
    msg_a: Vec<u8>,
    msg_b: Vec<u8>,
    candidate_peer: TrustedPeer,
}

impl NodePairer {
    /// Respond to a controller's `PairInit`, binding the handshake to the actual client TLS fingerprint.
    pub fn respond(
        ticket: &mut PairingTicket,
        node_identity: &PeerIdentity,
        init: PairInit,
        actual_controller_tls_fp: &Fingerprint,
        now_unix_secs: u64,
    ) -> Result<(Self, PairChallenge), CryptoError> {
        ticket.consume_attempt(now_unix_secs)?;

        if &init.controller_fp != actual_controller_tls_fp {
            return Err(CryptoError::PairingFailed(
                "controller TLS certificate fingerprint does not match PairInit".to_string(),
            ));
        }

        let (spake, msg_b) = Spake2::<Ed25519Group>::start_b(
            &Password::new(ticket.code.as_str().as_bytes()),
            &Identity::new(ROLE_CONTROLLER),
            &Identity::new(ROLE_NODE),
        );
        let shared_key = spake
            .finish(&init.spake_msg_a)
            .map_err(|err| CryptoError::PairingFailed(format!("SPAKE2 finish failed: {err}")))?;

        let challenge = PairChallenge {
            node_id: node_identity.node_id.clone(),
            node_name: node_identity.display_name.clone(),
            node_os: node_identity.os,
            node_arch: node_identity.arch,
            node_fp: node_identity.fingerprint.clone(),
            spake_msg_b: msg_b.clone(),
        };

        let candidate_peer = TrustedPeer {
            node_id: init.controller_id,
            display_name: init.controller_name,
            fingerprint: actual_controller_tls_fp.clone(),
            os: init.controller_os,
            arch: init.controller_arch,
            paired_at_unix_secs: now_unix_secs,
        };

        Ok((
            Self {
                shared_key,
                controller_fp: actual_controller_tls_fp.clone(),
                node_fp: node_identity.fingerprint.clone(),
                msg_a: init.spake_msg_a,
                msg_b,
                candidate_peer,
            },
            challenge,
        ))
    }

    /// Verify the controller's `PairConfirm` MAC and produce `PairComplete` + `TrustedPeer`.
    pub fn verify_confirm(
        self,
        confirm: PairConfirm,
    ) -> Result<(PairComplete, TrustedPeer), CryptoError> {
        verify_mac(
            &self.shared_key,
            ROLE_CONTROLLER,
            &self.controller_fp,
            &self.node_fp,
            &self.msg_a,
            &self.msg_b,
            &confirm.mac_a,
        )?;

        let mac_b = compute_mac(
            &self.shared_key,
            ROLE_NODE,
            &self.controller_fp,
            &self.node_fp,
            &self.msg_a,
            &self.msg_b,
        )?;

        Ok((
            PairComplete {
                accepted: true,
                mac_b,
                error: None,
            },
            self.candidate_peer,
        ))
    }
}
