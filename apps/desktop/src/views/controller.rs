use crate::app::DeskMeshApp;
use deskmesh_mcp::core_tool_specs;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    group_box::{GroupBox, GroupBoxVariants as _},
    h_flex,
    input::Input,
    label::Label,
    separator::Separator,
    tag::Tag,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

const MCP_STDIO_COMMAND: &str = "deskmesh mcp --transport stdio";
const MDNS_SERVICE_LABEL: &str = "_deskmesh._tcp.local.";
const DEFAULT_QUIC_PORT: u16 = 48120;

impl DeskMeshApp {
    pub fn render_controller_view(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let paired_nodes = self.snapshot.controller.paired.clone();
        let discovered_peers = self.snapshot.controller.discovered.clone();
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
                Label::new(format!("Scanning {MDNS_SERVICE_LABEL}..."))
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
                                    "Discovery: {MDNS_SERVICE_LABEL} · QUIC port: {DEFAULT_QUIC_PORT}/udp · Controller fp:{}",
                                    if self.snapshot.controller.fingerprint_short.is_empty() {
                                        "..."
                                    } else {
                                        &self.snapshot.controller.fingerprint_short
                                    }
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
}
