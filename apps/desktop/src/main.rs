use deskmesh_controller::{ControllerConfig, NodeRegistry, default_controller_data_dir};
use deskmesh_crypto::{
    FileTrustStore, NodeCertificate, PeerIdentity, TrustStore, generate_pairing_code,
};
use deskmesh_discovery::{
    DEFAULT_QUIC_PORT, DiscoveredPeer, DiscoveryBackend, DiscoveryEvent, MDNS_SERVICE_TYPE,
    MdnsDiscovery,
};
use deskmesh_gui::{CheckStatus, check_platform_environment};
use deskmesh_mcp::core_tool_specs;
use deskmesh_node::KillSwitch;
use deskmesh_protocol::{
    Arch, NodeId, NodeInfo, NodeStatus, OsKind, PROTOCOL_VERSION, PairingCode, PermissionLevel,
};
use deskmesh_transport::QuicControllerClient;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Theme, ThemeMode,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    group_box::{GroupBox, GroupBoxVariants as _},
    h_flex,
    input::{Input, InputState},
    label::Label,
    separator::Separator,
    tab::{Tab, TabBar},
    tag::Tag,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::net::SocketAddr;
use std::sync::{Arc, mpsc};
use std::time::Duration;

const MCP_STDIO_COMMAND: &str = "deskmesh mcp --transport stdio";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppMode {
    Controller,
    Node,
}

enum PairResult {
    Success(NodeInfo),
    Failure(String),
}

struct DeskMeshApp {
    mode: AppMode,
    theme_mode: ThemeMode,
    registry: NodeRegistry,
    selected_node_id: Option<NodeId>,
    kill_switch: KillSwitch,
    permission: PermissionLevel,
    pairing_code: PairingCode,
    mdns: Option<Arc<MdnsDiscovery>>,
    controller_cert: Option<NodeCertificate>,
    controller_identity: Option<PeerIdentity>,
    trust_store: Option<FileTrustStore>,
    pair_addr_input: Entity<InputState>,
    pair_code_input: Entity<InputState>,
    pair_status: Option<(bool, String)>,
    pair_rx: Option<mpsc::Receiver<PairResult>>,
    tokio_rt: Arc<tokio::runtime::Runtime>,
}

