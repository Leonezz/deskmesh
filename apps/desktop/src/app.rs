use crate::backend::{Activity, ActivityLog, DesktopBackend, DesktopSnapshot, EmergencyAction};
use crate::monitor::{Monitor, MonitorEvent, Plan};
use crate::preferences::{Appearance, Preferences, SaveState};
use crate::updater::{
    self, AppUpdateState, CheckOutcome, InstallKind, InstallStage, ReleaseUpdate, RestartPlan,
};
use crate::views::apply_theme;
use deskmesh_discovery::DEFAULT_QUIC_PORT;
use deskmesh_protocol::{CheckFixAction, NodeId, NodeInfo, PairingCode, PermissionLevel};
use gpui_kit::component::input::{InputEvent, InputState, OtpEvent, OtpState};
use gpui_kit::*;
use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppMode {
    Controller,
    Topology,
    Settings,
    Node,
    Agent,
    Activity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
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
    Monitor(MonitorEvent),
    PairResult(Result<NodeInfo, String>),
    UnpairResult(NodeId, Result<(), String>),
    InspectResult(NodeId, Result<NodeInfo, String>),
    NodeResult(Result<(), String>),
    StopResult(Result<(), String>),
    Activity(Result<Vec<Activity>, String>),
    UpdateChecked {
        silent: bool,
        result: Result<CheckOutcome, String>,
    },
    UpdateProgress(InstallStage),
    UpdateInstalled(Result<(Box<ReleaseUpdate>, RestartPlan), (Box<ReleaseUpdate>, String)>),
}

pub struct Inspection {
    pub info: NodeInfo,
    pub checked_at: time::OffsetDateTime,
}

pub struct DeskMeshApp {
    pub mode: AppMode,
    pub page_scroll: ScrollHandle,
    pub lang: Language,
    pub preferences: Preferences,
    pub save_state: SaveState,
    pub monitor: Monitor,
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
    pub confirm_unpair: Option<NodeId>,
    pub unpairing: Option<NodeId>,
    pub unpair_error: Option<String>,
    pub node_pending: Option<NodeAction>,
    pub startup_permission: PermissionLevel,
    pub node_error: Option<String>,
    pub confirm_full_control: bool,
    pub hide_code: bool,
    pub stop_pending: bool,
    pub stop_error: Option<String>,
    pub activity: Result<Vec<Activity>, String>,
    pub errors_only: bool,
    /// Activity rows whose details are expanded, keyed by `Activity::key`.
    pub expanded_activity: HashSet<u64>,
    pub show_json: bool,
    pub install_kind: InstallKind,
    pub update: AppUpdateState,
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
        let (preferences, save_state) = match Preferences::read(&Preferences::path()) {
            Ok(prefs) => (prefs, SaveState::Loaded),
            Err(_) => (Preferences::default(), SaveState::ReadError),
        };
        let lang = preferences.locale();
        apply_theme(preferences.appearance.resolve(window.appearance()), cx);
        cx.observe_window_appearance(window, |this, window, cx| {
            if this.preferences.appearance == Appearance::System {
                apply_theme(window.appearance().into(), cx);
                cx.notify();
            }
        })
        .detach();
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

        let install_kind = updater::detect_install_kind();
        let startup_install_kind = install_kind.clone();
        let startup_update_tx = event_tx.clone();
        runtime.spawn(async move {
            let result = timeout(
                Duration::from_secs(20),
                updater::check_for_updates(startup_install_kind),
            )
            .await
            .unwrap_or_else(|_| Err("Update check timed out".to_string()));
            let _ = startup_update_tx.send(BackendEvent::UpdateChecked {
                silent: true,
                result,
            });
        });

