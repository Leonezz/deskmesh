use crate::backend::{DesktopBackend, DesktopSnapshot};
use deskmesh_protocol::{NodeId, NodeInfo, NodeStatus, PairingCode, PermissionLevel};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, input::InputState};
use gpui_kit::component::{Theme, ThemeMode, alert::Alert, tag::Tag, v_flex};
use gpui_kit::*;
use std::net::SocketAddr;
use std::sync::{Arc, mpsc};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppMode {
    Controller,
    Node,
}

pub enum BackendEvent {
    Snapshot(DesktopSnapshot),
    PairResult(Result<NodeInfo, String>),
    NodeActionError(String),
}

pub struct DeskMeshApp {
    pub mode: AppMode,
    pub theme_mode: ThemeMode,
    pub snapshot: DesktopSnapshot,
    pub selected_node_id: Option<NodeId>,
    pub pair_addr_input: Entity<InputState>,
    pub pair_code_input: Entity<InputState>,
    pub pair_status: Option<(bool, String)>,
    pub node_status_msg: Option<String>,
    backend: Arc<DesktopBackend>,
    tokio_rt: Arc<tokio::runtime::Runtime>,
    event_tx: mpsc::Sender<BackendEvent>,
    event_rx: mpsc::Receiver<BackendEvent>,
}

