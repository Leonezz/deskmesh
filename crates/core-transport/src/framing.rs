use crate::TransportError;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// ALPN protocol name for strict pinned-fingerprint mTLS control and file transfer streams.
pub const ALPN_CONTROL: &[u8] = b"deskmesh/1";

/// ALPN protocol name for one-time SPAKE2 6-digit pairing sessions.
pub const ALPN_PAIRING: &[u8] = b"deskmesh-pair/1";

/// Maximum permitted length of a single length-prefixed JSON control/pairing frame (16 MiB).
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// First-byte prefix identifying the purpose of a multiplexed QUIC stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum StreamKind {
    Pairing = 0x00,
    Control = 0x01,
    FileTransfer = 0x02,
}

impl StreamKind {
    pub fn from_prefix(byte: u8) -> Option<Self> {
        match byte {
            0x00 => Some(Self::Pairing),
            0x01 => Some(Self::Control),
            0x02 => Some(Self::FileTransfer),
            _ => None,
        }
    }
}

/// Write a single `StreamKind` prefix byte to a newly opened stream.
pub async fn write_stream_kind<W: AsyncWrite + Unpin>(
    writer: &mut W,
    kind: StreamKind,
) -> Result<(), TransportError> {
    writer
        .write_all(&[kind as u8])
        .await
        .map_err(|err| TransportError::Stream(format!("write stream prefix: {err}")))
}

/// Read and validate the leading `StreamKind` prefix byte of an incoming stream.
pub async fn read_stream_kind<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<StreamKind, TransportError> {
    let mut prefix = [0u8; 1];
    reader
        .read_exact(&mut prefix)
        .await
        .map_err(|err| TransportError::Stream(format!("read stream prefix: {err}")))?;
    StreamKind::from_prefix(prefix[0]).ok_or(TransportError::UnknownStreamPrefix(prefix[0]))
}

/// Write a `u32` big-endian length-prefixed JSON frame to any async writer (QUIC or local IPC).
///
/// Intentionally unbuffered so callers (such as `FileTransfer`) can follow headers directly with
/// raw binary bytes without risking read-ahead corruption.
pub async fn write_frame<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    message: &T,
) -> Result<(), TransportError> {
    let payload = serde_json::to_vec(message)
        .map_err(|err| TransportError::Codec(format!("serialize frame: {err}")))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(TransportError::Codec(format!(
            "frame size {} exceeds limit {}",
            payload.len(),
            MAX_FRAME_BYTES
        )));
    }
    let len_bytes = (payload.len() as u32).to_be_bytes();
    writer
        .write_all(&len_bytes)
        .await
        .map_err(|err| TransportError::Stream(format!("write frame length: {err}")))?;
    writer
        .write_all(&payload)
        .await
        .map_err(|err| TransportError::Stream(format!("write frame payload: {err}")))?;
    writer
        .flush()
        .await
        .map_err(|err| TransportError::Stream(format!("flush frame: {err}")))?;
    Ok(())
}

/// Read a `u32` big-endian length-prefixed JSON frame from any async reader (QUIC or local IPC).
pub async fn read_frame<R: AsyncRead + Unpin, T: DeserializeOwned>(
    reader: &mut R,
) -> Result<T, TransportError> {
    let mut len_buf = [0u8; 4];
    reader
        .read_exact(&mut len_buf)
        .await
        .map_err(|err| TransportError::Stream(format!("read frame length: {err}")))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(TransportError::Codec(format!(
            "incoming frame size {len} exceeds limit {MAX_FRAME_BYTES}"
        )));
    }

    let mut payload = vec![0u8; len];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(|err| TransportError::Stream(format!("read frame payload: {err}")))?;
    serde_json::from_slice(&payload)
        .map_err(|err| TransportError::Codec(format!("deserialize frame: {err}")))
}