        Self {
            mode: AppMode::Controller,
            page_scroll: ScrollHandle::new(),
            lang,
            preferences,
            save_state,
            monitor: Monitor::default(),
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
            confirm_unpair: None,
            unpairing: None,
            unpair_error: None,
            node_pending: None,
            startup_permission: PermissionLevel::TestMode,
            node_error: None,
            confirm_full_control: false,
            hide_code: preferences.hide_code,
            stop_pending: false,
            stop_error: None,
            activity: Ok(Vec::new()),
            errors_only: false,
            expanded_activity: HashSet::new(),
            show_json: true,
            install_kind,
            update: AppUpdateState::Idle,
            backend,
            runtime,
            event_tx,
            refresh_tx,
        }
    }

    pub fn set_preferences(
        &mut self,
        prefs: Preferences,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.preferences.appearance != prefs.appearance {
            apply_theme(prefs.appearance.resolve(window.appearance()), cx);
        }
        if self.preferences.language != prefs.language {
            self.lang = prefs.locale();
            gpui_kit::component::set_locale(self.lang.t("zh-CN", "en"));
            self.pair_error = None;
        }
        if self.preferences.hide_code != prefs.hide_code {
            self.hide_code = prefs.hide_code;
        }
        if self.preferences.interval != prefs.interval {
            self.monitor.paused = false;
        }
        self.preferences = prefs;
        self.save_state = match prefs.write(&Preferences::path()) {
            Ok(()) => SaveState::Saved,
            Err(_) => SaveState::WriteError,
        };
        self.sync_monitor(false);
        cx.notify();
    }

    pub fn can_monitor(&self) -> bool {
        self.mode == AppMode::Topology
            && self.snapshot.controller.connected
            && !self.stale
            && !self.stop_pending
            && !self.is_emergency_stopped()
    }

    pub fn sync_monitor(&mut self, manual: bool) {
        let plan = if self.can_monitor() {
            let period = if self.monitor.paused {
                None
            } else {
                self.preferences.interval.period()
            };
            Plan::new(&self.snapshot.controller.paired, period)
        } else {
            Plan::default()
        };
        let tx = self.event_tx.clone();
        self.monitor.configure(
            plan,
            manual,
            &self.runtime,
            self.backend.clone(),
            move |event| tx.send(BackendEvent::Monitor(event)).is_ok(),
        );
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
            if self.mode == AppMode::Topology && page == AppMode::Controller {
                // Carry the verified metadata and its original timestamp into
                // device details, without retaining the chart or sampling there.
                self.inspection = self
                    .selected_node()
                    .and_then(|node| self.monitor.get(&node.id))
                    .and_then(|record| {
                        Some(Ok(Inspection {
                            info: record.latest.as_ref()?.info.clone(),
                            checked_at: record.checked_at?,
                        }))
                    });
            }
            self.local_addresses = None;
            self.mode = page;
            if page == AppMode::Node {
                self.hide_code = self.preferences.hide_code;
            }
            self.sync_monitor(false);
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
            BackendEvent::Monitor(event) => {
                if !self.monitor.apply(event) {
                    return;
                }
            }
            BackendEvent::SnapshotTimeout => {
                self.stale = true;
                self.sync_monitor(false);
            }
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
                if self.snapshot.node.pairing_code != snapshot.node.pairing_code
                    || self.snapshot.node.pairing_expires_at != snapshot.node.pairing_expires_at
                {
                    self.hide_code = self.preferences.hide_code;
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
                self.sync_monitor(false);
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
            BackendEvent::UnpairResult(id, result) => {
                self.unpairing = None;
                match result {
                    Ok(()) => {
                        if self.confirm_unpair.as_ref() == Some(&id) {
                            self.confirm_unpair = None;
                        }
                        self.unpair_error = None;
                        self.inspection = None;
                        if self.selected_node_id.as_ref() == Some(&id) {
                            self.selected_node_id = None;
                        }
                        self.refresh();
                    }
                    Err(message) => {
                        self.unpair_error = Some(message);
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
                self.stale = true;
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
            BackendEvent::UpdateChecked { silent, result } => match result {
                Ok(CheckOutcome::Available(release)) => {
                    self.update = AppUpdateState::Available(release);
                }
                Ok(CheckOutcome::UpToDate { latest_version }) => {
                    if !silent
                        || matches!(self.update, AppUpdateState::Idle | AppUpdateState::Checking)
                    {
                        self.update = AppUpdateState::UpToDate {
                            checked_version: latest_version,
                        };
                    }
                }
                Err(message) => {
                    if !silent {
                        self.update = AppUpdateState::Failed {
                            release: None,
                            message,
                        };
                    }
                }
            },
            BackendEvent::UpdateProgress(stage) => {
                if let AppUpdateState::Installing {
                    stage: current_stage,
                    ..
                } = &mut self.update
                {
                    *current_stage = stage;
                } else {
                    return;
                }
            }
            BackendEvent::UpdateInstalled(result) => match result {
                Ok((release, plan)) => {
                    self.restart_for_update(release, plan, cx);
                    return;
                }
                Err((release, message)) => {
                    self.update = AppUpdateState::Failed {
                        release: Some(release),
                        message,
                    };
                }
            },
        }
        cx.notify();
    }

    pub fn select_node(&mut self, id: NodeId) {
        self.selected_node_id = Some(id);
        self.adding = false;
        self.inspection = None;
        self.confirm_unpair = None;
        self.unpair_error = None;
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
            let result = backend
                .query_node(&id, false)
                .await
                .map(|reading| reading.info);
            let _ = tx.send(BackendEvent::InspectResult(id, result));
        });
        cx.notify();
    }

    pub fn unpair_selected_node(&mut self, id: NodeId, cx: &mut Context<Self>) {
        if self.unpairing.is_some() {
            return;
        }
        self.unpair_error = None;
        self.unpairing = Some(id.clone());
        let backend = self.backend.clone();
        let tx = self.event_tx.clone();
        self.runtime.spawn(async move {
            let result = timeout(Duration::from_secs(15), backend.unpair_node(&id))
                .await
                .unwrap_or_else(|_| Err("Unpair request timed out".to_string()));
            let _ = tx.send(BackendEvent::UnpairResult(id, result));
        });
        cx.notify();
    }

    pub fn is_emergency_stopped(&self) -> bool {
        self.snapshot.resume_action().is_some()
    }

    pub fn available_update_version(&self) -> Option<&str> {
        match &self.update {
            AppUpdateState::Available(release)
            | AppUpdateState::Installing { release, .. }
            | AppUpdateState::ReadyToRestart { release, .. }
            | AppUpdateState::Failed {
                release: Some(release),
                ..
            } => Some(release.version.as_str()),
            _ => None,
        }
    }

    pub fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.update,
            AppUpdateState::Checking | AppUpdateState::Installing { .. }
        ) {
            return;
        }
        self.update = AppUpdateState::Checking;
        let install_kind = self.install_kind.clone();
        let tx = self.event_tx.clone();
        self.runtime.spawn(async move {
            let result = timeout(
                Duration::from_secs(20),
                updater::check_for_updates(install_kind),
            )
            .await
            .unwrap_or_else(|_| Err("Update check timed out".to_string()));
            let _ = tx.send(BackendEvent::UpdateChecked {
                silent: false,
                result,
            });
        });
        cx.notify();
    }

    pub fn start_install_update(&mut self, release: Box<ReleaseUpdate>, cx: &mut Context<Self>) {
        if matches!(self.update, AppUpdateState::Installing { .. }) {
            return;
        }
        let total = release.asset_size;
        self.update = AppUpdateState::Installing {
            release: release.clone(),
            stage: InstallStage::Downloading {
                downloaded: 0,
                total,
            },
        };
        let tx = self.event_tx.clone();
        let tx_progress = tx.clone();
        self.runtime.spawn(async move {
            let res = updater::install_release_update(*release.clone(), move |stage| {
                let _ = tx_progress.send(BackendEvent::UpdateProgress(stage));
            })
            .await;
            let event = match res {
                Ok(plan) => BackendEvent::UpdateInstalled(Ok((release, plan))),
                Err(message) => BackendEvent::UpdateInstalled(Err((release, message))),
            };
            let _ = tx.send(event);
        });
        cx.notify();
    }

    pub fn restart_for_update(
        &mut self,
        release: Box<ReleaseUpdate>,
        plan: RestartPlan,
        cx: &mut Context<Self>,
    ) {
        match updater::spawn_relauncher(&plan) {
            Ok(()) => {
                self.backend.shutdown_all();
                cx.quit();
            }
            Err(err) => {
                self.update = AppUpdateState::ReadyToRestart {
                    release,
                    plan,
                    error: Some(err),
                };
                cx.notify();
            }
        }
    }

    pub fn emergency_action(&mut self, action: EmergencyAction, cx: &mut Context<Self>) {
        if self.stop_pending {
            return;
        }
        self.paired_name = None;
        self.stop_pending = true;
        self.sync_monitor(false);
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

    pub fn apply_health_fix(&mut self, fix: CheckFixAction, cx: &mut Context<Self>) {
        self.node_error = None;
        match fix {
            CheckFixAction::RequestMacScreenRecording => {
                deskmesh_gui::request_macos_screen_recording_permission();
                self.refresh();
                cx.notify();
            }
            CheckFixAction::RequestMacAccessibility => {
                deskmesh_gui::request_macos_accessibility_permission();
                self.refresh();
                cx.notify();
            }
            CheckFixAction::RelaunchElevatedWindows => {
                match std::env::current_exe()
                    .map_err(|err| err.to_string())
                    .and_then(|exe| deskmesh_gui::spawn_elevated_windows(&exe, None))
                {
                    Ok(()) => {
                        self.backend.stop_embedded_node();
                        cx.quit();
                    }
                    Err(err) => {
                        self.node_error = Some(err);
                        cx.notify();
                    }
                }
            }
            CheckFixAction::AuthorizeWaylandPortal => {
                let tx = self.event_tx.clone();
                self.runtime.spawn(async move {
                    let res = deskmesh_gui::authorize_wayland_portal_interactive()
                        .await
                        .map_err(|err| err.to_string());
                    let _ = tx.send(BackendEvent::NodeResult(res));
                });
                cx.notify();
            }
            CheckFixAction::EnableLinuxAccessibility => {
                if let Err(err) = deskmesh_gui::enable_linux_accessibility() {
                    self.node_error = Some(err);
                }
                self.refresh();
                cx.notify();
            }
            CheckFixAction::InstallBackgroundService => {
                let backend = self.backend.clone();
                let tx = self.event_tx.clone();
                self.runtime.spawn(async move {
                    let res = backend.install_local_service().await;
                    let _ = tx.send(BackendEvent::NodeResult(res));
                });
                cx.notify();
            }
        }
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
        if action == NodeAction::Regenerate {
            self.hide_code = self.preferences.hide_code;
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
