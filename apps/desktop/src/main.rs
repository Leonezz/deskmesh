use deskmesh_controller::NodeRegistry;
use deskmesh_discovery::{DEFAULT_QUIC_PORT, DiscoveredPeer, MDNS_SERVICE_TYPE};
use deskmesh_mcp::core_tool_specs;
use deskmesh_node::KillSwitch;
use deskmesh_protocol::{
    Arch, NodeId, NodeInfo, NodeStatus, OsKind, PROTOCOL_VERSION, PairingCode, PermissionLevel,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Theme, ThemeMode,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    group_box::{GroupBox, GroupBoxVariants as _},
    h_flex,
    label::Label,
    separator::Separator,
    tab::{Tab, TabBar},
    tag::Tag,
    v_flex,
};
use gpui_kit::*;

const PAIRING_CODE_POOL: &[&str] = &["482913", "705218", "193640", "854207", "316492"];
const MCP_STDIO_COMMAND: &str = "deskmesh mcp --transport stdio";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppMode {
    Controller,
    Node,
}

struct DeskMeshApp {
    mode: AppMode,
    theme_mode: ThemeMode,
    registry: NodeRegistry,
    selected_node_id: Option<NodeId>,
    kill_switch: KillSwitch,
    permission: PermissionLevel,
    pairing_code_index: usize,
    pairing_code: PairingCode,
}

impl DeskMeshApp {
    fn new() -> Self {
        let mut registry = NodeRegistry::new();
        registry.upsert_paired(NodeInfo {
            id: NodeId::new("win-test-01"),
            name: "win-test".to_string(),
            os: OsKind::Windows,
            arch: Arch::X86_64,
            status: NodeStatus::Online,
            permission: PermissionLevel::TestMode,
            resolution: Some("1920x1080".to_string()),
            address: Some("192.168.1.42:48120".to_string()),
        });
        registry.upsert_paired(NodeInfo {
            id: NodeId::new("linux-test-01"),
            name: "linux-test".to_string(),
            os: OsKind::Linux,
            arch: Arch::X86_64,
            status: NodeStatus::Online,
            permission: PermissionLevel::TestMode,
            resolution: Some("2560x1440".to_string()),
            address: Some("192.168.1.48:48120".to_string()),
        });
        registry.upsert_discovered(DiscoveredPeer {
            id: NodeId::new("ubuntu-lab-02"),
            name: "ubuntu-lab-02".to_string(),
            os: OsKind::Linux,
            arch: Arch::X86_64,
            short_fingerprint: "9f4c2a1b8e30".to_string(),
            protocol_version: PROTOCOL_VERSION.to_string(),
            addr: "192.168.1.63:48120".parse().expect("valid sample addr"),
        });

        let pairing_code = PairingCode::new(PAIRING_CODE_POOL[0]).expect("valid seed code");

        Self {
            mode: AppMode::Controller,
            theme_mode: ThemeMode::Dark,
            registry,
            selected_node_id: Some(NodeId::new("win-test-01")),
            kill_switch: KillSwitch::new(),
            permission: PermissionLevel::TestMode,
            pairing_code_index: 0,
            pairing_code,
        }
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

    fn rotate_pairing_code(&mut self) {
        self.pairing_code_index = (self.pairing_code_index + 1) % PAIRING_CODE_POOL.len();
        self.pairing_code =
            PairingCode::new(PAIRING_CODE_POOL[self.pairing_code_index]).expect("valid pool code");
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
                            .child(format!("v{PROTOCOL_VERSION} · M0 Preview")),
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
        let discovered_peers = self.registry.list_discovered();
        let selected = self.selected_node();
        let tools = core_tool_specs();

        let mut paired_list = v_flex().gap_2();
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

        let mut discovered_list = v_flex().gap_2();
        for peer in discovered_peers {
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
                                .label("Pair (M1)"),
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

        let mut tool_pills = h_flex().flex_wrap().gap_2();
        for tool in &tools {
            let tag = if tool.read_only {
                Tag::info().outline().small().child(tool.name)
            } else {
                Tag::primary().outline().small().child(tool.name)
            };
            tool_pills = tool_pills.child(tag);
        }

        let detail_panel = if let Some(node) = selected {
            v_flex()
                .gap_4()
                .child(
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
                        ),
                )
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
                )
        } else {
            v_flex().child(Alert::info(
                "no-paired-nodes",
                "No paired nodes yet. Pair a node discovered on your LAN.",
            ))
        };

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
                                Label::new("PAIRED NODES (PREVIEW)")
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
                                Label::new("LAN DISCOVERED (PREVIEW)")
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

        let check_row = |title: &'static str, tag: Tag| {
            h_flex()
                .items_center()
                .justify_between()
                .py_2()
                .child(Label::new(title).text_sm())
                .child(tag)
        };

        v_flex()
            .flex_1()
            .gap_5()
            .p_6()
            .child(
                GroupBox::new()
                    .outline()
                    .title("One-Time Pairing Code (SPAKE2 · M1)")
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
                                            "Emergency Stop active — remote control suspended."
                                        } else {
                                            "Ready to advertise on LAN once M1 discovery is enabled."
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
                                        this.rotate_pairing_code();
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
                    .title("Platform Environment Checklist")
                    .child(
                        v_flex()
                            .child(check_row(
                                "macOS Screen Recording & Accessibility",
                                Tag::info().outline().small().child("M3 gui-engine"),
                            ))
                            .child(Separator::horizontal())
                            .child(check_row(
                                "Windows Session 0 / UAC Worker Split",
                                Tag::warning().outline().small().child("M4 hardening"),
                            ))
                            .child(Separator::horizontal())
                            .child(check_row(
                                "Linux X11 / Wayland Portal restore_token",
                                Tag::info().outline().small().child("M3 gui-engine"),
                            )),
                    ),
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

            let bounds = Bounds::centered(None, size(px(1080.0), px(700.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| DeskMeshApp::new()))
                .detach_and_log_err(cx);
        });
}
