use super::*;
use crate::app::{DeskMeshApp, NodeAction, unix_time};
use deskmesh_protocol::{CheckFixAction, CheckStatus, PlatformCheckItem};
use gpui_kit::component::Disableable as _;
use gpui_kit::prelude::FluentBuilder as _;

fn check_copy(item: &PlatformCheckItem, lang: Language) -> (&str, &str) {
    let ready = item.status == CheckStatus::Ok;
    if lang == Language::Chinese {
        match item.title.as_str() {
            "macOS Screen Recording Permission" => {
                return (
                    "屏幕录制",
                    if ready {
                        "已允许截取屏幕内容。"
                    } else {
                        "要截取屏幕，请在「系统设置 → 隐私与安全性」中允许屏幕录制。"
                    },
                );
            }
            "macOS Accessibility Permission" => {
                return (
                    "辅助功能",
                    if ready {
                        "已允许使用鼠标和键盘控制界面。"
                    } else {
                        "要读取界面元素或模拟键鼠操作，请在「隐私与安全性」中允许辅助功能。"
                    },
                );
            }
            "Clipboard-Safe Text Input" => {
                return ("剪贴板输入", "粘贴文本后自动恢复原有剪贴板内容。");
            }
            "Linux X11 Session" => {
                return (
                    "X11 会话",
                    if ready {
                        "DISPLAY 与截图/键鼠依赖均已就绪。"
                    } else {
                        item.detail.as_str()
                    },
                );
            }
            "Linux Wayland Portal Token" => {
                return (
                    "Wayland 授权",
                    if ready {
                        "已保存 Portal 截图授权。"
                    } else {
                        "尚未保存 Portal 截图授权，请点击授权或切换到 Xorg 会话。"
                    },
                );
            }
            "Linux Wayland Input" => {
                return (
                    "Wayland 输入限制",
                    "默认构建使用 xdotool，仅对 XWayland 窗口生效；完整输入控制建议切换 Xorg。",
                );
            }
            "Linux Desktop Accessibility (AT-SPI2)" => {
                return (
                    "桌面无障碍 (AT-SPI2)",
                    if ready {
                        "已开启 AT-SPI2 无障碍总线，可读取 GTK4/Qt/浏览器界面元素。"
                    } else {
                        "GNOME 无障碍总线未开启，GTK4/Qt 应用不会暴露界面元素树。"
                    },
                );
            }
            "Linux Display Session" => {
                return (
                    "图形会话",
                    "未检测到可用桌面。图形测试需要配置 DISPLAY 或 Xvfb。",
                );
            }
            "Windows Desktop Session" => {
                return (
                    "Windows 桌面会话",
                    if ready {
                        "交互式桌面已就绪。"
                    } else {
                        "请在用户会话中启动 deskmesh worker。"
                    },
                );
            }
            "Windows UAC / Secure Desktop" => {
                return (
                    "Windows 提权 / UAC",
                    if ready {
                        "当前已具备管理员或 SYSTEM 服务权限，可免 UAC 安装软件和修改系统目录。"
                    } else {
                        "当前为普通用户权限（受 UAC 限制），无法运行需管理员权限的安装包或修改系统服务。"
                    },
                );
            }
            "Background Service" => {
                return (
                    "后台节点服务",
                    if ready {
                        "已安装后台节点服务。"
                    } else {
                        "尚未安装为后台服务；关闭桌面应用后内嵌节点也会停止。"
                    },
                );
            }
            _ => {}
        }
    }
    (&item.title, &item.detail)
}

fn fix_button_label(action: CheckFixAction, lang: Language) -> &'static str {
    match action {
        CheckFixAction::RequestMacScreenRecording | CheckFixAction::RequestMacAccessibility => {
            lang.t("前往授权", "Grant access")
        }
        CheckFixAction::AuthorizeWaylandPortal => lang.t("授权截图", "Authorize"),
        CheckFixAction::EnableLinuxAccessibility => lang.t("一键开启", "Enable"),
        CheckFixAction::RelaunchElevatedWindows => lang.t("以管理员重启", "Run as Admin"),
        CheckFixAction::InstallBackgroundService => lang.t("安装后台服务", "Install service"),
    }
}

fn tier_copy(level: PermissionLevel, lang: Language) -> (IconName, &'static str) {
    match level {
        PermissionLevel::ReadOnly => (
            IconName::ScanEye,
            lang.t(
                "可查看屏幕和取回文件。",
                "View the screen and retrieve files.",
            ),
        ),
        PermissionLevel::TestMode => (
            IconName::FlaskConical,
            lang.t(
                "可运行命令、传输文件和操作界面，拦截部分危险命令。",
                "Run commands, transfer files and control the UI. Some commands are blocked.",
            ),
        ),
        PermissionLevel::FullControl => (
            IconName::ShieldAlert,
            lang.t(
                "取消命令过滤，仍受系统权限限制。",
                "No command filtering. OS permissions still apply.",
            ),
        ),
    }
}

