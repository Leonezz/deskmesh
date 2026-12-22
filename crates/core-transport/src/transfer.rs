use crate::{TransportError, read_frame, write_frame, write_stream_kind, StreamKind};
use deskmesh_protocol::{
    FileTransferAck, FileTransferHeader, FileTransferTrailer, PermissionLevel, TransferDirection,
};
use quinn::{Connection, RecvStream, SendStream};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CHUNK_SIZE: usize = 64 * 1024;

/// Compute a hex SHA-256 digest of a local file by streaming 64 KiB chunks.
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

/// Push a local file directly to a remote Node over a dedicated `FileTransfer` QUIC stream.
pub async fn push_file_stream(
    conn: &Connection,
    local_path: &Path,
    remote_path: &str,
    overwrite: bool,
) -> Result<FileTransferAck, TransportError> {
    let start = Instant::now();
    let (total_bytes, sha256_hex) = hash_file(local_path).await?;
    let transfer_id = format!("push-{total_bytes}-{}", &sha256_hex[..8.min(sha256_hex.len())]);

    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|err| TransportError::Disconnected(err.to_string()))?;

    let header = FileTransferHeader {
        transfer_id,
        direction: TransferDirection::Push,
        remote_path: remote_path.to_string(),
        total_bytes,
        sha256_hex: Some(sha256_hex.clone()),
        overwrite,
    };

    write_stream_kind(&mut send, StreamKind::FileTransfer).await?;
    write_frame(&mut send, &header).await?;

    let mut file = tokio::fs::File::open(local_path)
        .await
        .map_err(|err| TransportError::Stream(format!("open {}: {err}", local_path.display())))?;
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut sent = 0u64;
    while sent < total_bytes {
        let n = file
            .read(&mut buf)
            .await
            .map_err(|err| TransportError::Stream(format!("read {}: {err}", local_path.display())))?;
        if n == 0 {
            break;
        }
        if let Err(err) = send.write_all(&buf[..n]).await {
            if let Ok(mut ack) = read_frame::<FileTransferAck>(&mut recv).await {
                ack.elapsed_ms = start.elapsed().as_millis() as u64;
                return Ok(ack);
            }
            return Err(TransportError::Stream(format!("send chunk: {err}")));
        }
        sent += n as u64;
    }

    if let Err(err) = write_frame(
        &mut send,
        &FileTransferTrailer {
            total_bytes: sent,
            sha256_hex,
        },
    )
    .await
    {
        if let Ok(mut ack) = read_frame::<FileTransferAck>(&mut recv).await {
            ack.elapsed_ms = start.elapsed().as_millis() as u64;
            return Ok(ack);
        }
        return Err(err);
    }

    if let Err(err) = send.finish() {
        if let Ok(mut ack) = read_frame::<FileTransferAck>(&mut recv).await {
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
    if local_path.exists() && !overwrite {
        return Ok(FileTransferAck {
            ok: false,
            bytes_transferred: 0,
            sha256_hex: String::new(),
            elapsed_ms: 0,
            error: Some(format!("destination already exists: {}", local_path.display())),
        });
    }

    let start = Instant::now();
    let transfer_id = format!("pull-{}", start.elapsed().as_nanos());
    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|err| TransportError::Disconnected(err.to_string()))?;

    let header = FileTransferHeader {
        transfer_id,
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

    let response_header: FileTransferHeader = read_frame(&mut recv).await?;
    if let Some(parent) = local_path.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent).await.map_err(|err| {
                TransportError::Stream(format!("create dir {}: {err}", parent.display()))
            })?;
        }
    }

    let tmp_path = local_path.with_extension("deskmesh.part");
    let mut file = tokio::fs::File::create(&tmp_path)
        .await
        .map_err(|err| TransportError::Stream(format!("create {}: {err}", tmp_path.display())))?;

    let mut hasher = Sha256::new();
    let mut remaining = response_header.total_bytes;
    let mut buf = vec![0u8; CHUNK_SIZE];
    while remaining > 0 {
        let to_read = (remaining as usize).min(CHUNK_SIZE);
        recv.read_exact(&mut buf[..to_read])
            .await
            .map_err(|err| TransportError::Stream(format!("recv chunk: {err}")))?;
        file.write_all(&buf[..to_read])
            .await
            .map_err(|err| TransportError::Stream(format!("write chunk: {err}")))?;
        hasher.update(&buf[..to_read]);
        remaining -= to_read as u64;
    }
    file.flush()
        .await
        .map_err(|err| TransportError::Stream(format!("flush {}: {err}", tmp_path.display())))?;
    drop(file);

    let trailer: FileTransferTrailer = read_frame(&mut recv).await?;
    let actual_sha256 = hex::encode(hasher.finalize());
    if actual_sha256 != trailer.sha256_hex {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Ok(FileTransferAck {
            ok: false,
            bytes_transferred: response_header.total_bytes,
            sha256_hex: actual_sha256.clone(),
            elapsed_ms: start.elapsed().as_millis() as u64,
            error: Some(format!(
                "SHA-256 mismatch: expected {}, got {}",
                trailer.sha256_hex, actual_sha256
            )),
        });
    }

    tokio::fs::rename(&tmp_path, local_path).await.map_err(|err| {
        TransportError::Stream(format!("rename to {}: {err}", local_path.display()))
    })?;

    Ok(FileTransferAck {
        ok: true,
        bytes_transferred: response_header.total_bytes,
        sha256_hex: actual_sha256,
        elapsed_ms: start.elapsed().as_millis() as u64,
        error: None,
    })
}

