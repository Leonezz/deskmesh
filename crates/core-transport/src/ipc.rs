use crate::{MAX_FRAME_BYTES, TransportError};
use serde::{Serialize, de::DeserializeOwned};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Expand a leading `~/` prefix in an IPC path to `$HOME` / `%USERPROFILE%`.
pub fn expand_ipc_path(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
            return PathBuf::from(home).join(rest).to_string_lossy().into_owned();
        }
    }
    raw.to_string()
}

/// Default local IPC endpoint for the Controller daemon.
pub fn default_controller_ipc_path() -> String {
    if cfg!(windows) {
        r"\\.\pipe\deskmesh-controller".to_string()
    } else {
        expand_ipc_path("~/.deskmesh/controller.sock")
    }
}

/// Default local IPC endpoint for the split-privilege Desktop Worker.
pub fn default_worker_ipc_path() -> String {
    if cfg!(windows) {
        r"\\.\pipe\deskmesh-worker".to_string()
    } else {
        expand_ipc_path("~/.deskmesh/worker.sock")
    }
}

async fn write_ipc_frame<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    msg: &T,
) -> Result<(), TransportError> {
    let payload = serde_json::to_vec(msg)
        .map_err(|err| TransportError::Codec(format!("serialize IPC frame: {err}")))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(TransportError::Codec(format!(
            "IPC frame size {} exceeds limit {}",
            payload.len(),
            MAX_FRAME_BYTES
        )));
    }
    let len = (payload.len() as u32).to_be_bytes();
    writer
        .write_all(&len)
        .await
        .map_err(|err| TransportError::Stream(format!("write IPC length: {err}")))?;
    writer
        .write_all(&payload)
        .await
        .map_err(|err| TransportError::Stream(format!("write IPC payload: {err}")))?;
    writer
        .flush()
        .await
        .map_err(|err| TransportError::Stream(format!("flush IPC frame: {err}")))?;
    Ok(())
}

async fn read_ipc_frame<R: AsyncRead + Unpin, T: DeserializeOwned>(
    reader: &mut R,
) -> Result<T, TransportError> {
    let mut len_buf = [0u8; 4];
    reader
        .read_exact(&mut len_buf)
        .await
        .map_err(|err| TransportError::Stream(format!("read IPC length: {err}")))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(TransportError::Codec(format!(
            "incoming IPC frame size {len} exceeds limit {MAX_FRAME_BYTES}"
        )));
    }
    let mut payload = vec![0u8; len];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(|err| TransportError::Stream(format!("read IPC payload: {err}")))?;
    serde_json::from_slice(&payload)
        .map_err(|err| TransportError::Codec(format!("deserialize IPC frame: {err}")))
}

/// Send a single request over local IPC and await one response.
#[cfg(unix)]
pub async fn ipc_call<Req, Resp>(ipc_path: &str, request: &Req) -> Result<Resp, TransportError>
where
    Req: Serialize,
    Resp: DeserializeOwned,
{
    let expanded = expand_ipc_path(ipc_path);
    let mut stream = tokio::net::UnixStream::connect(&expanded)
        .await
        .map_err(|err| TransportError::Connect(format!("connect IPC {expanded}: {err}")))?;
    write_ipc_frame(&mut stream, request).await?;
    read_ipc_frame(&mut stream).await
}

/// Serve length-prefixed JSON request/response exchanges over a Unix Domain Socket.
#[cfg(unix)]
pub async fn serve_ipc<Req, Resp, F, Fut>(
    ipc_path: &str,
    handler: F,
) -> Result<(), TransportError>
where
    Req: DeserializeOwned + Send + 'static,
    Resp: Serialize + Send + Sync + 'static,
    F: Fn(Req) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Resp> + Send + 'static,
{
    let expanded = expand_ipc_path(ipc_path);
    let path = PathBuf::from(&expanded);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| {
                TransportError::Bind(format!("create IPC dir {}: {err}", parent.display()))
            })?;
        }
    }
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }

    let listener = tokio::net::UnixListener::bind(&path)
        .map_err(|err| TransportError::Bind(format!("bind IPC {}: {err}", path.display())))?;
    let handler = Arc::new(handler);

    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|err| TransportError::Stream(format!("accept IPC: {err}")))?;
        let handler = handler.clone();
        tokio::spawn(async move {
            let Ok(req) = read_ipc_frame::<_, Req>(&mut stream).await else {
                return;
            };
            let resp = handler(req).await;
            let _ = write_ipc_frame(&mut stream, &resp).await;
        });
    }
}