impl DeskMeshApp {
    fn local_service(&self, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        let t = cx.theme();
        let node = &self.snapshot.node;
        let busy = self.node_pending.is_some();
        let Some(info) = &node.info else {
            return panel(cx).p(px(24.)).gap(px(12.))
                .child(h_flex().gap(px(16.)).items_center()
                    .child(h_flex().size(px(52.)).rounded(px(14.)).bg(t.sidebar_accent)
                        .items_center().justify_center().child(icon(IconName::Monitor, 25., t.link)))
                    .child(v_flex().flex_1().min_w_0().gap(px(6.))
                        .child(title(lang.t("将此电脑用作测试机", "Use this computer as a test device"), 18., cx))
                        .child(muted(lang.t("启动节点后，使用一次性配对码将这台电脑添加到主控。", "Start the node, then use its one-time code to pair with a controller."), cx)))
                    .child(Button::new("start-node").primary().h(px(37.)).icon(IconName::Power)
                        .label(lang.t("启动节点", "Start node"))
                        .disabled(busy || self.is_emergency_stopped() || self.confirm_full_control || !self.loaded)
                        .loading(self.node_pending == Some(NodeAction::Start))
                        .on_click(cx.listener(|this, _, _, cx| this.node_action(NodeAction::Start, cx)))));
        };
        let port = node
            .listen_addr()
            .map(|addr| format!("UDP {}", addr.port()))
            .unwrap_or_else(|| "—".into());
        let state = if node.kill_switch_active {
            status(lang.t("已暂停", "Paused"), t.danger)
        } else if node.embedded {
            status(lang.t("运行中", "Running"), t.success)
        } else {
            status(lang.t("外部服务", "External service"), t.success)
        };
        panel(cx)
            .flex_1()
            .gap(px(10.))
            .p(px(20.))
            .child(
                h_flex()
                    .gap(px(10.))
                    .items_center()
                    .child(icon(IconName::Monitor, 19., t.link))
                    .child(
                        title(info.name.clone(), 17., cx)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .child(state),
            )
            .child(
                h_flex()
                    .gap(px(5.))
                    .items_center()
                    .child(
                        muted(format!("{}   ·   {}", info.id, port), cx)
                            .min_w_0()
                            .flex_1()
                            .truncate(),
                    )
                    .when(node.listen_addr().is_some(), |row| {
                        let expanded = self.local_addresses.is_some();
                        row.child(
                            Button::new("local-addresses")
                                .ghost()
                                .small()
                                .icon(if expanded {
                                    IconName::ChevronUp
                                } else {
                                    IconName::ChevronDown
                                })
                                .label(if expanded {
                                    lang.t("收起地址", "Hide IPs")
                                } else {
                                    lang.t("连接地址", "Show IPs")
                                })
                                .text_color(t.link)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.local_addresses = (!expanded)
                                        .then(|| this.snapshot.node.connection_addresses());
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(muted(lang.t("节点指纹", "Fingerprint"), cx))
                    .child(mono(node.fingerprint_short.clone(), 12., cx))
                    .child(copy_button(
                        "copy-local-fingerprint",
                        node.fingerprint_short.clone(),
                        lang,
                    )),
            )
            .child(
                h_flex()
                    .gap(px(10.))
                    .items_center()
                    .justify_between()
                    .child(muted(
                        if lang == Language::Chinese {
                            format!("已配对 {} 台主控", node.paired_count)
                        } else {
                            format!("Paired controllers: {}", node.paired_count)
                        },
                        cx,
                    ))
                    .when(node.embedded, |row| {
                        row.child(
                            Button::new("stop-node")
                                .outline()
                                .icon(IconName::Power)
                                .label(lang.t("停止节点", "Stop node"))
                                .disabled(busy)
                                .loading(self.node_pending == Some(NodeAction::Stop))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.node_action(NodeAction::Stop, cx)
                                })),
                        )
                    }),
            )
    }

    fn address_list(&self, addresses: &[(String, std::net::SocketAddr)], cx: &App) -> Div {
        let lang = self.lang;
        let mut list = panel(cx)
            .p(px(20.))
            .gap(px(8.))
            .child(section(IconName::Globe, lang.t("手动连接地址", "Manual connection"), cx))
            .child(muted(if addresses.is_empty() {
                lang.t("没有可用的网络地址。请检查网络连接。", "No addresses found. Check the network connection.")
            } else {
                lang.t("在主控的「设备地址」中输入同一网络下的地址。", "Enter an address on the same network in the controller’s Device address field.")
            }, cx));
        for (idx, (interface, address)) in addresses.iter().enumerate() {
            let interface = if interface.is_empty() {
                lang.t("节点地址", "Node address")
            } else {
                interface.as_str()
            };
            list = list.child(
                h_flex()
                    .items_center()
                    .gap(px(14.))
                    .child(muted(interface.to_string(), cx).w(px(150.)).truncate())
                    .child(
                        mono(address.to_string(), 13., cx)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .child(
                        copy_button(("copy-local-address", idx), address.to_string(), lang)
                            .accessibility_label(format!(
                                "{} {interface}",
                                lang.t("复制地址", "Copy address")
                            )),
                    ),
            );
        }
        list
    }

    fn pairing_ticket(&self, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let lang = self.lang;
        let node = &self.snapshot.node;
        let remaining = node
            .pairing_expires_at
            .unwrap_or_default()
            .saturating_sub(unix_time());
        let active = node.pairing_code.as_deref().filter(|_| remaining > 0);
        let hidden = self.hide_code;
        let label = if hidden {
            lang.t("显示配对码", "Show code")
        } else {
            lang.t("隐藏配对码", "Hide code")
        };
        panel(cx)
            .flex_1()
            .p(px(20.))
            .gap(px(10.))
            .justify_between()
            .child(
                h_flex()
                    .justify_between()
                    .child(section(
                        IconName::KeyRound,
                        lang.t("一次性配对码", "Pairing code"),
                        cx,
                    ))
                    .when(active.is_some(), |row| {
                        row.child(
                            icon_button(
                                "hide-code",
                                if hidden {
                                    IconName::Eye
                                } else {
                                    IconName::EyeOff
                                },
                                label,
                            )
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hide_code = !this.hide_code;
                                cx.notify();
                            })),
                        )
                    }),
            )
            .child(if let Some(code) = active {
                let mut digits = h_flex().gap(px(5.));
                for (idx, digit) in code.chars().enumerate() {
                    digits = digits.child(
                        mono(
                            if hidden {
                                "•".into()
                            } else {
                                digit.to_string()
                            },
                            22.,
                            cx,
                        )
                        .text_center()
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(34.))
                        .py(px(5.))
                        .rounded(px(7.))
                        .bg(t.sidebar_accent)
                        .text_color(t.link)
                        .when(idx == 3, |cell| cell.ml(px(6.))),
                    );
                }
                digits
            } else {
                muted(
                    lang.t(
                        "暂无有效配对码。需要添加主控时可重新生成。",
                        "No active code. Generate one to add a controller.",
                    ),
                    cx,
                )
            })
            .child(
                h_flex()
                    .justify_between()
                    .gap(px(10.))
                    .when(active.is_some(), |row| {
                        row.child(
                            h_flex()
                                .gap(px(6.))
                                .child(icon(IconName::Timer, 15., t.muted_foreground))
                                .child(mono(
                                    format!("{:02}:{:02}", remaining / 60, remaining % 60),
                                    13.,
                                    cx,
                                )),
                        )
                    })
                    .child(
                        Button::new("new-code")
                            .outline()
                            .icon(IconName::RefreshCw)
                            .label(lang.t("重新生成", "New code"))
                            .disabled(self.node_pending.is_some())
                            .loading(self.node_pending == Some(NodeAction::Regenerate))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.node_action(NodeAction::Regenerate, cx)
                            })),
                    ),
            )
    }

    fn permissions(&self, width: f32, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let lang = self.lang;
        let info = self.snapshot.node.info.as_ref();
        let current = info
            .map(|i| i.permission)
            .unwrap_or(self.startup_permission);
        let mut choices = h_flex().gap(px(12.)).items_stretch();
        for level in [
            PermissionLevel::ReadOnly,
            PermissionLevel::TestMode,
            PermissionLevel::FullControl,
        ] {
            let selected = current == level;
            let (glyph, hint) = tier_copy(level, lang);
            let name = permission_name(level, lang);
            let color = if selected {
                t.link
            } else {
                t.sidebar_foreground
            };
            let height = match (width < 760., lang) {
                (true, Language::English) => 174.,
                (false, Language::English) => 134.,
                (true, Language::Chinese) => 137.,
                (false, Language::Chinese) => 111.,
            };
            choices = choices.child(
                Button::new(("level", level as usize))
                    .ghost()
                    .flex_1()
                    .min_w_0()
                    .h(px(height))
                    .px(px(14.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(if selected { t.link } else { t.border })
                    .when(selected, |b| b.bg(t.link.opacity(0.055)))
                    .accessibility_label(format!("{name} · {hint}"))
                    .disabled(self.node_pending.is_some())
                    .child(
                        v_flex()
                            .size_full()
                            .pt(px(14.))
                            .gap(px(8.))
                            .child(
                                h_flex()
                                    .gap(px(7.))
                                    .items_center()
                                    .child(icon(glyph, 17., color))
                                    .child(
                                        text(name, 14., color)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .flex_1(),
                                    )
                                    .child(icon(
                                        if selected {
                                            IconName::CircleDot
                                        } else {
                                            IconName::Circle
                                        },
                                        15.,
                                        if selected { t.link } else { t.muted_foreground },
                                    )),
                            )
                            .child(muted(hint, cx).whitespace_normal()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if level == PermissionLevel::FullControl && !selected {
                            this.confirm_full_control = true;
                        } else if !selected {
                            this.node_action(NodeAction::Permission(level), cx);
                        } else {
                            this.confirm_full_control = false;
                        }
                        cx.notify();
                    })),
            );
        }
        panel(cx).p(px(20.)).gap(px(16.))
            .child(h_flex().justify_between().items_center()
                .child(section(IconName::ShieldCheck, lang.t("远程操作权限", "Remote access"), cx))
                .child(muted(if info.is_some() { lang.t("仅可在此电脑修改", "Managed on this computer") }
                    else { lang.t("启动后生效", "Applies at startup") }, cx)))
            .child(choices)
            .when(self.confirm_full_control, |panel| {
                panel.child(h_flex().gap(px(10.)).items_center()
                    .child(text(lang.t("允许已配对的主控运行未过滤的命令？建议仅在隔离测试机上开启。",
                        "Allow unfiltered commands from paired controllers? Only use this on an isolated test device."), 13., t.warning).flex_1())
                    .child(Button::new("cancel-full").ghost().label(lang.t("取消", "Cancel"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_full_control = false;
                            cx.notify();
                        })))
                    .child(Button::new("confirm-full").danger().outline().label(lang.t("允许完全控制", "Allow full control"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.node_action(NodeAction::Permission(PermissionLevel::FullControl), cx);
                        }))))
            })
    }

    fn health_checks(&self, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let lang = self.lang;
        let mut rows = panel(cx).px(px(20.)).pb(px(4.)).child(
            section(
                IconName::ListChecks,
                lang.t("环境检查", "System checks"),
                cx,
            )
            .py(px(16.)),
        );
        for (idx, item) in self.snapshot.node.health_items.iter().enumerate() {
            let (heading, description) = check_copy(item, lang);
            let (label, color) = match item.status {
                CheckStatus::Ok => (lang.t("就绪", "Ready"), t.success),
                CheckStatus::Warning => (lang.t("请检查", "Check"), t.warning),
                CheckStatus::ActionRequired => (lang.t("需授权", "Action needed"), t.warning),
            };
            let fix_action = (item.status != CheckStatus::Ok)
                .then_some(item.fix_action)
                .flatten();
            rows = rows.child(divider(cx)).child(
                h_flex()
                    .items_center()
                    .gap(px(12.))
                    .py(px(11.))
                    .child(
                        v_flex()
                            .gap(px(3.))
                            .flex_1()
                            .min_w_0()
                            .child(title(heading.to_string(), 14., cx))
                            .child(muted(description.to_string(), cx)),
                    )
                    .when_some(fix_action, |row, fix| {
                        row.child(
                            Button::new(("health-fix", idx))
                                .outline()
                                .small()
                                .label(fix_button_label(fix, lang))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.apply_health_fix(fix, cx);
                                })),
                        )
                    })
                    .child(status(label, color)),
            );
        }
        rows
    }

    pub fn render_node_view(&self, width: f32, cx: &Context<Self>) -> Div {
        let running = self.snapshot.node.running;
        v_flex()
            .gap(px(18.))
            .when_some(self.node_error.clone(), |page, message| {
                page.child(notice(message, cx.theme().danger, IconName::CircleAlert))
            })
            .child(
                h_flex()
                    .items_stretch()
                    .gap(px(18.))
                    .when(running && width < 690., |row| row.flex_col())
                    .child(self.local_service(cx).flex_1())
                    .when(running, |row| row.child(self.pairing_ticket(cx))),
            )
            .when_some(self.local_addresses.as_deref(), |page, addresses| {
                page.child(self.address_list(addresses, cx))
            })
            .child(self.permissions(width, cx))
            .child(self.health_checks(cx))
    }
}
