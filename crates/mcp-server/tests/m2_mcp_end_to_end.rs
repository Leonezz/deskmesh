use deskmesh_controller::{ControllerConfig, ControllerService};
use deskmesh_mcp::{DeskMeshMcpServer, McpBackend};
use deskmesh_node::{NodeConfig, NodeService};
use deskmesh_protocol::{IpcRequest, IpcResponse, NodeId, PermissionLevel};
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

struct InProcessBackend {
    controller: Arc<ControllerService>,
}

impl McpBackend for InProcessBackend {
    fn execute<'a>(
        &'a self,
        request: IpcRequest,
    ) -> Pin<Box<dyn Future<Output = IpcResponse> + Send + 'a>> {
        Box::pin(async move { self.controller.handle_ipc(request).await })
    }
}

fn obj(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[tokio::test]
async fn mcp_end_to_end_push_exec_process_and_pull() {
    let dir = tempfile::tempdir().expect("tempdir");

    let node = Arc::new(
        NodeService::start(NodeConfig {
            node_id: NodeId::new("node-e2e"),
            display_name: "e2e-node".to_string(),
            permission: PermissionLevel::TestMode,
            listen_port: 0,
            ipc_path: dir.path().join("node.sock").to_string_lossy().into_owned(),
            enable_mdns: false,
            data_dir: dir.path().join("node"),
        })
        .expect("start node"),
    );
    let pairing_code = node.open_pairing_code();
    let node_addr = format!("127.0.0.1:{}", node.local_addr().port());
    let cancel = CancellationToken::new();
    let node_cancel = cancel.clone();
    let node_task = {
        let n = node.clone();
        tokio::spawn(async move { n.run(node_cancel).await })
    };

    let controller = Arc::new(
        ControllerService::start(ControllerConfig {
            controller_id: NodeId::new("ctrl-e2e"),
            display_name: "e2e-ctrl".to_string(),
            ipc_path: dir.path().join("ctrl.sock").to_string_lossy().into_owned(),
            enable_mdns: false,
            data_dir: dir.path().join("controller"),
        })
        .expect("start controller"),
    );

    controller
        .pair_node(&node_addr, pairing_code.as_str())
        .await
        .expect("pair node");

    let mcp = DeskMeshMcpServer::new(Arc::new(InProcessBackend {
        controller: controller.clone(),
    }));

    // 1. list_nodes
    let list_res = mcp.dispatch_tool("list_nodes", &obj(json!({}))).await;
    assert_eq!(list_res.is_error, Some(false));
    let list_text = serde_json::to_string(&list_res.content).unwrap();
    assert!(list_text.contains("e2e-node"));

    // 2. push_file
    let src = dir.path().join("hello.txt");
    let remote = dir.path().join("remote_hello.txt");
    let pulled = dir.path().join("pulled_hello.txt");
    std::fs::write(&src, b"hello from deskmesh mcp").unwrap();

    let push_res = mcp
        .dispatch_tool(
            "push_file",
            &obj(json!({
                "node": "e2e-node",
                "local_path": src.to_str().unwrap(),
                "remote_path": remote.to_str().unwrap(),
                "overwrite": true
            })),
        )
        .await;
    assert_eq!(
        push_res.is_error,
        Some(false),
        "push error: {:?}",
        push_res.content
    );

    // 3. exec_command verifying pushed file content
    let cmd = if cfg!(windows) {
        format!("Get-Content -Raw '{}'", remote.display())
    } else {
        format!("cat '{}'", remote.display())
    };
    let exec_res = mcp
        .dispatch_tool(
            "exec_command",
            &obj(json!({
                "node": "e2e-node",
                "command": cmd
            })),
        )
        .await;
    assert_eq!(
        exec_res.is_error,
        Some(false),
        "exec error: {:?}",
        exec_res.content
    );
    let exec_text = serde_json::to_string(&exec_res.content).unwrap();
    assert!(exec_text.contains("hello from deskmesh mcp"));

    // 4. process_start -> process_poll -> process_kill
    let bg_cmd = if cfg!(windows) {
        "Write-Output 'bg-ready'; Start-Sleep -Seconds 15"
    } else {
        "echo bg-ready; sleep 5"
    };
    let start_res = mcp
        .dispatch_tool(
            "process_start",
            &obj(json!({ "node": "e2e-node", "command": bg_cmd })),
        )
        .await;
    assert_eq!(start_res.is_error, Some(false));
    let start_json_str = start_res
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap();
    let parsed: Value = serde_json::from_str(&start_json_str).unwrap();
    let pid = parsed["response"]["process_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(parsed["response"]["pid"].as_u64().is_some());

    let listed_res = mcp
        .dispatch_tool("process_list", &obj(json!({ "node": "e2e-node" })))
        .await;
    assert_eq!(listed_res.is_error, Some(false));
    let listed_text = serde_json::to_string(&listed_res.content).unwrap();
    assert!(listed_text.contains(&pid));

    let kill_res = mcp
        .dispatch_tool(
            "process_kill",
            &obj(json!({ "node": "e2e-node", "process_id": pid, "force": true })),
        )
        .await;
    assert_eq!(kill_res.is_error, Some(false));

    // 5. pull_file
    let pull_res = mcp
        .dispatch_tool(
            "pull_file",
            &obj(json!({
                "node": "e2e-node",
                "remote_path": remote.to_str().unwrap(),
                "local_path": pulled.to_str().unwrap(),
                "overwrite": true
            })),
        )
        .await;
    assert_eq!(pull_res.is_error, Some(false));
    assert_eq!(std::fs::read(&pulled).unwrap(), b"hello from deskmesh mcp");

    node.shutdown();
    cancel.cancel();
    let _ = node_task.await;
}
