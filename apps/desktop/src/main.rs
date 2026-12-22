use deskmesh_controller::NodeRegistry;
use deskmesh_discovery::{DEFAULT_QUIC_PORT, DiscoveredPeer, MDNS_SERVICE_TYPE};
use deskmesh_mcp::core_tool_specs;
use deskmesh_node::KillSwitch;
use deskmesh_protocol::{
    Arch, NodeId, NodeInfo, NodeStatus, OsKind, PROTOCOL_VERSION, PairingCode, PermissionLevel,
};
use gpui::{
    App, Context, IntoElement, SharedString, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, rgb, size,
};

const PAIRING_CODE_POOL: &[&str] = &["482913", "705218", "193640", "854207", "316492"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppMode {
    Controller,
    Node,
}

struct DeskMeshApp {
    mode: AppMode,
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

    fn rotate_pairing_code(&mut self) {
        self.pairing_code_index = (self.pairing_code_index + 1) % PAIRING_CODE_POOL.len();
        self.pairing_code =
            PairingCode::new(PAIRING_CODE_POOL[self.pairing_code_index]).expect("valid pool code");
    }

    fn render_top_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let stopped = self.kill_switch.is_triggered();
        let controller_active = self.mode == AppMode::Controller;
        let node_active = self.mode == AppMode::Node;

        div()
            .flex()
            .items_center()
            .justify_between()
            .px_5()
            .py_3()
            .bg(rgb(0x161922))
            .border_b_1()
            .border_color(rgb(0x272c3a))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_base()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(0xf2f4f8))
                            .child("DeskMesh"),
                    )
                    .child(
                        div()
                            .px_2()
                            .py(px(2.0))
                            .rounded_sm()
                            .bg(rgb(0x242a38))
                            .text_xs()
                            .text_color(rgb(0x9aa4b2))
                            .child(format!("v{PROTOCOL_VERSION} · M0 Preview")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .p(px(3.0))
                    .rounded_md()
                    .bg(rgb(0x0f1117))
                    .border_1()
                    .border_color(rgb(0x272c3a))
                    .child(
                        div()
                            .id("tab-controller")
                            .px_3()
                            .py_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_sm()
                            .bg(if controller_active {
                                rgb(0x2d3548)
                            } else {
                                rgb(0x0f1117)
                            })
                            .text_color(if controller_active {
                                rgb(0xf2f4f8)
                            } else {
                                rgb(0x8892a6)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.mode = AppMode::Controller;
                                cx.notify();
                            }))
                            .child("Controller"),
                    )
                    .child(
                        div()
                            .id("tab-node")
                            .px_3()
                            .py_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_sm()
                            .bg(if node_active {
                                rgb(0x2d3548)
                            } else {
                                rgb(0x0f1117)
                            })
                            .text_color(if node_active {
                                rgb(0xf2f4f8)
                            } else {
                                rgb(0x8892a6)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.mode = AppMode::Node;
                                cx.notify();
                            }))
                            .child("Node"),
                    ),
            )
            .child(
                div()
                    .id("kill-switch-btn")
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_sm()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .bg(if stopped {
                        rgb(0x1f6f4a)
                    } else {
                        rgb(0xb42336)
                    })
                    .text_color(rgb(0xffffff))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_kill_switch();
                        cx.notify();
                    }))
                    .child(if stopped {
                        "Resume Control"
                    } else {
                        "Emergency Stop"
                    }),
            )
    }

    fn render_controller_view(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let paired_nodes = self.registry.list_paired();
        let discovered_peers = self.registry.list_discovered();
        let selected = self.selected_node();
        let tools = core_tool_specs();

        let mut paired_list = div().flex().flex_col().gap_2();
        for node in paired_nodes {
            let is_selected = selected
                .as_ref()
                .is_some_and(|current| current.id == node.id);
            let node_id = node.id.clone();
            let status_color = match node.status {
                NodeStatus::Online => rgb(0x22c55e),
                NodeStatus::Paused => rgb(0xf59e0b),
                NodeStatus::Offline => rgb(0x64748b),
            };
            let meta = format!("{} · {}", node.os.label(), node.arch.label());

            paired_list = paired_list.child(
                div()
                    .id(SharedString::from(format!("node-{}", node.id.as_str())))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(if is_selected {
                        rgb(0x232938)
                    } else {
                        rgb(0x161922)
                    })
                    .border_1()
                    .border_color(if is_selected {
                        rgb(0x4c6ef5)
                    } else {
                        rgb(0x232836)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_node_id = Some(node_id.clone());
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .size(px(8.0))
                                            .rounded_full()
                                            .bg(status_color),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(rgb(0xf2f4f8))
                                            .child(node.name),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x8892a6))
                                    .child(meta),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x9aa4b2))
                            .child(node.status.label()),
                    ),
            );
        }

        let mut discovered_list = div().flex().flex_col().gap_2();
        for peer in discovered_peers {
            discovered_list = discovered_list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(0x141720))
                    .border_1()
                    .border_color(rgb(0x232836))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(0xd0d7e2))
                                    .child(peer.name),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x60a5fa))
                                    .child("Pair (M1)"),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x7c8698))
                            .child(format!(
                                "{} · {} · fp:{}",
                                peer.os.label(),
                                peer.arch.label(),
                                peer.short_fingerprint
                            )),
                    ),
            );
        }

        let mut tool_pills = div().flex().flex_wrap().gap_2();
        for tool in tools {
            let badge_bg = if tool.read_only {
                rgb(0x1b2b3a)
            } else {
                rgb(0x2b2238)
            };
            let badge_fg = if tool.read_only {
                rgb(0x7dd3fc)
            } else {
                rgb(0xd8b4fe)
            };
            tool_pills = tool_pills.child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(badge_bg)
                    .border_1()
                    .border_color(rgb(0x2f3648))
                    .text_xs()
                    .text_color(badge_fg)
                    .child(tool.name),
            );
        }

        let detail_panel = if let Some(node) = selected {
            div()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .p_4()
                        .rounded_lg()
                        .bg(rgb(0x161922))
                        .border_1()
                        .border_color(rgb(0x272c3a))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_lg()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(0xf2f4f8))
                                        .child(node.name),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(0x8892a6))
                                        .child(format!(
                                            "ID: {} · {} ({}) · {}",
                                            node.id.as_str(),
                                            node.os.label(),
                                            node.arch.label(),
                                            node.address.as_deref().unwrap_or("unassigned")
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .px_2()
                                        .py_1()
                                        .rounded_sm()
                                        .bg(rgb(0x242a38))
                                        .text_xs()
                                        .text_color(rgb(0xcbd5e1))
                                        .child(node.permission.label()),
                                )
                                .child(
                                    div()
                                        .px_2()
                                        .py_1()
                                        .rounded_sm()
                                        .bg(match node.status {
                                            NodeStatus::Online => rgb(0x123824),
                                            NodeStatus::Paused => rgb(0x422c10),
                                            NodeStatus::Offline => rgb(0x242a38),
                                        })
                                        .text_xs()
                                        .text_color(match node.status {
                                            NodeStatus::Online => rgb(0x4ade80),
                                            NodeStatus::Paused => rgb(0xfbbf24),
                                            NodeStatus::Offline => rgb(0x94a3b8),
                                        })
                                        .child(node.status.label()),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_4()
                        .rounded_lg()
                        .bg(rgb(0x161922))
                        .border_1()
                        .border_color(rgb(0x272c3a))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(0x9aa4b2))
                                .child("UNIFIED MCP ENDPOINT (SINGLE SERVER FOR ALL NODES)"),
                        )
                        .child(
                            div()
                                .p_3()
                                .rounded_md()
                                .bg(rgb(0x0d1016))
                                .border_1()
                                .border_color(rgb(0x232836))
                                .text_sm()
                                .text_color(rgb(0x93c5fd))
                                .child("deskmesh mcp --transport stdio"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x7c8698))
                                .child(format!(
                                    "Discovery: {MDNS_SERVICE_TYPE} · QUIC port: {DEFAULT_QUIC_PORT}/udp"
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .p_4()
                        .rounded_lg()
                        .bg(rgb(0x161922))
                        .border_1()
                        .border_color(rgb(0x272c3a))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(0x9aa4b2))
                                .child("REGISTERED MCP TOOLS (9 CORE TOOLS)"),
                        )
                        .child(tool_pills),
                )
        } else {
            div()
                .p_4()
                .rounded_lg()
                .bg(rgb(0x161922))
                .text_sm()
                .text_color(rgb(0x8892a6))
                .child("No paired nodes yet. Pair a node discovered on your LAN.")
        };

        div()
            .flex()
            .flex_1()
            .size_full()
            .child(
                div()
                    .w(px(280.0))
                    .flex()
                    .flex_col()
                    .gap_5()
                    .p_4()
                    .bg(rgb(0x12151c))
                    .border_r_1()
                    .border_color(rgb(0x232836))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(0x8892a6))
                                    .child("PAIRED NODES (PREVIEW)"),
                            )
                            .child(paired_list),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(0x8892a6))
                                    .child("LAN DISCOVERED (PREVIEW)"),
                            )
                            .child(discovered_list),
                    ),
            )
            .child(div().flex_1().p_5().child(detail_panel))
    }

    fn render_node_view(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let current_perm = self.permission;
        let code_display = self.pairing_code.to_string();
        let stopped = self.kill_switch.is_triggered();

        let permission_btn = |label: &'static str, level: PermissionLevel, id: &'static str| {
            let active = current_perm == level;
            div()
                .id(id)
                .px_3()
                .py_2()
                .rounded_md()
                .cursor_pointer()
                .text_sm()
                .bg(if active {
                    rgb(0x2d3548)
                } else {
                    rgb(0x10131a)
                })
                .border_1()
                .border_color(if active {
                    rgb(0x4c6ef5)
                } else {
                    rgb(0x272c3a)
                })
                .text_color(if active {
                    rgb(0xf2f4f8)
                } else {
                    rgb(0x8892a6)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.permission = level;
                    cx.notify();
                }))
                .child(label)
        };

        let check_row = |title: &'static str, detail: &'static str| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .py_2()
                .border_b_1()
                .border_color(rgb(0x232836))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(0xd0d7e2))
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x8892a6))
                        .child(detail),
                )
        };

        div()
            .flex()
            .flex_col()
            .gap_5()
            .flex_1()
            .p_6()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .p_5()
                    .rounded_lg()
                    .bg(rgb(0x161922))
                    .border_1()
                    .border_color(rgb(0x272c3a))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(0x9aa4b2))
                                    .child("ONE-TIME PAIRING CODE (SPAKE2 · M1)"),
                            )
                            .child(
                                div()
                                    .text_3xl()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(rgb(0xf2f4f8))
                                    .child(code_display),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x7c8698))
                                    .child(if stopped {
                                        "Emergency Stop active — remote control suspended."
                                    } else {
                                        "Ready to advertise on LAN once M1 discovery is enabled."
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id("regen-code-btn")
                            .px_4()
                            .py_2()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgb(0x242a38))
                            .border_1()
                            .border_color(rgb(0x363e52))
                            .text_sm()
                            .text_color(rgb(0xf2f4f8))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.rotate_pairing_code();
                                cx.notify();
                            }))
                            .child("Regenerate Code"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_5()
                    .rounded_lg()
                    .bg(rgb(0x161922))
                    .border_1()
                    .border_color(rgb(0x272c3a))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(0x9aa4b2))
                            .child("LOCAL PERMISSION TIER"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(permission_btn("ReadOnly", PermissionLevel::ReadOnly, "perm-ro"))
                            .child(permission_btn("TestMode", PermissionLevel::TestMode, "perm-test"))
                            .child(permission_btn(
                                "FullControl",
                                PermissionLevel::FullControl,
                                "perm-full",
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_5()
                    .rounded_lg()
                    .bg(rgb(0x161922))
                    .border_1()
                    .border_color(rgb(0x272c3a))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(0x9aa4b2))
                            .child("PLATFORM ENVIRONMENT CHECKLIST"),
                    )
                    .child(check_row(
                        "macOS Screen Recording & Accessibility",
                        "Checked in M3 gui-engine",
                    ))
                    .child(check_row(
                        "Windows Session 0 / UAC Worker Split",
                        "Scheduled for M4",
                    ))
                    .child(check_row(
                        "Linux X11 / Wayland Portal restore_token",
                        "Scheduled for M3",
                    )),
            )
    }
}

impl Render for DeskMeshApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.mode {
            AppMode::Controller => self.render_controller_view(cx).into_any_element(),
            AppMode::Node => self.render_node_view(cx).into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(0x0f1117))
            .text_color(rgb(0xf2f4f8))
            .child(self.render_top_bar(cx))
            .child(body)
    }
}

fn main() {
    gpui_platform::application().run(|cx: &mut App| {
        let bounds = gpui::Bounds::centered(None, size(px(1040.0), px(680.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };

        let open = cx.open_window(options, |_, cx| cx.new(|_| DeskMeshApp::new()));
        cx.spawn(async move |_| {
            open.await.expect("failed to open DeskMesh window");
        })
        .detach();
    });
}