/// Send a single request over Windows Named Pipe local IPC and await one response.
#[cfg(windows)]
pub async fn ipc_call<Req, Resp>(ipc_path: &str, request: &Req) -> Result<Resp, TransportError>
where
    Req: Serialize,
    Resp: DeserializeOwned,
{
    use tokio::net::windows::named_pipe::ClientOptions;

    let mut client = ClientOptions::new()
        .open(ipc_path)
        .map_err(|err| TransportError::Connect(format!("connect pipe {ipc_path}: {err}")))?;
    write_ipc_frame(&mut client, request).await?;
    read_ipc_frame(&mut client).await
}

/// Serve length-prefixed JSON request/response exchanges over a Windows Named Pipe.
#[cfg(windows)]
pub async fn serve_ipc<Req, Resp, F, Fut>(
    ipc_path: &str,
    handler: F,
) -> Result<(), TransportError>
where
    Req: DeserializeOwned + Send + 'static,
    Resp: Serialize + Send + Sync + 'static,
    F: Fn(Req) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Resp> + Send + 'static,
{
    use tokio::net::windows::named_pipe::ServerOptions;

    let handler = Arc::new(handler);
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(ipc_path)
        .map_err(|err| TransportError::Bind(format!("create pipe {ipc_path}: {err}")))?;

    loop {
        server
            .connect()
            .await
            .map_err(|err| TransportError::Stream(format!("accept pipe: {err}")))?;
        let mut connected = server;
        server = ServerOptions::new()
            .create(ipc_path)
            .map_err(|err| TransportError::Bind(format!("recreate pipe {ipc_path}: {err}")))?;
        let handler = handler.clone();
        tokio::spawn(async move {
            let Ok(req) = read_ipc_frame::<_, Req>(&mut connected).await else {
                return;
            };
            let resp = handler(req).await;
            let _ = write_ipc_frame(&mut connected, &resp).await;
        });
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use deskmesh_protocol::{IpcRequest, IpcResponse, NodeId, PROTOCOL_VERSION};

    #[tokio::test]
    async fn unix_ipc_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("controller.sock");
        let sock_str = sock.to_string_lossy().into_owned();

        let srv_path = sock_str.clone();
        let task = tokio::spawn(async move {
            let _ = serve_ipc(&srv_path, |req: IpcRequest| async move {
                match req {
                    IpcRequest::GetControllerStatus => IpcResponse::ControllerStatus {
                        protocol_version: PROTOCOL_VERSION.to_string(),
                        controller_id: NodeId::new("ctrl-test"),
                        fingerprint_short: "abcdef012345".to_string(),
                        paired_count: 1,
                        discovered_count: 2,
                        emergency_stopped: false,
                        ipc_path: "test".to_string(),
                    },
                    _ => IpcResponse::Ack,
                }
            })
            .await;
        });

        for _ in 0..20 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        let resp: IpcResponse = ipc_call(&sock_str, &IpcRequest::GetControllerStatus)
            .await
            .expect("ipc call");
        match resp {
            IpcResponse::ControllerStatus {
                controller_id,
                paired_count,
                ..
            } => {
                assert_eq!(controller_id, NodeId::new("ctrl-test"));
                assert_eq!(paired_count, 1);
            }
            other => panic!("unexpected IPC response: {other:?}"),
        }

        task.abort();
    }
}