impl DeskMeshApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tokio_rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("start tokio runtime"),
        );
        let backend = Arc::new(DesktopBackend::new());
        let (event_tx, event_rx) = mpsc::channel();

        let pair_addr_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("192.168.1.42:48120"));
        let pair_code_input = cx.new(|cx| InputState::new(window, cx).placeholder("6-digit code"));

        // Kick off initial IPC poll and refresh continuously without blocking the UI thread.
        let poll_backend = backend.clone();
        let poll_rt = tokio_rt.clone();
        let poll_tx = event_tx.clone();
        cx.spawn(async move |this, cx| {
            loop {
                let b = poll_backend.clone();
                let tx = poll_tx.clone();
                poll_rt.spawn(async move {
                    let snap = b.fetch_snapshot().await;
                    let _ = tx.send(BackendEvent::Snapshot(snap));
                });

                cx.background_executor()
                    .timer(Duration::from_millis(800))
                    .await;

                let ok = this
                    .update(cx, |app, cx| {
                        if app.drain_events() {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        })
        .detach();

        Self {
            mode: AppMode::Controller,
            theme_mode: ThemeMode::Dark,
            snapshot: DesktopSnapshot::default(),
            selected_node_id: None,
            pair_addr_input,
            pair_code_input,
            pair_status: None,
            node_status_msg: None,
            backend,
            tokio_rt,
            event_tx,
            event_rx,
        }
    }

    fn drain_events(&mut self) -> bool {
        let mut changed = false;
        while let Ok(event) = self.event_rx.try_recv() {
            changed = true;
            match event {
                BackendEvent::Snapshot(snap) => {
                    if self.selected_node_id.is_none() {
                        self.selected_node_id =
                            snap.controller.paired.first().map(|n| n.id.clone());
                    }
                    self.snapshot = snap;
                }
                BackendEvent::PairResult(Ok(node)) => {
                    self.pair_status = Some((
                        true,
                        format!("Paired with {} ({})", node.name, node.id.as_str()),
                    ));
                    self.selected_node_id = Some(node.id.clone());
                    self.trigger_refresh();
                }
                BackendEvent::PairResult(Err(msg)) => {
                    self.pair_status = Some((false, msg));
                }
                BackendEvent::NodeActionError(msg) => {
                    self.node_status_msg = Some(msg);
                }
            }
        }
        changed
    }

    fn trigger_refresh(&self) {
        let b = self.backend.clone();
        let tx = self.event_tx.clone();
        self.tokio_rt.spawn(async move {
            let _ = tx.send(BackendEvent::Snapshot(b.fetch_snapshot().await));
        });
    }

    pub fn selected_node(&self) -> Option<NodeInfo> {
        let paired = &self.snapshot.controller.paired;
        if let Some(id) = &self.selected_node_id
            && let Some(found) = paired.iter().find(|n| &n.id == id)
        {
            return Some(found.clone());
        }
        paired.first().cloned()
    }

    pub fn is_emergency_stopped(&self) -> bool {
        self.snapshot.controller.emergency_stopped || self.snapshot.node.kill_switch_active
    }

    pub fn status_tag(status: NodeStatus) -> Tag {
        match status {
            NodeStatus::Online => Tag::success().small().child(status.label()),
            NodeStatus::Paused => Tag::warning().small().child(status.label()),
            NodeStatus::Offline => Tag::secondary().small().child(status.label()),
        }
    }

    pub fn start_pairing(&mut self, cx: &mut Context<Self>) {
        let addr_raw = self.pair_addr_input.read(cx).value().to_string();
        let code_raw = self.pair_code_input.read(cx).value().to_string();

        let addr: SocketAddr = match addr_raw.trim().parse() {
            Ok(addr) => addr,
            Err(err) => {
                self.pair_status = Some((false, format!("Invalid address: {err}")));
                cx.notify();
                return;
            }
        };
        if let Err(err) = PairingCode::new(code_raw.trim()) {
            self.pair_status = Some((false, err.to_string()));
            cx.notify();
            return;
        }

        self.pair_status = Some((true, format!("Pairing with {addr}...")));
        let backend = self.backend.clone();
        let tx = self.event_tx.clone();
        let addr_str = addr.to_string();
        let code_str = code_raw.trim().to_string();
        self.tokio_rt.spawn(async move {
            let res = backend.pair_node(addr_str, code_str).await;
            let _ = tx.send(BackendEvent::PairResult(res));
        });
        cx.notify();
    }

    pub fn toggle_emergency_stop(&mut self, cx: &mut Context<Self>) {
        let next = !self.is_emergency_stopped();
        let backend = self.backend.clone();
        let tx = self.event_tx.clone();
        self.tokio_rt.spawn(async move {
            if let Err(err) = backend.set_emergency_stop(next).await {
                let _ = tx.send(BackendEvent::NodeActionError(err));
            }
            let _ = tx.send(BackendEvent::Snapshot(backend.fetch_snapshot().await));
        });
        cx.notify();
    }

    pub fn start_local_node(&mut self, cx: &mut Context<Self>) {
        self.node_status_msg = None;
        let backend = self.backend.clone();
        let tx = self.event_tx.clone();
        self.tokio_rt.spawn(async move {
            if let Err(err) = backend.start_embedded_node().await {
                let _ = tx.send(BackendEvent::NodeActionError(err));
            }
            let _ = tx.send(BackendEvent::Snapshot(backend.fetch_snapshot().await));
        });
        cx.notify();
    }

    pub fn stop_local_node(&mut self, cx: &mut Context<Self>) {
        self.node_status_msg = None;
        self.backend.stop_embedded_node();
        self.trigger_refresh();
        cx.notify();
    }

    pub fn regenerate_node_code(&mut self, cx: &mut Context<Self>) {
        self.node_status_msg = None;
        let backend = self.backend.clone();
        let tx = self.event_tx.clone();
        self.tokio_rt.spawn(async move {
            if let Err(err) = backend.node_regenerate_code().await {
                let _ = tx.send(BackendEvent::NodeActionError(err));
            }
            let _ = tx.send(BackendEvent::Snapshot(backend.fetch_snapshot().await));
        });
        cx.notify();
    }

    pub fn set_node_permission(&mut self, level: PermissionLevel, cx: &mut Context<Self>) {
        self.node_status_msg = None;
        let backend = self.backend.clone();
        let tx = self.event_tx.clone();
        self.tokio_rt.spawn(async move {
            if let Err(err) = backend.node_set_permission(level).await {
                let _ = tx.send(BackendEvent::NodeActionError(err));
            }
            let _ = tx.send(BackendEvent::Snapshot(backend.fetch_snapshot().await));
        });
        cx.notify();
    }

    pub fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_mode = match self.theme_mode {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        };
        Theme::change(self.theme_mode, Some(window), cx);
        cx.notify();
    }
}

impl Render for DeskMeshApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stopped = self.is_emergency_stopped();
        let body = match self.mode {
            AppMode::Controller => self.render_controller_view(cx).into_any_element(),
            AppMode::Node => self.render_node_view(cx).into_any_element(),
        };

        let mut root = v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_top_bar(cx));

        if stopped {
            root = root.child(
                Alert::error(
                    "emergency-stop-banner",
                    "Emergency Stop is active. All remote commands, file transfers, and UI actions are suspended.",
                )
                .banner(),
            );
        }

        root.child(body)
    }
}
