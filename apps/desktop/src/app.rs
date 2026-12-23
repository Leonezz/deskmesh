use crate::backend::{Activity, ActivityLog, DesktopBackend, DesktopSnapshot, EmergencyAction};
use deskmesh_discovery::DEFAULT_QUIC_PORT;
use deskmesh_protocol::{NodeId, NodeInfo, PairingCode, PermissionLevel};
use gpui_kit::component::input::{InputEvent, InputState, OtpEvent, OtpState};
use gpui_kit::*;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppMode {
    Controller,
    Node,
    Agent,
    Activity,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Chinese,
    English,
}

impl Language {
    pub fn t(self, zh: &'static str, en: &'static str) -> &'static str {
        match self {
            Self::Chinese => zh,
            Self::English => en,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NodeAction {
    Start,
    Stop,
    Regenerate,
    Permission(PermissionLevel),
}

enum BackendEvent {
    Snapshot(Box<DesktopSnapshot>),
    SnapshotTimeout,
    PairResult(Result<NodeInfo, String>),
    InspectResult(NodeId, Result<NodeInfo, String>),
    NodeResult(Result<(), String>),
    StopResult(Result<(), String>),
    Activity(Result<Vec<Activity>, String>),
}

pub struct Inspection {
    pub info: NodeInfo,
    pub checked_at: time::OffsetDateTime,
}

pub struct DeskMeshApp {
    pub mode: AppMode,
    pub page_scroll: ScrollHandle,
    pub lang: Language,
    pub snapshot: DesktopSnapshot,
    pub loaded: bool,
    pub stale: bool,
    pub local_addresses: Option<Vec<(String, SocketAddr)>>,
    pub selected_node_id: Option<NodeId>,
    pub adding: bool,
    pub pair_addr_input: Entity<InputState>,
    pub pair_code_input: Entity<OtpState>,
    pub pairing: bool,
    pub pair_error: Option<String>,
    pub paired_name: Option<String>,
    pub pending_inspection: Option<NodeId>,
    pub inspection: Option<Result<Inspection, String>>,
    pub node_pending: Option<NodeAction>,
    pub startup_permission: PermissionLevel,
    pub node_error: Option<String>,
    pub confirm_full_control: bool,
    pub hide_code: bool,
    pub stop_pending: bool,
    pub stop_error: Option<String>,
    pub activity: Result<Vec<Activity>, String>,
    pub errors_only: bool,
    pub show_json: bool,
    backend: Arc<DesktopBackend>,
    runtime: tokio::runtime::Runtime,
    event_tx: mpsc::UnboundedSender<BackendEvent>,
    refresh_tx: watch::Sender<AppMode>,
}

pub fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn parse_address(value: &str) -> Option<SocketAddr> {
    let value = value.trim();
    let addr = value.parse::<SocketAddr>().ok().or_else(|| {
        value
            .parse::<IpAddr>()
            .ok()
            .map(|ip| SocketAddr::new(ip, DEFAULT_QUIC_PORT))
    })?;
    (!addr.ip().is_unspecified() && addr.port() != 0).then_some(addr)
}

impl DeskMeshApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("start tokio runtime");
        let backend = Arc::new(DesktopBackend::new());
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let (refresh_tx, mut refresh_rx) = watch::channel(AppMode::Controller);
        let lang = if sys_locale::get_locale().is_some_and(|locale| locale.starts_with("zh")) {
            Language::Chinese
        } else {
            Language::English
        };
        gpui_kit::component::set_locale(lang.t("zh-CN", "en"));

        let pair_addr_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("192.168.1.42:48120"));
        let pair_code_input = cx.new(|cx| OtpState::new(6, window, cx));
        cx.subscribe_in(
            &pair_addr_input,
            window,
            |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.pair_code_input
                        .update(cx, |state, cx| state.focus(window, cx));
                    this.page_scroll.scroll_to_bottom();
                    cx.notify();
                }
                InputEvent::Change => {
                    this.pair_error = None;
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        cx.subscribe(&pair_code_input, |this, _, event, cx| {
            if *event == OtpEvent::Change {
                this.pair_error = None;
                cx.notify();
            }
        })
        .detach();

        // Only one snapshot in flight. Actions can wake the poller immediately.
        let poll_backend = backend.clone();
        let tx = event_tx.clone();
        runtime.spawn(async move {
            let mut log = ActivityLog::default();
            loop {
                let page = *refresh_rx.borrow_and_update();
                let snapshot =
                    match timeout(Duration::from_secs(5), poll_backend.fetch_snapshot()).await {
                        Ok(snapshot) => BackendEvent::Snapshot(Box::new(snapshot)),
                        Err(_) => BackendEvent::SnapshotTimeout,
                    };
                if tx.send(snapshot).is_err() {
                    break;
                }
                if page == AppMode::Activity {
                    let update = match log.changes() {
                        Ok(Some(items)) => Some(Ok(items)),
                        Ok(None) => None,
                        Err(err) => {
                            log = ActivityLog::default();
                            Some(Err(err.to_string()))
                        }
                    };
                    if let Some(events) = update {
                        let _ = tx.send(BackendEvent::Activity(events));
                    }
                }
                if let Ok(Err(_)) = timeout(Duration::from_millis(800), refresh_rx.changed()).await
                {
                    break;
                }
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = event_rx.recv().await {
                if this
                    .update_in(cx, |app, window, cx| app.receive(event, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        Self {
            mode: AppMode::Controller,
            page_scroll: ScrollHandle::new(),
            lang,
            snapshot: DesktopSnapshot::default(),
            loaded: false,
            stale: false,
            local_addresses: None,
            selected_node_id: None,
            adding: false,
            pair_addr_input,
            pair_code_input,
            pairing: false,
            pair_error: None,
            paired_name: None,
            pending_inspection: None,
            inspection: None,
            node_pending: None,
            startup_permission: PermissionLevel::TestMode,
            node_error: None,
            confirm_full_control: false,
            hide_code: false,
            stop_pending: false,
            stop_error: None,
            activity: Ok(Vec::new()),
            errors_only: false,
            show_json: true,
            backend,
            runtime,
            event_tx,
            refresh_tx,
        }
    }

    pub fn refresh(&self) {
        let _ = self.refresh_tx.send(self.mode);
    }

    pub fn navigate(&mut self, page: AppMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode != page {
            self.confirm_full_control = false;
            self.paired_name = None;
            if self.mode == AppMode::Controller && !self.pairing {
                self.clear_pairing(window, cx);
            }
            self.local_addresses = None;
            self.mode = page;
            self.page_scroll.set_offset(Point::default());
        }
        self.refresh();
        cx.notify();
    }

    pub fn clear_pairing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.adding = false;
        self.page_scroll.set_offset(Point::default());
        self.pair_error = None;
        self.pair_code_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.pair_addr_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    fn receive(&mut self, event: BackendEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            BackendEvent::SnapshotTimeout => self.stale = true,
            BackendEvent::Snapshot(snapshot) => {
                if self.loaded && !self.stale && *snapshot == self.snapshot {
                    if self.mode == AppMode::Node && snapshot.node.pairing_expires_at.is_some() {
                        cx.notify();
                    }
                    return;
                }
                self.loaded = true;
                self.stale = false;
                if self.snapshot.node.listen_addr() != snapshot.node.listen_addr() {
                    self.local_addresses = None;
                }
                if self.selected_node_id.is_none() {
                    self.selected_node_id = snapshot
                        .controller
                        .paired
                        .first()
                        .map(|node| node.id.clone());
                }
                if self.snapshot.node.info != snapshot.node.info {
                    self.confirm_full_control = false;
                    if snapshot.node.embedded
                        && let Some(info) = &snapshot.node.info
                    {
                        // A new full-control session requires a new explicit choice.
                        self.startup_permission = match info.permission {
                            PermissionLevel::FullControl => PermissionLevel::TestMode,
                            permission => permission,
                        };
                    }
                }
                let previous = self.selected_node().cloned();
                self.snapshot = *snapshot;
                if self.selected_node() != previous.as_ref() {
                    self.inspection = None;
                }
            }
            BackendEvent::PairResult(result) => {
                self.pairing = false;
                self.pair_code_input
                    .update(cx, |state, cx| state.set_value("", window, cx));
                match result {
                    Ok(node) => {
                        self.select_node(node.id);
                        self.paired_name = Some(node.name);
                        if self.mode == AppMode::Controller {
                            self.page_scroll.set_offset(Point::default());
                        }
                        self.pair_addr_input
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        self.refresh();
                    }
                    Err(message) => {
                        self.pair_error = Some(format!(
                            "{}\n{message}",
                            self.lang.t(
                                "配对未完成，请核对地址和配对码。",
                                "Pairing did not complete. Check the address and code.",
                            )
                        ));
                        if self.mode == AppMode::Controller {
                            self.page_scroll.scroll_to_bottom();
                        }
                    }
                }
            }
            BackendEvent::InspectResult(id, result) => {
                self.pending_inspection = None;
                if self.selected_node().is_some_and(|node| node.id == id) {
                    self.inspection = Some(result.map(|info| Inspection {
                        info,
                        checked_at: time::OffsetDateTime::now_utc(),
                    }));
                }
            }
            BackendEvent::NodeResult(result) => {
                self.node_error = result.err();
                self.node_pending = None;
                self.refresh();
            }
            BackendEvent::StopResult(result) => {
                self.stop_error = result.err();
                self.stop_pending = false;
                self.inspection = None;
                self.refresh();
            }
            BackendEvent::Activity(result) => {
                if self.activity == result {
                    return;
                }
                self.activity = result;
            }
        }
        cx.notify();
    }

    pub fn select_node(&mut self, id: NodeId) {
        self.selected_node_id = Some(id);
        self.adding = false;
        self.inspection = None;
        self.paired_name = None;
    }

    pub fn selected_node(&self) -> Option<&NodeInfo> {
        let nodes = &self.snapshot.controller.paired;
        nodes
            .iter()
            .find(|n| Some(&n.id) == self.selected_node_id.as_ref())
            .or_else(|| nodes.first())
    }

    pub fn paste_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pairing {
            return;
        }
        let pasted = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        if let Ok(code) = PairingCode::new(pasted.trim()) {
            self.pair_code_input.update(cx, |state, cx| {
                state.set_value(code.to_string(), window, cx);
                state.focus(window, cx);
            });
            self.pair_error = None;
        } else {
            self.pair_error = Some(
                self.lang
                    .t(
                        "剪贴板中没有六位数字配对码。",
                        "Copy a six-digit code first.",
                    )
                    .into(),
            );
        }
        cx.notify();
    }

    pub fn start_pairing(&mut self, cx: &mut Context<Self>) {
        if self.pairing {
            return;
        }
        let addr = parse_address(&self.pair_addr_input.read(cx).value());
        let code = PairingCode::new(self.pair_code_input.read(cx).value().as_ref());
        self.pair_error = match (addr, code) {
            (None, _) => Some(
                self.lang
                    .t(
                        "请输入有效的 IP 地址，可带端口号。",
                        "Enter a valid IP address with an optional port.",
                    )
                    .into(),
            ),
            (_, Err(_)) => Some(
                self.lang
                    .t(
                        "请输入目标电脑上的六位配对码。",
                        "Enter the six-digit code on the target computer.",
                    )
                    .into(),
            ),
            (Some(addr), Ok(code)) => {
                self.pairing = true;
                let lang = self.lang;
                let backend = self.backend.clone();
                let tx = self.event_tx.clone();
                self.runtime.spawn(async move {
                    let result = timeout(
                        Duration::from_secs(30),
                        backend.pair_node(addr.to_string(), code.to_string()),
                    )
                    .await
                    .unwrap_or_else(|_| {
                        Err(lang
                            .t(
                                "配对超时，请检查目标设备和网络。",
                                "Pairing timed out. Check the device and network.",
                            )
                            .into())
                    });
                    let _ = tx.send(BackendEvent::PairResult(result));
                });
                None
            }
        };
        cx.notify();
    }

    pub fn inspect_node(&mut self, id: NodeId, cx: &mut Context<Self>) {
        self.inspection = None;
        self.paired_name = None;
        self.pending_inspection = Some(id.clone());
        let backend = self.backend.clone();
        let tx = self.event_tx.clone();
        self.runtime.spawn(async move {
            let result = backend.inspect_node(id.clone()).await;
            let _ = tx.send(BackendEvent::InspectResult(id, result));
        });
        cx.notify();
    }

    pub fn is_emergency_stopped(&self) -> bool {
        self.snapshot.resume_action().is_some()
    }

    pub fn emergency_action(&mut self, action: EmergencyAction, cx: &mut Context<Self>) {
        if self.stop_pending {
            return;
        }
        self.paired_name = None;
        self.stop_pending = true;
        self.stop_error = None;
        let backend = self.backend.clone();
        let tx = self.event_tx.clone();
        let local_running = self.snapshot.node.running;
        let lang = self.lang;
        self.runtime.spawn(async move {
            let result = timeout(
                Duration::from_secs(15),
                backend.set_emergency_stop(action, local_running),
            )
            .await
            .unwrap_or_else(|_| {
                Err(lang
                    .t(
                        "请求超时，请分别核对各设备的急停状态。",
                        "Request timed out. Check each device’s stop state.",
                    )
                    .into())
            });
            let _ = tx.send(BackendEvent::StopResult(result));
        });
        cx.notify();
    }

    pub fn node_action(&mut self, action: NodeAction, cx: &mut Context<Self>) {
        self.node_error = None;
        self.confirm_full_control = false;
        if let NodeAction::Permission(level) = action
            && !self.snapshot.node.running
        {
            self.startup_permission = level;
            cx.notify();
            return;
        }
        let startup_permission = self.startup_permission;
        let lang = self.lang;
        self.node_pending = Some(action);
        let backend = self.backend.clone();
        let tx = self.event_tx.clone();
        self.runtime.spawn(async move {
            let request = async {
                match action {
                    NodeAction::Start => backend.start_embedded_node(startup_permission).await,
                    NodeAction::Stop => {
                        backend.stop_embedded_node();
                        Ok(())
                    }
                    NodeAction::Regenerate => backend.node_regenerate_code().await.map(|_| ()),
                    NodeAction::Permission(level) => backend.node_set_permission(level).await,
                }
            };
            let result = timeout(Duration::from_secs(10), request)
                .await
                .unwrap_or_else(|_| {
                    Err(lang
                        .t(
                            "本机节点未及时响应，请核对节点状态。",
                            "Local node timed out. Check its current state.",
                        )
                        .into())
                });
            let _ = tx.send(BackendEvent::NodeResult(result));
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::parse_address;

    #[test]
    fn pairing_accepts_ipv4_and_ipv6_with_an_optional_port() {
        for (value, expected) in [
            (" 192.168.1.2 ", "192.168.1.2:48120"),
            ("100.64.0.2:1234", "100.64.0.2:1234"),
            ("fd00::1", "[fd00::1]:48120"),
            ("[fd00::1]:5432", "[fd00::1]:5432"),
        ] {
            assert_eq!(parse_address(value).unwrap().to_string(), expected);
        }
        for value in [
            "",
            "0.0.0.0:48120",
            "::",
            "127.0.0.1:0",
            "bad:ip",
            "10.0.0.1:99999",
        ] {
            assert!(parse_address(value).is_none());
        }
    }
}
