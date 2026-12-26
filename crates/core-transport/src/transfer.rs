use crate::{
    NodeRequestHandler, StreamKind, TransportError, read_frame, write_frame, write_stream_kind,
};
use deskmesh_protocol::{
    FileTransferAck, FileTransferHeader, FileTransferTrailer, PullStreamStart, TransferDirection,
};
use quinn::{Connection, RecvStream, SendStream};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader, BufWriter};

const CHUNK_SIZE: usize = 256 * 1024;
const DISK_IO_BUF_SIZE: usize = 512 * 1024;
static TRANSFER_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_transfer_id(prefix: &str) -> String {
    let seq = TRANSFER_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{seq}")
}

/// Compute a hex SHA-256 digest and byte size of a local file synchronously.
pub fn hash_file_sync(path: &Path) -> Result<(u64, String), TransportError> {
    let mut file = File::open(path)
        .map_err(|err| TransportError::Stream(format!("open {}: {err}", path.display())))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|err| TransportError::Stream(format!("read {}: {err}", path.display())))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((total, hex::encode(hasher.finalize())))
}

/// Compute a hex SHA-256 digest and byte size of a local file by streaming 64 KiB chunks.
pub async fn hash_file(path: &Path) -> Result<(u64, String), TransportError> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|err| TransportError::Stream(format!("open {}: {err}", path.display())))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .await
            .map_err(|err| TransportError::Stream(format!("read {}: {err}", path.display())))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((total, hex::encode(hasher.finalize())))
}

fn make_ack(
    ok: bool,
    bytes_transferred: u64,
    sha256_hex: String,
    start: Instant,
    error: Option<String>,
) -> FileTransferAck {
    FileTransferAck {
        ok,
        bytes_transferred,
        sha256_hex,
        elapsed_ms: start.elapsed().as_millis() as u64,
        error,
    }
}

async fn send_ack(
    send: &mut SendStream,
    ok: bool,
    bytes_transferred: u64,
    sha256_hex: String,
    start: Instant,
    error: Option<String>,
) {
    let ack = make_ack(ok, bytes_transferred, sha256_hex, start, error);
    let _ = write_frame(send, &ack).await;
    let _ = send.finish();
}

