use super::*;
use crate::app::{AppMode, DeskMeshApp};
use crate::backend::ControllerSnapshot;
use deskmesh_protocol::{NodeInfo, NodeStatus, OsKind};
use gpui_kit::component::{
    Disableable as _,
    input::{Input, OtpInput},
    scroll::ScrollableElement as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use std::sync::{Arc, OnceLock};

pub(super) fn illustrated_panel(content: Div, art_width: f32, cx: &App) -> Div {
    // A background window may not get another frame after its initial paint.
    // Prepare this small, shared illustration once, before the first layout.
    static MESH: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
    let artwork = MESH.get_or_init(|| {
        cx.svg_renderer()
            .render_single_frame(include_bytes!("../../assets/mesh.svg"), 1.0)
            .ok()
    });
    let dark = cx.theme().is_dark();
    let (start, end, border) = if dark {
        (0x1d263d, 0x202d4e, 0x304267)
    } else {
        (0xf5f8ff, 0xe8efff, 0xd9e4fc)
    };
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .border_1()
        .border_color(rgb(border))
        .rounded(px(15.))
        .overflow_hidden()
        .bg(linear_gradient(
            100.,
            linear_color_stop(rgb(start), 0.),
            linear_color_stop(rgb(end), 1.),
        ))
        .child(content.flex_1().min_w_0())
        .when_some(artwork.clone(), |panel, image| {
            panel.child(
                img(image)
                    .w(px(art_width))
                    .h(px(art_width / 2.))
                    .flex_shrink_0(),
            )
        })
}

fn node_command(controller: &ControllerSnapshot) -> String {
    if controller.paired.is_empty() {
        return "deskmesh node".into();
    }
    // The CLI derives its ID from --name. Reusing a default ID would replace
    // another machine in the controller's registry.
    let mut n = controller.paired.len() + 1;
    loop {
        let id = format!("node-lab-{n}");
        if !controller.paired.iter().any(|node| node.id.as_str() == id)
            && !controller
                .discovered
                .iter()
                .any(|peer| peer.id.as_str() == id)
        {
            return format!("deskmesh node --name lab-{n}");
        }
        n += 1;
    }
}

fn onboarding(width: f32, controller: &ControllerSnapshot, lang: Language, cx: &App) -> Div {
    let first = controller.paired.is_empty();
    let heading = if first {
        lang.t("连接第一台测试机", "Pair your first device")
    } else {
        lang.t("连接另一台测试机", "Pair another device")
    };
    let hint = if first {
        lang.t(
            "在电脑上启动「本机节点」或运行下方命令。在 Android TV 上打开 DeskMesh，选择「开启会话」。然后在这里输入配对码。",
            "Start the local node or run the command on the other computer. On Android TV, choose Start session in DeskMesh. Enter its pairing code here.",
        )
    } else {
        lang.t(
            "在新电脑上运行下方命令并使用不同的节点名，或在 Android TV 的 DeskMesh 中开启会话。然后输入配对码。",
            "Run this command with a unique node name on the new computer, or start a session on Android TV. Enter its code here.",
        )
    };
    let content = v_flex()
        .pl(px(30.))
        .py(px(24.))
        .child(title(heading, 22., cx))
        .child(
            text(hint, 14., cx.theme().sidebar_foreground)
                .line_height(px(23.))
                .mt(px(8.))
                .max_w(px(360.)),
        )
        .child(
            div()
                .w_full()
                .max_w(px(if first { 242. } else { 322. }))
                .mt(px(18.))
                .child(command_line(
                    "copy-node-command",
                    node_command(controller),
                    lang,
                    cx,
                )),
        );
    let artwork = (width * 0.52)
        .min(510.)
        .min(width - if first { 280. } else { 342. });
    illustrated_panel(content, artwork, cx).min_h(px(214.))
}

pub(super) fn device_icon(os: OsKind, cx: &App) -> Div {
    let t = cx.theme();
    let (glyph, color) = match os {
        OsKind::Windows => (IconName::AppWindow, t.link),
        OsKind::MacOs => (IconName::Laptop, t.sidebar_foreground),
        OsKind::Linux => (IconName::Server, t.warning),
        OsKind::Android => (IconName::Monitor, t.success),
    };
    h_flex()
        .size(px(34.))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(9.))
        .bg(color.opacity(0.09))
        .child(icon(glyph, 18., color))
}

