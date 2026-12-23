use crate::{TransportError, read_frame, write_frame};
use deskmesh_protocol::DeskMeshPaths;
use serde::{Serialize, de::DeserializeOwned};
use std::future::Future;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Expand a leading `~/` prefix in an IPC path to the user's home directory.
pub fn expand_ipc_path(raw: &str) -> String {
    DeskMeshPaths::expand_tilde(raw)
}

/// Default local IPC endpoint for the Controller daemon.
pub fn default_controller_ipc_path() -> String {
    DeskMeshPaths::controller_ipc_path()
}

/// Default local IPC endpoint for the Node daemon.
pub fn default_node_ipc_path() -> String {
    DeskMeshPaths::node_ipc_path()
}

/// Default local IPC endpoint for the split-privilege Desktop Worker.
pub fn default_worker_ipc_path() -> String {
    DeskMeshPaths::worker_ipc_path()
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
    write_frame(&mut stream, request).await?;
    read_frame(&mut stream).await
}

/// Serve length-prefixed JSON request/response exchanges over a Unix Domain Socket until cancelled.
#[cfg(unix)]
pub async fn serve_ipc<Req, Resp, F, Fut>(
    ipc_path: &str,
    cancel: CancellationToken,
    handler: F,
) -> Result<(), TransportError>
where
    Req: DeserializeOwned + Send + 'static,
    Resp: Serialize + Send + Sync + 'static,
    F: Fn(Req) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Resp> + Send + 'static,
{
    use std::os::unix::fs::PermissionsExt;

    let expanded = expand_ipc_path(ipc_path);
    let path = PathBuf::from(&expanded);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let created = !parent.exists();
        std::fs::create_dir_all(parent).map_err(|err| {
            TransportError::Bind(format!("create IPC dir {}: {err}", parent.display()))
        })?;
        if created {
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }

    let listener = tokio::net::UnixListener::bind(&path)
        .map_err(|err| TransportError::Bind(format!("bind IPC {}: {err}", path.display())))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(|err| {
        TransportError::Bind(format!("chmod IPC socket {}: {err}", path.display()))
    })?;
    let handler = Arc::new(handler);

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                break;
            }
            accepted = listener.accept() => {
                let (mut stream, _) = accepted
                    .map_err(|err| TransportError::Stream(format!("accept IPC: {err}")))?;
                let handler = handler.clone();
                tokio::spawn(async move {
                    let Ok(req) = read_frame::<_, Req>(&mut stream).await else {
                        return;
                    };
                    let resp = handler(req).await;
                    let _ = write_frame(&mut stream, &resp).await;
                });
            }
        }
    }

    let _ = std::fs::remove_file(&path);
    Ok(())
}

/// Send a single request over Windows Named Pipe local IPC and await one response.
#[cfg(windows)]
pub async fn ipc_call<Req, Resp>(ipc_path: &str, request: &Req) -> Result<Resp, TransportError>
where
    Req: Serialize,
    Resp: DeserializeOwned,
{
    use tokio::net::windows::named_pipe::ClientOptions;

    const ERROR_PIPE_BUSY: i32 = 231;
    let mut attempt = 0;
    let mut client = loop {
        match ClientOptions::new().open(ipc_path) {
            Ok(client) => break client,
            Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempt < 40 => {
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            Err(err) => {
                return Err(TransportError::Connect(format!(
                    "connect pipe {ipc_path}: {err}"
                )));
            }
        }
    };
    write_frame(&mut client, request).await?;
    read_frame(&mut client).await
}

/// Serve length-prefixed JSON request/response exchanges over a Windows Named Pipe until cancelled.
#[cfg(windows)]
pub async fn serve_ipc<Req, Resp, F, Fut>(
    ipc_path: &str,
    cancel: CancellationToken,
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
        tokio::select! {
            _ = cancel.cancelled() => {
                break;
            }
            connected_res = server.connect() => {
                connected_res
                    .map_err(|err| TransportError::Stream(format!("accept pipe: {err}")))?;
                let mut connected = server;
                server = ServerOptions::new()
                    .create(ipc_path)
                    .map_err(|err| TransportError::Bind(format!("recreate pipe {ipc_path}: {err}")))?;
                let handler = handler.clone();
                tokio::spawn(async move {
                    let Ok(req) = read_frame::<_, Req>(&mut connected).await else {
                        return;
                    };
                    let resp = handler(req).await;
                    let _ = write_frame(&mut connected, &resp).await;
                });
            }
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use deskmesh_protocol::{IpcRequest, IpcResponse, NodeId, PROTOCOL_VERSION};
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn unix_ipc_roundtrip_sets_0600_and_cleans_up_on_cancel() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("controller.sock");
        let sock_str = sock.to_string_lossy().into_owned();
        let cancel = CancellationToken::new();

        let srv_path = sock_str.clone();
        let srv_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            serve_ipc(&srv_path, srv_cancel, |req: IpcRequest| async move {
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
            .await
        });

        for _ in 0..30 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        let mode = std::fs::metadata(&sock)
            .expect("sock meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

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

        cancel.cancel();
        task.await.expect("join ipc").expect("serve_ipc ok");
        assert!(!sock.exists(), "socket file must be removed on shutdown");
    }
}