fn parent_or_dot(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Push a local file directly to a remote Node in a single pass with streaming SHA-256 verification.
pub async fn push_file_stream(
    conn: &Connection,
    local_path: &Path,
    remote_path: &str,
    overwrite: bool,
) -> Result<FileTransferAck, TransportError> {
    let start = Instant::now();
    let file = tokio::fs::File::open(local_path)
        .await
        .map_err(|err| TransportError::Stream(format!("open {}: {err}", local_path.display())))?;
    let total_bytes = file
        .metadata()
        .await
        .map_err(|err| TransportError::Stream(format!("stat {}: {err}", local_path.display())))?
        .len();

    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|err| TransportError::Disconnected(err.to_string()))?;

    let header = FileTransferHeader {
        transfer_id: next_transfer_id("push"),
        direction: TransferDirection::Push,
        remote_path: remote_path.to_string(),
        total_bytes,
        sha256_hex: None,
        overwrite,
    };

    write_stream_kind(&mut send, StreamKind::FileTransfer).await?;
    write_frame(&mut send, &header).await?;

    let mut reader = BufReader::with_capacity(DISK_IO_BUF_SIZE, file);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut sent = 0u64;
    while sent < total_bytes {
        let n = reader.read(&mut buf).await.map_err(|err| {
            TransportError::Stream(format!("read {}: {err}", local_path.display()))
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        if let Err(err) = send.write_all(&buf[..n]).await {
            if let Ok(mut ack) = read_frame::<_, FileTransferAck>(&mut recv).await {
                ack.elapsed_ms = start.elapsed().as_millis() as u64;
                return Ok(ack);
            }
            return Err(TransportError::Stream(format!("send chunk: {err}")));
        }
        sent += n as u64;
    }

    let sha256_hex = hex::encode(hasher.finalize());
    if let Err(err) = write_frame(
        &mut send,
        &FileTransferTrailer {
            total_bytes: sent,
            sha256_hex,
        },
    )
    .await
    {
        if let Ok(mut ack) = read_frame::<_, FileTransferAck>(&mut recv).await {
            ack.elapsed_ms = start.elapsed().as_millis() as u64;
            return Ok(ack);
        }
        return Err(err);
    }

    if let Err(err) = send.finish() {
        if let Ok(mut ack) = read_frame::<_, FileTransferAck>(&mut recv).await {
            ack.elapsed_ms = start.elapsed().as_millis() as u64;
            return Ok(ack);
        }
        return Err(TransportError::Stream(format!("finish push stream: {err}")));
    }

    let mut ack: FileTransferAck = read_frame(&mut recv).await?;
    ack.elapsed_ms = start.elapsed().as_millis() as u64;
    Ok(ack)
}

/// Pull a remote file directly to local disk over a dedicated `FileTransfer` QUIC stream.
pub async fn pull_file_stream(
    conn: &Connection,
    remote_path: &str,
    local_path: &Path,
    overwrite: bool,
) -> Result<FileTransferAck, TransportError> {
    let start = Instant::now();
    if local_path.exists() && !overwrite {
        return Ok(make_ack(
            false,
            0,
            String::new(),
            start,
            Some(format!(
                "destination already exists: {}",
                local_path.display()
            )),
        ));
    }

    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|err| TransportError::Disconnected(err.to_string()))?;

    let header = FileTransferHeader {
        transfer_id: next_transfer_id("pull"),
        direction: TransferDirection::Pull,
        remote_path: remote_path.to_string(),
        total_bytes: 0,
        sha256_hex: None,
        overwrite,
    };

    write_stream_kind(&mut send, StreamKind::FileTransfer).await?;
    write_frame(&mut send, &header).await?;
    send.finish()
        .map_err(|err| TransportError::Stream(format!("finish pull request: {err}")))?;

    let response_header = match read_frame::<_, PullStreamStart>(&mut recv).await? {
        PullStreamStart::Ready(h) => h,
        PullStreamStart::Error { message } => {
            return Ok(make_ack(false, 0, String::new(), start, Some(message)));
        }
    };

    let parent = parent_or_dot(local_path);
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|err| TransportError::Stream(format!("create dir {}: {err}", parent.display())))?;

    let tmp = tempfile::Builder::new()
        .prefix(".deskmesh-part-")
        .tempfile_in(parent)
        .map_err(|err| TransportError::Stream(format!("create temp file: {err}")))?;
    let std_file = tmp
        .reopen()
        .map_err(|err| TransportError::Stream(format!("reopen temp file: {err}")))?;
    let file = tokio::fs::File::from_std(std_file);
    let mut writer = BufWriter::with_capacity(DISK_IO_BUF_SIZE, file);

    let mut hasher = Sha256::new();
    let mut remaining = response_header.total_bytes;
    let mut buf = vec![0u8; CHUNK_SIZE];
    while remaining > 0 {
        let to_read = (remaining as usize).min(CHUNK_SIZE);
        let n = AsyncReadExt::read(&mut recv, &mut buf[..to_read])
            .await
            .map_err(|err| TransportError::Stream(format!("recv chunk: {err}")))?;
        if n == 0 {
            return Err(TransportError::Stream(
                "recv chunk: unexpected EOF".to_string(),
            ));
        }
        writer
            .write_all(&buf[..n])
            .await
            .map_err(|err| TransportError::Stream(format!("write chunk: {err}")))?;
        hasher.update(&buf[..n]);
        remaining -= n as u64;
    }
    writer
        .flush()
        .await
        .map_err(|err| TransportError::Stream(format!("flush temp file: {err}")))?;
    let file = writer.into_inner();
    file.sync_all()
        .await
        .map_err(|err| TransportError::Stream(format!("sync temp file: {err}")))?;
    drop(file);

    let trailer: FileTransferTrailer = read_frame(&mut recv).await?;
    let actual_sha256 = hex::encode(hasher.finalize());
    if trailer.total_bytes != response_header.total_bytes {
        return Ok(make_ack(
            false,
            response_header.total_bytes,
            actual_sha256,
            start,
            Some(format!(
                "byte count mismatch: expected {}, got {}",
                response_header.total_bytes, trailer.total_bytes
            )),
        ));
    }
    if actual_sha256 != trailer.sha256_hex {
        return Ok(make_ack(
            false,
            response_header.total_bytes,
            actual_sha256.clone(),
            start,
            Some(format!(
                "SHA-256 mismatch: expected {}, got {}",
                trailer.sha256_hex, actual_sha256
            )),
        ));
    }

    tmp.persist(local_path).map_err(|err| {
        TransportError::Stream(format!("rename to {}: {}", local_path.display(), err.error))
    })?;

    Ok(make_ack(
        true,
        response_header.total_bytes,
        actual_sha256,
        start,
        None,
    ))
}