fn radar(cx: &App) -> Div {
    let blue = cx.theme().link;
    let ring = |diameter: f32, opacity| {
        v_flex()
            .items_center()
            .justify_center()
            .size(px(diameter))
            .rounded_full()
            .border_1()
            .border_color(blue.opacity(opacity))
    };
    ring(102., 0.09).child(
        ring(76., 0.16).child(ring(52., 0.10).bg(blue.opacity(0.08)).child(icon(
            IconName::Radar,
            25.,
            blue,
        ))),
    )
}

impl DeskMeshApp {
    fn nearby(&self, stacked: bool, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let lang = self.lang;
        let peers = self.snapshot.nearby().collect::<Vec<_>>();
        let connected = self.snapshot.controller.connected;
        let panel = panel(cx)
            .when(!stacked, |p| p.flex_1().min_h(px(300.)))
            .p(px(22.))
            .gap(px(12.))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(9.))
                    .child(section(
                        IconName::Radio,
                        lang.t("附近设备", "Nearby devices"),
                        cx,
                    ))
                    .child(
                        muted(peers.len().to_string(), cx)
                            .px(px(7.))
                            .bg(t.muted)
                            .rounded(px(6.)),
                    )
                    .child(div().flex_1())
                    .child(
                        icon_button(
                            "refresh",
                            IconName::RefreshCw,
                            lang.t("刷新设备列表", "Refresh devices"),
                        )
                        .small()
                        .on_click(cx.listener(|this, _, _, _| this.refresh())),
                    ),
            );
        if peers.is_empty() {
            let (heading, hint) = if connected {
                (
                    lang.t("暂未发现新设备", "No new devices found"),
                    lang.t(
                        "请确认两台电脑在同一局域网内。",
                        "Make sure both computers are on the same LAN.",
                    ),
                )
            } else {
                (
                    lang.t("正在连接主控", "Connecting to the controller"),
                    lang.t(
                        "连接后将自动显示附近的设备。",
                        "Nearby devices will appear once connected.",
                    ),
                )
            };
            return panel.child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .pb(px(15.))
                    .gap(px(7.))
                    .when(!stacked, |v| v.child(radar(cx)))
                    .child(title(heading, 15., cx).mt(px(7.)))
                    .child(muted(hint, cx).text_center()),
            );
        }
        let mut entries = v_flex().gap(px(10.)).flex_shrink_0();
        for peer in peers {
            let address = peer.addr.to_string();
            let selected = self.pair_addr_input.read(cx).value().as_ref() == address;
            let info = format!("{} · {}    {}", peer.os.label(), peer.arch.label(), address);
            let hint = format!(
                "{}  {}  ·  v{}",
                lang.t("指纹", "Fingerprint"),
                peer.short_fingerprint,
                peer.protocol_version
            );
            entries = entries.child(
                Button::new(SharedString::from(format!("peer-{}", peer.id)))
                    .ghost()
                    .w_full()
                    .h(px(86.))
                    .px(px(11.))
                    .border_1()
                    .border_color(if selected { t.link } else { t.border })
                    .when(selected, |b| b.bg(t.sidebar_accent))
                    .tooltip(format!("{} · {}", peer.name, address))
                    .accessibility_label(format!("{} {}", lang.t("选择", "Select"), peer.name))
                    .disabled(self.pairing)
                    .child(
                        h_flex()
                            .w_full()
                            .gap(px(10.))
                            .child(device_icon(peer.os, cx))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(title(peer.name.clone(), 14., cx).truncate())
                                    .child(muted(info, cx).truncate())
                                    .child(text(hint, 12., t.muted_foreground).truncate()),
                            )
                            .child(icon(
                                if selected {
                                    IconName::CircleCheck
                                } else {
                                    IconName::ChevronRight
                                },
                                16.,
                                t.link,
                            )),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pair_error = None;
                        this.pair_addr_input
                            .update(cx, |input, cx| input.set_value(address.clone(), window, cx));
                        this.pair_code_input.update(cx, |input, cx| {
                            input.set_value("", window, cx);
                            input.focus(window, cx);
                        });
                        this.page_scroll.scroll_to_bottom();
                        cx.notify();
                    })),
            );
        }
        panel.child(
            v_flex()
                .id("nearby-devices")
                .max_h(px(222.))
                .overflow_y_scrollbar()
                .child(entries),
        )
    }

    fn pairing_form(&self, width: f32, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let lang = self.lang;
        let addr_label = lang.t("设备地址", "Device address");
        let code_label = lang.t("六位配对码", "Pairing code");
        let cell_size = ((width - 48. - 36.) / 6.).clamp(32., 50.);
        panel(cx)
            .w(px(width))
            .flex_shrink_0()
            .gap(px(18.))
            .p(px(22.))
            .child(section(
                IconName::KeyRound,
                lang.t("配对信息", "Pairing details"),
                cx,
            ))
            .child(
                v_flex()
                    .gap(px(8.))
                    .child(
                        h_flex()
                            .justify_between()
                            .child(title(addr_label, 13., cx))
                            .child(text(
                                lang.t("局域网或 Tailscale IP", "LAN or Tailscale IP"),
                                12.,
                                t.muted_foreground,
                            )),
                    )
                    .child(
                        Input::new(&self.pair_addr_input)
                            .aria_label(addr_label)
                            .accessibility_id("device-address")
                            .h(px(39.))
                            .disabled(self.pairing)
                            .prefix(icon(IconName::Globe, 15., t.muted_foreground)),
                    ),
            )
            .child(
                v_flex()
                    .gap(px(8.))
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(title(code_label, 13., cx))
                            .child(
                                Button::new("paste-code")
                                    .ghost()
                                    .small()
                                    .icon(IconName::ClipboardPaste)
                                    .label(lang.t("粘贴", "Paste"))
                                    .text_color(t.link)
                                    .disabled(self.pairing)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.paste_code(window, cx)
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("pair-code")
                            .accessibility_id("pair-code")
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                let key = &event.keystroke;
                                if key.key == "enter" {
                                    this.start_pairing(cx);
                                } else if key.key == "v"
                                    && (key.modifiers.platform || key.modifiers.control)
                                {
                                    this.paste_code(window, cx);
                                } else {
                                    return;
                                }
                                window.prevent_default();
                                cx.stop_propagation();
                            }))
                            .child(
                                OtpInput::new(&self.pair_code_input)
                                    .with_size(px(cell_size))
                                    .disabled(self.pairing),
                            ),
                    ),
            )
            .when_some(self.pair_error.clone(), |panel, message| {
                panel.child(notice(message, t.danger, IconName::CircleAlert))
            })
            .child(
                Button::new("do-pair-btn")
                    .w_full()
                    .h(px(40.))
                    .primary()
                    .mt(px(3.))
                    .icon(IconName::Link2)
                    .label(if self.pairing {
                        lang.t("正在配对…", "Pairing…")
                    } else {
                        lang.t("配对设备", "Pair device")
                    })
                    .loading(self.pairing)
                    .disabled(self.pairing)
                    .on_click(cx.listener(|this, _, _, cx| this.start_pairing(cx))),
            )
    }

    fn device_details(&self, node: &NodeInfo, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let lang = self.lang;
        let id = node.id.clone();
        let checking = self.pending_inspection.as_ref() == Some(&id);
        let report = self
            .inspection
            .as_ref()
            .and_then(|result| result.as_ref().ok());
        let verified = report.map(|report| &report.info);
        let hint = if let Some(report) = report {
            let dt = report.checked_at;
            format!(
                "{} {:02}:{:02}:{:02} UTC",
                lang.t("读取于", "Checked at"),
                dt.hour(),
                dt.minute(),
                dt.second()
            )
        } else if node.address.is_none() {
            lang.t("等待设备广播地址。", "Waiting for an address.")
                .to_string()
        } else {
            lang.t("权限由目标电脑决定。", "Access is set on the device.")
                .to_string()
        };
        let indicator = match verified.map(|n| n.status).unwrap_or(node.status) {
            NodeStatus::Offline => status(lang.t("离线", "Offline"), t.muted_foreground),
            NodeStatus::Paused => status(lang.t("已暂停", "Paused"), t.warning),
            NodeStatus::Online if verified.is_some() => {
                status(lang.t("读取成功", "Responded"), t.success)
            }
            NodeStatus::Online => status(lang.t("已配对", "Paired"), t.link),
        };
        let field = |name: &'static str, value: String| {
            h_flex()
                .gap(px(10.))
                .items_center()
                .min_h(px(28.))
                .child(
                    muted(name, cx)
                        .w(px(if lang == Language::Chinese { 88. } else { 98. }))
                        .flex_shrink_0(),
                )
                .child(text(value, 14., t.foreground).flex_1().min_w_0().truncate())
        };
        panel(cx)
            .flex_1()
            .p(px(23.))
            .gap(px(14.))
            .child(
                h_flex()
                    .gap(px(12.))
                    .child(icon(
                        if verified.is_some() {
                            IconName::MonitorCheck
                        } else {
                            IconName::Monitor
                        },
                        23.,
                        t.link,
                    ))
                    .child(
                        title(node.name.clone(), 18., cx)
                            .truncate()
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(indicator),
            )
            .child(divider(cx))
            .child(
                v_flex()
                    .gap(px(8.))
                    .child(
                        field(lang.t("设备 ID", "Device ID"), node.id.to_string())
                            .child(copy_button("copy-id", node.id.to_string(), lang)),
                    )
                    .child(field(
                        lang.t("系统", "Platform"),
                        format!("{} · {}", node.os.label(), node.arch.label()),
                    ))
                    .child(
                        field(
                            lang.t("设备地址", "Address"),
                            node.address.clone().unwrap_or_else(|| "—".into()),
                        )
                        .when_some(node.address.clone(), |row, addr| {
                            row.child(copy_button("copy-address", addr, lang))
                        }),
                    )
                    .when_some(
                        verified
                            .and_then(|n| n.resolution.clone())
                            .or_else(|| node.resolution.clone()),
                        |rows, resolution| {
                            rows.child(field(lang.t("分辨率", "Resolution"), resolution))
                        },
                    )
                    .child(field(
                        lang.t("节点权限", "Permission"),
                        verified
                            .map(|n| match (n.os, n.permission) {
                                (OsKind::Android, PermissionLevel::TestMode) => {
                                    lang.t("全局查看和控制", "Global view and control")
                                }
                                _ => permission_name(n.permission, lang),
                            })
                            .unwrap_or(lang.t("尚未读取", "Not checked"))
                            .into(),
                    )),
            )
            .when_some(
                self.inspection.as_ref().and_then(|r| r.as_ref().err()),
                |panel, error| panel.child(notice(error.clone(), t.warning, IconName::CircleAlert)),
            )
            .when_some(self.unpair_error.as_ref(), |panel, error| {
                panel.child(notice(error.clone(), t.warning, IconName::CircleAlert))
            })
            .child(
                h_flex()
                    .mt_auto()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(muted(hint, cx).flex_1())
                    .child(if self.confirm_unpair.as_ref() == Some(&id) {
                        let id_confirm = id.clone();
                        let unpairing = self.unpairing.as_ref() == Some(&id);
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Button::new("cancel-unpair")
                                    .ghost()
                                    .label(lang.t("取消", "Cancel"))
                                    .disabled(unpairing)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_unpair = None;
                                        this.unpair_error = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("confirm-unpair")
                                    .danger()
                                    .loading(unpairing)
                                    .disabled(unpairing)
                                    .label(lang.t("确认移除", "Remove"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.unpair_selected_node(id_confirm.clone(), cx);
                                    })),
                            )
                            .into_any_element()
                    } else {
                        let id_unpair = id.clone();
                        Button::new("unpair-node")
                            .ghost()
                            .icon(IconName::CloudOff)
                            .label(lang.t("移除设备", "Forget device"))
                            .disabled(self.unpairing.is_some())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm_unpair = Some(id_unpair.clone());
                                this.unpair_error = None;
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .child(
                        Button::new("inspect-node")
                            .outline()
                            .icon(IconName::RefreshCw)
                            .label(lang.t("读取状态", "Check status"))
                            .disabled(
                                self.pending_inspection.is_some()
                                    || node.address.is_none()
                                    || self.snapshot.controller.emergency_stopped,
                            )
                            .loading(checking)
                            .on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.inspect_node(id.clone(), cx)
                                }),
                            ),
                    ),
            )
    }

    fn paired_devices(&self, selected: &NodeInfo, width: f32, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        let t = cx.theme();
        let nodes = &self.snapshot.controller.paired;
        let list = panel(cx)
            .w(px((width * 0.38).clamp(215., 355.)))
            .flex_shrink_0()
            .gap(px(5.))
            .p(px(12.))
            .child(
                h_flex()
                    .px(px(8.))
                    .py(px(10.))
                    .justify_between()
                    .child(title(lang.t("已配对设备", "Paired devices"), 16., cx))
                    .child(muted(nodes.len().to_string(), cx)),
            );
        let mut entries = v_flex().gap(px(5.)).flex_shrink_0();
        for node in nodes {
            let active = selected.id == node.id;
            let id = node.id.clone();
            let color = if active { t.link } else { t.muted_foreground };
            let info = match node.status {
                NodeStatus::Online => format!("{} · {}", node.os.label(), node.arch.label()),
                NodeStatus::Offline => {
                    format!("{} · {}", node.os.label(), lang.t("离线", "Offline"))
                }
                NodeStatus::Paused => {
                    format!("{} · {}", node.os.label(), lang.t("已暂停", "Paused"))
                }
            };
            entries = entries.child(
                Button::new(SharedString::from(format!("paired-{id}")))
                    .ghost()
                    .w_full()
                    .h(px(65.))
                    .px(px(10.))
                    .accessibility_label(node.name.clone())
                    .tooltip(node.name.clone())
                    .when(active, |b| b.bg(t.sidebar_accent))
                    .child(
                        h_flex()
                            .w_full()
                            .gap(px(11.))
                            .child(device_icon(node.os, cx))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(title(node.name.clone(), 14., cx).truncate())
                                    .child(muted(info, cx).truncate()),
                            )
                            .child(icon(IconName::ChevronRight, 15., color)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_node(id.clone());
                        cx.notify();
                    })),
            );
        }
        let list = list.child(
            v_flex()
                .id("paired-devices")
                .max_h(px(300.))
                .overflow_y_scrollbar()
                .child(entries),
        );
        let nearby = self.snapshot.nearby().count();
        v_flex()
            .gap(px(20.))
            .when_some(self.paired_name.clone(), |page, name| {
                page.child(notice(
                    if lang == Language::Chinese {
                        format!("已与 {name} 配对。")
                    } else {
                        format!("Paired with {name}.")
                    },
                    t.success,
                    IconName::CircleCheck,
                ))
            })
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon(IconName::Radio, 17., t.muted_foreground))
                    .child(
                        muted(
                            if nearby == 0 {
                                lang.t("附近暂无新设备", "No new devices nearby")
                                    .to_string()
                            } else if lang == Language::Chinese {
                                format!("发现 {nearby} 台未配对设备")
                            } else {
                                format!("Unpaired devices nearby: {nearby}")
                            },
                            cx,
                        )
                        .flex_1(),
                    )
                    .child(
                        Button::new("add-device")
                            .primary()
                            .icon(IconName::Plus)
                            .h(px(36.))
                            .label(lang.t("添加设备", "Add device"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adding = true;
                                this.page_scroll.set_offset(Point::default());
                                this.paired_name = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                h_flex()
                    .items_stretch()
                    .gap(px(18.))
                    .child(list)
                    .child(self.device_details(selected, cx)),
            )
            .child(self.agent_setup(width, cx))
    }

    fn agent_setup(&self, width: f32, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        let hint = lang.t(
            "在 MCP 客户端中配置一次 DeskMesh，Agent 就能通过 list_nodes 查看已配对设备。",
            "Add DeskMesh to your MCP client once. Your agent can then use list_nodes to see all paired devices.",
        );
        let content = v_flex()
            .items_start()
            .pl(px(24.))
            .py(px(20.))
            .gap(px(6.))
            .child(title(
                lang.t("让 AI Agent 使用这些设备", "Connect your AI agent"),
                17.,
                cx,
            ))
            .child(text(hint, 13., cx.theme().sidebar_foreground))
            .child(
                Button::new("agent-setup")
                    .mt(px(8.))
                    .outline()
                    .icon(IconName::Plug)
                    .label(lang.t("查看接入配置", "View MCP setup"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.navigate(AppMode::Agent, window, cx);
                    })),
            );
        illustrated_panel(content, (width * 0.33).min(310.), cx)
    }

    pub fn render_controller_view(&self, width: f32, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        if let Some(node) = self.selected_node()
            && !self.adding
        {
            return self.paired_devices(node, width, cx);
        }
        let stacked = width < 705.;
        let form_width = if stacked {
            width
        } else {
            (width * 0.46).clamp(345., 460.)
        };
        v_flex()
            .gap(px(22.))
            .when(!self.snapshot.controller.paired.is_empty(), |page| {
                page.child(
                    h_flex().child(
                        Button::new("back")
                            .ghost()
                            .icon(IconName::ArrowLeft)
                            .label(lang.t("返回已配对设备", "Back to paired devices"))
                            .disabled(self.pairing)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.clear_pairing(window, cx);
                            })),
                    ),
                )
            })
            .child(onboarding(width, &self.snapshot.controller, lang, cx))
            .child(
                h_flex()
                    .items_stretch()
                    .gap(px(20.))
                    .when(stacked, |row| row.flex_col())
                    .child(self.nearby(stacked, cx))
                    .child(self.pairing_form(form_width, cx)),
            )
            .child(
                h_flex()
                    .justify_center()
                    .gap(px(7.))
                    .child(icon(
                        IconName::ShieldCheck,
                        15.,
                        cx.theme().muted_foreground,
                    ))
                    .child(muted(
                        lang.t(
                            "使用一次性配对码建立信任，后续连接通过 mTLS 加密。",
                            "Pair with a one-time code. Subsequent connections use mutual TLS.",
                        ),
                        cx,
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{ControllerSnapshot, NodeInfo, NodeStatus, OsKind, node_command};
    use deskmesh_protocol::{Arch, DiscoveredPeer, NodeId, PermissionLevel};

    #[test]
    fn additional_device_command_avoids_paired_and_discovered_node_ids() {
        let mut controller = ControllerSnapshot::default();
        assert_eq!(node_command(&controller), "deskmesh node");
        controller.paired.push(NodeInfo {
            id: NodeId::new("node-lab-2"),
            name: "lab-2".into(),
            os: OsKind::Linux,
            arch: Arch::X86_64,
            status: NodeStatus::Offline,
            permission: PermissionLevel::ReadOnly,
            resolution: None,
            address: None,
            elevated: None,
            gui_available: None,
            shell: None,
        });
        controller.discovered.push(DiscoveredPeer {
            id: NodeId::new("node-lab-3"),
            name: "lab-3".into(),
            os: OsKind::Windows,
            arch: Arch::X86_64,
            short_fingerprint: "demo".into(),
            protocol_version: "1".into(),
            addr: "192.0.2.21:48120".parse().unwrap(),
            addresses: Vec::new(),
        });
        assert_eq!(node_command(&controller), "deskmesh node --name lab-4");
    }
}