/// Handle an incoming `StreamKind::FileTransfer` stream on the Node side.
pub async fn handle_incoming_file_transfer(
    send: &mut SendStream,
    recv: &mut RecvStream,
    permission: PermissionLevel,
    kill_switch_active: bool,
) {
    let start = Instant::now();
    let header: FileTransferHeader = match read_frame(recv).await {
        Ok(h) => h,
        Err(err) => {
            let _ = write_frame(
                send,
                &FileTransferAck {
                    ok: false,
                    bytes_transferred: 0,
                    sha256_hex: String::new(),
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    error: Some(format!("invalid header: {err}")),
                },
            )
            .await;
            let _ = send.finish();
            return;
        }
    };

    if kill_switch_active {
        let _ = write_frame(
            send,
            &FileTransferAck {
                ok: false,
                bytes_transferred: 0,
                sha256_hex: String::new(),
                elapsed_ms: start.elapsed().as_millis() as u64,
                error: Some("emergency stop active; file transfer suspended".to_string()),
            },
        )
        .await;
        let _ = send.finish();
        return;
    }

    match header.direction {
        TransferDirection::Push => {
            if permission == PermissionLevel::ReadOnly {
                let _ = write_frame(
                    send,
                    &FileTransferAck {
                        ok: false,
                        bytes_transferred: 0,
                        sha256_hex: String::new(),
                        elapsed_ms: start.elapsed().as_millis() as u64,
                        error: Some("permission denied: ReadOnly node cannot accept push_file".to_string()),
                    },
                )
                .await;
                let _ = send.finish();
                return;
            }

            let target = Path::new(&header.remote_path);
            if target.exists() && !header.overwrite {
                let _ = write_frame(
                    send,
                    &FileTransferAck {
                        ok: false,
                        bytes_transferred: 0,
                        sha256_hex: String::new(),
                        elapsed_ms: start.elapsed().as_millis() as u64,
                        error: Some(format!("file already exists: {}", target.display())),
                    },
                )
                .await;
                let _ = send.finish();
                return;
            }

            if let Some(parent) = target.parent() {
                if !parent.as_os_str().is_empty() {
                    if let Err(err) = tokio::fs::create_dir_all(parent).await {
                        let _ = write_frame(
                            send,
                            &FileTransferAck {
                                ok: false,
                                bytes_transferred: 0,
                                sha256_hex: String::new(),
                                elapsed_ms: start.elapsed().as_millis() as u64,
                                error: Some(format!("mkdir failed: {err}")),
                            },
                        )
                        .await;
                        let _ = send.finish();
                        return;
                    }
                }
            }

            let tmp_path = target.with_extension("deskmesh.part");
            let mut file = match tokio::fs::File::create(&tmp_path).await {
                Ok(f) => f,
                Err(err) => {
                    let _ = write_frame(
                        send,
                        &FileTransferAck {
                            ok: false,
                            bytes_transferred: 0,
                            sha256_hex: String::new(),
                            elapsed_ms: start.elapsed().as_millis() as u64,
                            error: Some(format!("create file failed: {err}")),
                        },
                    )
                    .await;
                    let _ = send.finish();
                    return;
                }
            };

            let mut hasher = Sha256::new();
            let mut remaining = header.total_bytes;
            let mut buf = vec![0u8; CHUNK_SIZE];
            while remaining > 0 {
                let to_read = (remaining as usize).min(CHUNK_SIZE);
                if let Err(err) = recv.read_exact(&mut buf[..to_read]).await {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    let _ = write_frame(
                        send,
                        &FileTransferAck {
                            ok: false,
                            bytes_transferred: header.total_bytes - remaining,
                            sha256_hex: String::new(),
                            elapsed_ms: start.elapsed().as_millis() as u64,
                            error: Some(format!("stream read failed: {err}")),
                        },
                    )
                    .await;
                    let _ = send.finish();
                    return;
                }
                if let Err(err) = file.write_all(&buf[..to_read]).await {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    let _ = write_frame(
                        send,
                        &FileTransferAck {
                            ok: false,
                            bytes_transferred: header.total_bytes - remaining,
                            sha256_hex: String::new(),
                            elapsed_ms: start.elapsed().as_millis() as u64,
                            error: Some(format!("disk write failed: {err}")),
                        },
                    )
                    .await;
                    let _ = send.finish();
                    return;
                }
                hasher.update(&buf[..to_read]);
                remaining -= to_read as u64;
            }
            let _ = file.flush().await;
            drop(file);

            let trailer: FileTransferTrailer = match read_frame(recv).await {
                Ok(t) => t,
                Err(err) => {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    let _ = write_frame(
                        send,
                        &FileTransferAck {
                            ok: false,
                            bytes_transferred: header.total_bytes,
                            sha256_hex: String::new(),
                            elapsed_ms: start.elapsed().as_millis() as u64,
                            error: Some(format!("missing trailer: {err}")),
                        },
                    )
                    .await;
                    let _ = send.finish();
                    return;
                }
            };

            let actual_sha = hex::encode(hasher.finalize());
            if actual_sha != trailer.sha256_hex {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                let _ = write_frame(
                    send,
                    &FileTransferAck {
                        ok: false,
                        bytes_transferred: header.total_bytes,
                        sha256_hex: actual_sha,
                        elapsed_ms: start.elapsed().as_millis() as u64,
                        error: Some("SHA-256 checksum mismatch".to_string()),
                    },
                )
                .await;
                let _ = send.finish();
                return;
            }

            let rename_res = tokio::fs::rename(&tmp_path, target).await;
            let ack = match rename_res {
                Ok(()) => FileTransferAck {
                    ok: true,
                    bytes_transferred: header.total_bytes,
                    sha256_hex: actual_sha,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    error: None,
                },
                Err(err) => FileTransferAck {
                    ok: false,
                    bytes_transferred: header.total_bytes,
                    sha256_hex: actual_sha,
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    error: Some(format!("rename failed: {err}")),
                },
            };
            let _ = write_frame(send, &ack).await;
            let _ = send.finish();
        }
        TransferDirection::Pull => {
            let source = Path::new(&header.remote_path);
            let (total_bytes, sha256_hex) = match hash_file(source).await {
                Ok(meta) => meta,
                Err(_) => {
                    let _ = send.finish();
                    return;
                }
            };

            let resp_header = FileTransferHeader {
                transfer_id: header.transfer_id,
                direction: TransferDirection::Pull,
                remote_path: header.remote_path.clone(),
                total_bytes,
                sha256_hex: Some(sha256_hex.clone()),
                overwrite: true,
            };
            if write_frame(send, &resp_header).await.is_err() {
                let _ = send.finish();
                return;
            }

            if let Ok(mut file) = tokio::fs::File::open(source).await {
                let mut buf = vec![0u8; CHUNK_SIZE];
                let mut sent = 0u64;
                while sent < total_bytes {
                    match file.read(&mut buf).await {
                        Ok(0) => break,
                        Ok(n) => {
                            if send.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                            sent += n as u64;
                        }
                        Err(_) => break,
                    }
                }
                let _ = write_frame(
                    send,
                    &FileTransferTrailer {
                        total_bytes: sent,
                        sha256_hex,
                    },
                )
                .await;
            }
            let _ = send.finish();
        }
    }
}