/// Handle an incoming `StreamKind::FileTransfer` stream using the injected `NodeRequestHandler`
/// for authorization policy.
pub async fn handle_incoming_file_transfer(
    send: &mut SendStream,
    recv: &mut RecvStream,
    handler: &dyn NodeRequestHandler,
) {
    let start = Instant::now();
    let header: FileTransferHeader = match read_frame(recv).await {
        Ok(h) => h,
        Err(err) => {
            send_ack(
                send,
                false,
                0,
                String::new(),
                start,
                Some(format!("invalid header: {err}")),
            )
            .await;
            return;
        }
    };

    let resolved_path = handler.resolve_transfer_path(&header.remote_path);
    let resolved_str = resolved_path.to_string_lossy();
    if let Err(reason) = handler
        .authorize_file_transfer(header.direction, resolved_str.as_ref())
        .await
    {
        match header.direction {
            TransferDirection::Push => {
                send_ack(send, false, 0, String::new(), start, Some(reason)).await;
            }
            TransferDirection::Pull => {
                let _ = write_frame(send, &PullStreamStart::Error { message: reason }).await;
                let _ = send.finish();
            }
        }
        return;
    }

    match header.direction {
        TransferDirection::Push => {
            let target = resolved_path.as_path();
            if target.exists() && !header.overwrite {
                send_ack(
                    send,
                    false,
                    0,
                    String::new(),
                    start,
                    Some(format!("file already exists: {}", target.display())),
                )
                .await;
                return;
            }

            let parent = parent_or_dot(target);
            if let Err(err) = tokio::fs::create_dir_all(parent).await {
                send_ack(
                    send,
                    false,
                    0,
                    String::new(),
                    start,
                    Some(format!("mkdir failed: {err}")),
                )
                .await;
                return;
            }

            let tmp = match tempfile::Builder::new()
                .prefix(".deskmesh-part-")
                .tempfile_in(parent)
            {
                Ok(t) => t,
                Err(err) => {
                    send_ack(
                        send,
                        false,
                        0,
                        String::new(),
                        start,
                        Some(format!("create temp file failed: {err}")),
                    )
                    .await;
                    return;
                }
            };
            let std_file = match tmp.reopen() {
                Ok(f) => f,
                Err(err) => {
                    send_ack(
                        send,
                        false,
                        0,
                        String::new(),
                        start,
                        Some(format!("reopen temp file failed: {err}")),
                    )
                    .await;
                    return;
                }
            };
            let file = tokio::fs::File::from_std(std_file);
            let mut writer = BufWriter::with_capacity(DISK_IO_BUF_SIZE, file);

            let mut hasher = Sha256::new();
            let mut remaining = header.total_bytes;
            let mut buf = vec![0u8; CHUNK_SIZE];
            while remaining > 0 {
                let to_read = (remaining as usize).min(CHUNK_SIZE);
                let n = match AsyncReadExt::read(recv, &mut buf[..to_read]).await {
                    Ok(0) => {
                        send_ack(
                            send,
                            false,
                            header.total_bytes - remaining,
                            String::new(),
                            start,
                            Some("stream read failed: unexpected EOF".to_string()),
                        )
                        .await;
                        return;
                    }
                    Ok(n) => n,
                    Err(err) => {
                        send_ack(
                            send,
                            false,
                            header.total_bytes - remaining,
                            String::new(),
                            start,
                            Some(format!("stream read failed: {err}")),
                        )
                        .await;
                        return;
                    }
                };
                if let Err(err) = writer.write_all(&buf[..n]).await {
                    send_ack(
                        send,
                        false,
                        header.total_bytes - remaining,
                        String::new(),
                        start,
                        Some(format!("disk write failed: {err}")),
                    )
                    .await;
                    return;
                }
                hasher.update(&buf[..n]);
                remaining -= n as u64;
            }
            let _ = writer.flush().await;
            let file = writer.into_inner();
            let _ = file.sync_all().await;
            drop(file);

            let trailer: FileTransferTrailer = match read_frame(recv).await {
                Ok(t) => t,
                Err(err) => {
                    send_ack(
                        send,
                        false,
                        header.total_bytes,
                        String::new(),
                        start,
                        Some(format!("missing trailer: {err}")),
                    )
                    .await;
                    return;
                }
            };

            let actual_sha = hex::encode(hasher.finalize());
            if trailer.total_bytes != header.total_bytes {
                send_ack(
                    send,
                    false,
                    header.total_bytes,
                    actual_sha,
                    start,
                    Some("byte count mismatch".to_string()),
                )
                .await;
                return;
            }
            if actual_sha != trailer.sha256_hex {
                send_ack(
                    send,
                    false,
                    header.total_bytes,
                    actual_sha,
                    start,
                    Some("SHA-256 checksum mismatch".to_string()),
                )
                .await;
                return;
            }

            match tmp.persist(target) {
                Ok(_) => send_ack(send, true, header.total_bytes, actual_sha, start, None).await,
                Err(err) => {
                    send_ack(
                        send,
                        false,
                        header.total_bytes,
                        actual_sha,
                        start,
                        Some(format!("rename failed: {}", err.error)),
                    )
                    .await;
                }
            }
        }
        TransferDirection::Pull => {
            let source = resolved_path.as_path();
            let file = match tokio::fs::File::open(source).await {
                Ok(f) => f,
                Err(err) => {
                    let _ = write_frame(
                        send,
                        &PullStreamStart::Error {
                            message: format!("open {}: {err}", source.display()),
                        },
                    )
                    .await;
                    let _ = send.finish();
                    return;
                }
            };
            let total_bytes = match file.metadata().await {
                Ok(m) => m.len(),
                Err(err) => {
                    let _ = write_frame(
                        send,
                        &PullStreamStart::Error {
                            message: format!("stat {}: {err}", source.display()),
                        },
                    )
                    .await;
                    let _ = send.finish();
                    return;
                }
            };

            let resp_header = FileTransferHeader {
                transfer_id: header.transfer_id,
                direction: TransferDirection::Pull,
                remote_path: header.remote_path,
                total_bytes,
                sha256_hex: None,
                overwrite: true,
            };
            if write_frame(send, &PullStreamStart::Ready(resp_header))
                .await
                .is_err()
            {
                let _ = send.finish();
                return;
            }

            let mut reader = BufReader::with_capacity(DISK_IO_BUF_SIZE, file);
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; CHUNK_SIZE];
            let mut sent = 0u64;
            while sent < total_bytes {
                match reader.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        hasher.update(&buf[..n]);
                        if send.write_all(&buf[..n]).await.is_err() {
                            let _ = send.finish();
                            return;
                        }
                        sent += n as u64;
                    }
                    Err(_) => {
                        let _ = send.finish();
                        return;
                    }
                }
            }
            let _ = write_frame(
                send,
                &FileTransferTrailer {
                    total_bytes: sent,
                    sha256_hex: hex::encode(hasher.finalize()),
                },
            )
            .await;
            let _ = send.finish();
        }
    }
}