impl DeskMeshApp {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tokio_rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("start tokio runtime"),
        );

        let cfg = ControllerConfig::default();
        let data_dir = default_controller_data_dir();
        let controller_cert =
            NodeCertificate::load_or_generate(&data_dir, &cfg.controller_id).ok();
        let trust_store = FileTrustStore::load(data_dir.join("trusted_peers.json")).ok();
        let controller_identity = controller_cert.as_ref().map(|cert| PeerIdentity {
            node_id: cfg.controller_id.clone(),
            display_name: cfg.display_name.clone(),
            fingerprint: cert.fingerprint.clone(),
            os: OsKind::current(),
            arch: Arch::current(),
        });

        let mut registry = NodeRegistry::new();
        if let Some(store) = &trust_store {
            if let Ok(peers) = store.list_peers() {
                for peer in peers {
                    registry.upsert_paired(NodeInfo {
                        id: peer.node_id,
                        name: peer.display_name,
                        os: peer.os,
                        arch: peer.arch,
                        status: NodeStatus::Offline,
                        permission: PermissionLevel::TestMode,
                        resolution: None,
                        address: None,
                    });
                }
            }
        }

        let selected_node_id = registry.list_paired().first().map(|n| n.id.clone());
        let mdns = MdnsDiscovery::new().ok().map(Arc::new);

        let pair_addr_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("192.168.1.42:48120"));
        let pair_code_input = cx.new(|cx| InputState::new(window, cx).placeholder("6-digit code"));

        // Poll mDNS discoveries and async pairing results cleanly every second.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(800))
                    .await;
                let ok = this
                    .update(cx, |app, cx| {
                        let mut changed = app.poll_discovery();
                        if app.poll_pair_result() {
                            changed = true;
                        }
                        if changed {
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
            registry,
            selected_node_id,
            kill_switch: KillSwitch::new(),
            permission: PermissionLevel::TestMode,
            pairing_code: generate_pairing_code(),
            mdns,
            controller_cert,
            controller_identity,
            trust_store,
            pair_addr_input,
            pair_code_input,
            pair_status: None,
            pair_rx: None,
            tokio_rt,
        }
    }

    fn poll_discovery(&mut self) -> bool {
        let Some(mdns) = &self.mdns else {
            return false;
        };
        let Ok(events) = mdns.poll_events() else {
            return false;
        };
        if events.is_empty() {
            return false;
        }
        for event in events {
            match event {
                DiscoveryEvent::PeerFound(peer) => {
                    if let Some(mut existing) = self.registry.get_paired(peer.id.as_str()) {
                        existing.address = Some(peer.addr.to_string());
                        existing.status = NodeStatus::Online;
                        self.registry.upsert_paired(existing);
                    }
                    self.registry.upsert_discovered(peer);
                }
                DiscoveryEvent::PeerLost(id) => {
                    self.registry.remove_discovered(&id);
                }
            }
        }
        true
    }

    fn poll_pair_result(&mut self) -> bool {
        let Some(rx) = &self.pair_rx else {
            return false;
        };
        match rx.try_recv() {
            Ok(PairResult::Success(node)) => {
                self.pair_status = Some((
                    true,
                    format!("Paired with {} ({})", node.name, node.id.as_str()),
                ));
                self.selected_node_id = Some(node.id.clone());
                self.registry.upsert_paired(node);
                self.pair_rx = None;
                true
            }
            Ok(PairResult::Failure(msg)) => {
                self.pair_status = Some((false, msg));
                self.pair_rx = None;
                true
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pair_rx = None;
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
        }
    }

    fn start_pairing(&mut self, cx: &mut Context<Self>) {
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
        let code = match PairingCode::new(code_raw.trim()) {
            Ok(code) => code,
            Err(err) => {
                self.pair_status = Some((false, err.to_string()));
                cx.notify();
                return;
            }
        };

        let (Some(cert), Some(identity), Some(mut store)) = (
            self.controller_cert.clone(),
            self.controller_identity.clone(),
            self.trust_store.clone(),
        ) else {
            self.pair_status = Some((false, "Controller identity unavailable".to_string()));
            cx.notify();
            return;
        };

        let (tx, rx) = mpsc::channel();
        self.pair_rx = Some(rx);
        self.pair_status = Some((true, format!("Pairing with {addr}...")));
        let rt = self.tokio_rt.clone();
        rt.spawn(async move {
            let result = QuicControllerClient::pair_with_node(
                addr,
                &code,
                &cert,
                &identity,
                &mut store,
            )
            .await;
            let msg = match result {
                Ok(peer) => PairResult::Success(NodeInfo {
                    id: peer.node_id,
                    name: peer.display_name,
                    os: peer.os,
                    arch: peer.arch,
                    status: NodeStatus::Online,
                    permission: PermissionLevel::TestMode,
                    resolution: None,
                    address: Some(addr.to_string()),
                }),
                Err(err) => PairResult::Failure(err.to_string()),
            };
            let _ = tx.send(msg);
        });
        cx.notify();
    }

    fn selected_node(&self) -> Option<NodeInfo> {
        let paired = self.registry.list_paired();
        if let Some(id) = &self.selected_node_id {
            if let Some(found) = paired.iter().find(|n| &n.id == id) {
                return Some(found.clone());
            }
        }
        paired.into_iter().next()
    }

    fn toggle_kill_switch(&mut self) {
        if self.kill_switch.is_triggered() {
            self.kill_switch.reset();
            self.registry.set_emergency_stop(false);
        } else {
            self.kill_switch.trigger();
            self.registry.set_emergency_stop(true);
        }
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_mode = match self.theme_mode {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        };
        Theme::change(self.theme_mode, Some(window), cx);
        cx.notify();
    }

    fn status_tag(status: NodeStatus) -> Tag {
        match status {
            NodeStatus::Online => Tag::success().small().child(status.label()),
            NodeStatus::Paused => Tag::warning().small().child(status.label()),
            NodeStatus::Offline => Tag::secondary().small().child(status.label()),
        }
    }

    fn render_top_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let stopped = self.kill_switch.is_triggered();
        let selected_tab = match self.mode {
            AppMode::Controller => 0,
            AppMode::Node => 1,
        };
        let is_dark = self.theme_mode == ThemeMode::Dark;

        let kill_switch_btn = if stopped {
            Button::new("kill-switch-btn")
                .primary()
                .small()
                .icon(IconName::Play)
                .label("Resume Control")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_kill_switch();
                    cx.notify();
                }))
        } else {
            Button::new("kill-switch-btn")
                .danger()
                .small()
                .icon(IconName::OctagonAlert)
                .label("Emergency Stop")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_kill_switch();
                    cx.notify();
                }))
        };

        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .px_5()
            .py_3()
            .bg(cx.theme().sidebar)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .items_center()
                    .gap_2p5()
                    .child(
                        Icon::new(IconName::Server)
                            .size_4()
                            .text_color(cx.theme().primary),
                    )
                    .child(
                        Label::new("DeskMesh")
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        Tag::secondary()
                            .small()
                            .outline()
                            .child(format!("v{PROTOCOL_VERSION} · Live mDNS")),
                    ),
            )
            .child(
                TabBar::new("mode-tabs")
                    .segmented()
                    .selected_index(selected_tab)
                    .on_click(cx.listener(|this, index, _, cx| {
                        this.mode = if *index == 0 {
                            AppMode::Controller
                        } else {
                            AppMode::Node
                        };
                        cx.notify();
                    }))
                    .child(Tab::new().label("Controller"))
                    .child(Tab::new().label("Node")),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("theme-toggle")
                            .ghost()
                            .small()
                            .icon(if is_dark {
                                IconName::Sun
                            } else {
                                IconName::Moon
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_theme(window, cx);
                            })),
                    )
                    .child(kill_switch_btn),
            )
    }

    fn render_controller_view(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let paired_nodes = self.registry.list_paired();
        let discovered_peers: Vec<DiscoveredPeer> = self.registry.list_discovered();
        let selected = self.selected_node();
        let tools = core_tool_specs();

        let mut paired_list = v_flex().gap_2();
        if paired_nodes.is_empty() {
            paired_list = paired_list.child(
                Label::new("No paired nodes yet.")
                    .text_xs()
                    .text_color(cx.theme().muted_foreground),
            );
        } else {
            for node in paired_nodes {
                let is_selected = selected
                    .as_ref()
                    .is_some_and(|current| current.id == node.id);
                let node_id = node.id.clone();
                let meta = format!("{} · {}", node.os.label(), node.arch.label());
                let bg = if is_selected {
                    cx.theme().secondary
                } else {
                    cx.theme().background
                };
                let border = if is_selected {
                    cx.theme().primary
                } else {
                    cx.theme().border
                };

                paired_list = paired_list.child(
                    h_flex()
                        .id(SharedString::from(format!("node-{}", node.id.as_str())))
                        .items_center()
                        .justify_between()
                        .px_3()
                        .py_2p5()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(bg)
                        .border_1()
                        .border_color(border)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_node_id = Some(node_id.clone());
                            cx.notify();
                        }))
                        .child(
                            v_flex()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Icon::new(IconName::Monitor)
                                                .size_3p5()
                                                .text_color(cx.theme().muted_foreground),
                                        )
                                        .child(
                                            Label::new(node.name)
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM),
                                        ),
                                )
                                .child(
                                    Label::new(meta)
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground),
                                ),
                        )
                        .child(Self::status_tag(node.status)),
                );
            }
        }

        let mut discovered_list = v_flex().gap_2();
        if discovered_peers.is_empty() {
            discovered_list = discovered_list.child(
                Label::new(format!("Scanning {MDNS_SERVICE_TYPE}..."))
                    .text_xs()
                    .text_color(cx.theme().muted_foreground),
            );
        } else {
            for peer in discovered_peers {
                let peer_addr = peer.addr.to_string();
                let peer_addr_input = self.pair_addr_input.clone();
                discovered_list = discovered_list.child(
                    v_flex()
                        .gap_1p5()
                        .px_3()
                        .py_2p5()
                        .rounded_md()
                        .bg(cx.theme().background)
                        .border_1()
                        .border_color(cx.theme().border)
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .child(Label::new(peer.name).text_sm())
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "pair-{}",
                                        peer.id.as_str()
                                    )))
                                    .outline()
                                    .xsmall()
                                    .label("Select")
                                    .on_click(cx.listener(move |_, _, window, cx| {
                                        peer_addr_input.update(cx, |state, cx| {
                                            state.set_value(peer_addr.clone(), window, cx);
                                        });
                                        cx.notify();
                                    })),
                                ),
                        )
                        .child(
                            Label::new(format!(
                                "{} · {} · fp:{}",
                                peer.os.label(),
                                peer.arch.label(),
                                peer.short_fingerprint
                            ))
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                        ),
                );
            }
        }

        let mut tool_pills = h_flex().flex_wrap().gap_2();
        for tool in &tools {
            let tag = if tool.read_only {
                Tag::info().outline().small().child(tool.name)
            } else {
                Tag::primary().outline().small().child(tool.name)
            };
            tool_pills = tool_pills.child(tag);
        }

        let pair_card = GroupBox::new()
            .outline()
            .title("Pair a LAN / Tailscale Node (SPAKE2)")
            .child(
                v_flex()
                    .gap_2p5()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.pair_addr_input)))
                            .child(div().w(px(150.0)).child(Input::new(&self.pair_code_input)))
                            .child(
                                Button::new("do-pair-btn")
                                    .primary()
                                    .small()
                                    .label("Pair")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.start_pairing(cx);
                                    })),
                            ),
                    )
                    .when_some(self.pair_status.clone(), |this, (ok, msg)| {
                        this.child(if ok {
                            Alert::info("pair-status", msg)
                        } else {
                            Alert::error("pair-status", msg)
                        })
                    }),
            );

        let selected_card = if let Some(node) = selected {
            GroupBox::new()
                .outline()
                .title(node.name.clone())
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .child(
                            v_flex()
                                .gap_1()
                                .child(
                                    Label::new(format!(
                                        "ID: {} · {} ({})",
                                        node.id.as_str(),
                                        node.os.label(),
                                        node.arch.label()
                                    ))
                                    .text_sm(),
                                )
                                .child(
                                    Label::new(format!(
                                        "Address: {} · Resolution: {}",
                                        node.address.as_deref().unwrap_or("unassigned"),
                                        node.resolution.as_deref().unwrap_or("unknown")
                                    ))
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground),
                                ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Tag::secondary()
                                        .outline()
                                        .small()
                                        .child(node.permission.label()),
                                )
                                .child(Self::status_tag(node.status)),
                        ),
                )
                .into_any_element()
        } else {
            Alert::info(
                "no-paired-nodes",
                "Start `deskmesh node` on a Windows/Linux machine, then enter its address and 6-digit code above.",
            )
            .into_any_element()
        };

        let detail_panel = v_flex()
            .gap_4()
            .child(pair_card)
            .child(selected_card)
            .child(
                GroupBox::new()
                    .outline()
                    .title("Unified MCP Endpoint")
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                h_flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .px_3()
                                    .py_2()
                                    .rounded_md()
                                    .bg(cx.theme().secondary)
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                Icon::new(IconName::Terminal)
                                                    .size_4()
                                                    .text_color(cx.theme().primary),
                                            )
                                            .child(Label::new(MCP_STDIO_COMMAND).text_sm()),
                                    )
                                    .child(
                                        Clipboard::new("copy-mcp-cmd")
                                            .value(MCP_STDIO_COMMAND)
                                            .tooltip("Copy MCP command"),
                                    ),
                            )
                            .child(
                                Label::new(format!(
                                    "Discovery: {MDNS_SERVICE_TYPE} · QUIC port: {DEFAULT_QUIC_PORT}/udp"
                                ))
                                .text_xs()
                                .text_color(cx.theme().muted_foreground),
                            ),
                    ),
            )
            .child(
                GroupBox::new()
                    .outline()
                    .title(format!("Registered MCP Tools ({} Core Tools)", tools.len()))
                    .child(tool_pills),
            );

        h_flex()
            .flex_1()
            .size_full()
            .items_stretch()
            .child(
                v_flex()
                    .w(px(296.0))
                    .gap_4()
                    .p_4()
                    .bg(cx.theme().sidebar)
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                Label::new("PAIRED NODES")
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(paired_list),
                    )
                    .child(Separator::horizontal())
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                Label::new("LAN DISCOVERED (LIVE mDNS)")
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(discovered_list),
                    ),
            )
            .child(Separator::vertical())
            .child(v_flex().flex_1().p_5().child(detail_panel))
    }

    fn render_node_view(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let current_perm = self.permission;
        let code_display = self.pairing_code.to_string();
        let stopped = self.kill_switch.is_triggered();
        let fp = self
            .controller_cert
            .as_ref()
            .map(|c| c.fingerprint.short().to_string())
            .unwrap_or_else(|| "unavailable".to_string());

        let permission_btn = |label: &'static str, level: PermissionLevel, id: &'static str| {
            let active = current_perm == level;
            let button = Button::new(id)
                .small()
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.permission = level;
                    cx.notify();
                }));

            if active {
                button.primary()
            } else {
                button.outline()
            }
        };

        let checks = check_platform_environment();
        let mut checklist_body = v_flex();
        for (idx, item) in checks.into_iter().enumerate() {
            if idx > 0 {
                checklist_body = checklist_body.child(Separator::horizontal());
            }
            let badge = match item.status {
                CheckStatus::Ok => Tag::success().outline().small().child("OK"),
                CheckStatus::Warning => Tag::warning().outline().small().child("Check"),
                CheckStatus::ActionRequired => Tag::info().outline().small().child("Action"),
            };
            checklist_body = checklist_body.child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .py_2()
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(Label::new(item.title).text_sm())
                            .child(
                                Label::new(item.detail)
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground),
                            ),
                    )
                    .child(badge),
            );
        }

        v_flex()
            .flex_1()
            .gap_5()
            .p_6()
            .child(
                GroupBox::new()
                    .outline()
                    .title("One-Time Pairing Code (SPAKE2)")
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_4()
                            .child(
                                v_flex()
                                    .gap_1p5()
                                    .child(
                                        Label::new(code_display)
                                            .text_3xl()
                                            .font_weight(FontWeight::BOLD),
                                    )
                                    .child(
                                        Label::new(if stopped {
                                            "Emergency Stop active — remote control suspended.".to_string()
                                        } else {
                                            format!("Local Ed25519 fingerprint: fp:{fp}")
                                        })
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground),
                                    ),
                            )
                            .child(
                                Button::new("regen-code-btn")
                                    .outline()
                                    .icon(IconName::RefreshCw)
                                    .label("Regenerate Code")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pairing_code = generate_pairing_code();
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                GroupBox::new()
                    .outline()
                    .title("Local Permission Tier")
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Icon::new(IconName::Shield)
                                    .size_4()
                                    .text_color(cx.theme().primary),
                            )
                            .child(permission_btn("ReadOnly", PermissionLevel::ReadOnly, "perm-ro"))
                            .child(permission_btn(
                                "TestMode",
                                PermissionLevel::TestMode,
                                "perm-test",
                            ))
                            .child(permission_btn(
                                "FullControl",
                                PermissionLevel::FullControl,
                                "perm-full",
                            )),
                    ),
            )
            .child(
                GroupBox::new()
                    .outline()
                    .title("Platform Environment Checklist (Live)")
                    .child(checklist_body),
            )
    }
}

impl Render for DeskMeshApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stopped = self.kill_switch.is_triggered();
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

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);

            let bounds = Bounds::centered(None, size(px(1080.0), px(720.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| DeskMeshApp::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}
