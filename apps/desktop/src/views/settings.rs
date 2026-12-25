use super::*;
use crate::app::DeskMeshApp;
use crate::preferences::{Appearance, Interval, Preferences, SaveState};
use crate::updater::{AppUpdateState, CURRENT_VERSION, InstallStage};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder as _;

fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / MIB)
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn theme_preview(appearance: Appearance) -> Div {
    let light = appearance != Appearance::Dark;
    let dark = appearance != Appearance::Light;
    let sidebar = if light { 0xe7edf7 } else { 0x10141f };
    let work = if dark { 0x222836 } else { 0xffffff };
    let line = if dark { 0x475269 } else { 0xdde4ef };
    let bar = |width, height, color| {
        div()
            .w(relative(width))
            .h(px(height))
            .bg(rgb(color))
            .rounded(px(2.))
    };
    h_flex()
        .w_full()
        .h(px(65.))
        .rounded(px(6.))
        .overflow_hidden()
        .border_1()
        .border_color(rgb(if dark { 0x303b53 } else { 0xd7dfec }))
        .child(
            v_flex()
                .w(relative(0.29))
                .h_full()
                .bg(rgb(sidebar))
                .p(px(7.))
                .gap(px(5.))
                .child(div().size(px(9.)).rounded(px(3.)).bg(rgb(0x4166ef)))
                .child(bar(1., 8., if light { 0xc3d2ff } else { 0x2a407a }))
                .child(bar(0.72, 4., if light { 0xc6d0e1 } else { 0x3e485d }))
                .child(bar(0.88, 4., if light { 0xc6d0e1 } else { 0x3e485d })),
        )
        .child(
            v_flex()
                .flex_1()
                .h_full()
                .bg(rgb(work))
                .p(px(9.))
                .gap(px(6.))
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(bar(0.36, 5., if dark { 0xa1afce } else { 0x70809d }))
                        .child(bar(0.19, 7., 0x4166ef)),
                )
                .child(
                    h_flex()
                        .flex_1()
                        .gap(px(6.))
                        .child(v_flex().flex_1().h_full().rounded(px(4.)).bg(rgb(if dark {
                            0x31394d
                        } else {
                            0xf0f4fa
                        })))
                        .child(
                            v_flex()
                                .w(relative(0.50))
                                .gap(px(5.))
                                .pt(px(4.))
                                .child(bar(0.91, 4., line))
                                .child(bar(1., 4., line))
                                .child(bar(0.66, 4., line)),
                        ),
                ),
        )
}

fn row_label(label: &'static str, description: &'static str, cx: &App) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap(px(4.))
        .child(title(label, 14., cx))
        .child(muted(description, cx))
}

fn option_label(group: &str, label: &str, selected: bool, lang: Language) -> String {
    if selected {
        format!("{group} · {label} · {}", lang.t("已选择", "Selected"))
    } else {
        format!("{group} · {label}")
    }
}

impl DeskMeshApp {
    fn choices(
        &self,
        id: &'static str,
        group_name: &'static str,
        options: impl IntoIterator<Item = (&'static str, Preferences)>,
        cx: &Context<Self>,
    ) -> Div {
        let t = cx.theme();
        let mut group = h_flex()
            .p(px(3.))
            .gap(px(3.))
            .rounded(px(9.))
            .bg(t.muted)
            .flex_shrink_0();
        for (index, (label, prefs)) in options.into_iter().enumerate() {
            let selected = prefs == self.preferences;
            group = group.child(
                Button::new((id, index))
                    .ghost()
                    .h(px(30.))
                    .px(px(13.))
                    .rounded(px(7.))
                    .label(label)
                    .accessibility_label(option_label(group_name, label, selected, self.lang))
                    .when(selected, |b| {
                        b.bg(t.background)
                            .border_1()
                            .border_color(t.border)
                            .text_color(t.link)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_preferences(prefs, window, cx)
                    })),
            );
        }
        group
    }

    fn software_update(&self, pad: f32, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        let t = cx.theme();
        let current_line = format!(
            "DeskMesh v{CURRENT_VERSION}  ·  {}",
            self.install_kind.label(lang)
        );
        let badge = match &self.update {
            AppUpdateState::Idle => None,
            AppUpdateState::Checking => {
                Some(status(lang.t("正在检查…", "Checking…"), t.muted_foreground))
            }
            AppUpdateState::UpToDate { .. } => {
                Some(status(lang.t("已是最新版本", "Up to date"), t.success))
            }
            AppUpdateState::Available(release) => Some(status(
                if lang == Language::Chinese {
                    format!("发现新版本 v{}", release.version)
                } else {
                    format!("Update v{} available", release.version)
                },
                t.link,
            )),
            AppUpdateState::Installing { .. } => {
                Some(status(lang.t("正在更新…", "Updating…"), t.link))
            }
            AppUpdateState::ReadyToRestart { .. } => {
                Some(status(lang.t("待重启生效", "Restart required"), t.warning))
            }
            AppUpdateState::Failed { .. } => {
                Some(status(lang.t("更新失败", "Update failed"), t.danger))
            }
        };

        let mut card = panel(cx).p(px(pad)).gap(px(16.)).child(
            h_flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(section(
                    IconName::PackageCheck,
                    lang.t("软件更新", "Software update"),
                    cx,
                ))
                .when_some(badge, |row, item| row.child(item)),
        );

        match &self.update {
            AppUpdateState::Idle | AppUpdateState::Checking | AppUpdateState::UpToDate { .. } => {
                let checking = matches!(self.update, AppUpdateState::Checking);
                let hint = match &self.update {
                    AppUpdateState::UpToDate { checked_version } => {
                        if lang == Language::Chinese {
                            format!("当前已运行最新版本（v{checked_version}）。")
                        } else {
                            format!("You are running the latest version (v{checked_version}).")
                        }
                    }
                    _ => lang
                        .t(
                            "从 GitHub Releases 检查更新，校验 SHA-256 后自动安装并重启。",
                            "Check GitHub Releases, verify SHA-256, install, and restart.",
                        )
                        .to_string(),
                };
                card = card.child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap(px(16.))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(4.))
                                .child(title(current_line, 14., cx))
                                .child(muted(hint, cx)),
                        )
                        .child(
                            Button::new("check-updates")
                                .outline()
                                .icon(IconName::RefreshCw)
                                .label(lang.t("检查更新", "Check for updates"))
                                .loading(checking)
                                .disabled(checking)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.check_for_updates(cx);
                                })),
                        ),
                );
            }
            AppUpdateState::Available(release) => {
                let release_for_install = release.clone();
                let notes_url = release.html_url.clone();
                let meta = if let Some(size) = release.asset_size {
                    format!(
                        "{}  ·  {}  ·  SHA-256",
                        release.asset_name,
                        format_bytes(size)
                    )
                } else {
                    format!("{}  ·  SHA-256", release.asset_name)
                };
                let summary_title = if lang == Language::Chinese {
                    format!("可更新至 v{}", release.version)
                } else {
                    format!("Ready to update to v{}", release.version)
                };
                card = card
                    .child(
                        v_flex()
                            .gap(px(8.))
                            .rounded(px(10.))
                            .bg(t.muted)
                            .p(px(13.))
                            .child(
                                h_flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .child(title(summary_title, 14., cx))
                                    .child(muted(current_line, cx)),
                            )
                            .child(mono(meta, 12., cx).text_color(t.muted_foreground))
                            .when_some(release.notes_summary.clone(), |box_el, notes| {
                                box_el.child(text(notes, 13., t.sidebar_foreground))
                            }),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .justify_end()
                            .gap(px(10.))
                            .child(
                                Button::new("release-notes")
                                    .ghost()
                                    .icon(IconName::ExternalLink)
                                    .label(lang.t("发行说明", "Release notes"))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.open_url(&notes_url);
                                    })),
                            )
                            .child(
                                Button::new("check-updates-again")
                                    .outline()
                                    .icon(IconName::RefreshCw)
                                    .label(lang.t("重新检查", "Recheck"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.check_for_updates(cx);
                                    })),
                            )
                            .child(
                                Button::new("install-update")
                                    .primary()
                                    .icon(IconName::Download)
                                    .label(lang.t("安装更新并重启", "Install & restart"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.start_install_update(release_for_install.clone(), cx);
                                    })),
                            ),
                    );
            }
            AppUpdateState::Installing { release, stage } => {
                let detail = match stage {
                    InstallStage::Downloading {
                        downloaded,
                        total: Some(total),
                    } if *total > 0 => {
                        let pct = ((*downloaded as f64 / *total as f64) * 100.0).min(100.0);
                        if lang == Language::Chinese {
                            format!(
                                "正在下载 v{}（{} / {}，{pct:.0}%）…",
                                release.version,
                                format_bytes(*downloaded),
                                format_bytes(*total)
                            )
                        } else {
                            format!(
                                "Downloading v{} ({} / {}, {pct:.0}%)…",
                                release.version,
                                format_bytes(*downloaded),
                                format_bytes(*total)
                            )
                        }
                    }
                    InstallStage::Downloading { downloaded, .. } => {
                        if lang == Language::Chinese {
                            format!(
                                "正在下载 v{}（{}）…",
                                release.version,
                                format_bytes(*downloaded)
                            )
                        } else {
                            format!(
                                "Downloading v{} ({})…",
                                release.version,
                                format_bytes(*downloaded)
                            )
                        }
                    }
                    InstallStage::Verifying => lang
                        .t("正在校验 SHA-256 完整性…", "Verifying SHA-256 checksum…")
                        .to_string(),
                    InstallStage::Applying => lang
                        .t(
                            "正在安装更新并准备重启应用…",
                            "Installing update and preparing to restart…",
                        )
                        .to_string(),
                };
                card = card.child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap(px(16.))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(4.))
                                .child(title(current_line, 14., cx))
                                .child(muted(detail, cx)),
                        )
                        .child(
                            Button::new("installing-update")
                                .primary()
                                .loading(true)
                                .disabled(true)
                                .label(lang.t("正在更新…", "Updating…")),
                        ),
                );
            }
            AppUpdateState::ReadyToRestart {
                release,
                plan,
                error,
            } => {
                let release_clone = release.clone();
                let plan_clone = plan.clone();
                let ready_text = if lang == Language::Chinese {
                    format!(
                        "v{} 已准备就绪，重启 DeskMesh 后完成更新。",
                        release.version
                    )
                } else {
                    format!(
                        "v{} is ready. Restart DeskMesh to finish updating.",
                        release.version
                    )
                };
                card = card
                    .when_some(error.clone(), |el, message| {
                        el.child(notice(message, t.warning, IconName::CircleAlert))
                    })
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap(px(16.))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(4.))
                                    .child(title(ready_text, 14., cx))
                                    .child(muted(current_line, cx)),
                            )
                            .child(
                                Button::new("restart-apply-update")
                                    .primary()
                                    .icon(IconName::RotateCw)
                                    .label(lang.t("立即重启应用", "Restart now"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.restart_for_update(
                                            release_clone.clone(),
                                            plan_clone.clone(),
                                            cx,
                                        );
                                    })),
                            ),
                    );
            }
            AppUpdateState::Failed { release, message } => {
                let release_for_retry = release.clone();
                let notes_url = release.as_ref().map(|r| r.html_url.clone());
                card = card
                    .child(notice(message.clone(), t.danger, IconName::CircleAlert))
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .child(muted(current_line, cx))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .when_some(notes_url, |row, url| {
                                        row.child(
                                            Button::new("failed-release-notes")
                                                .ghost()
                                                .icon(IconName::ExternalLink)
                                                .label(lang.t("发行说明", "Release notes"))
                                                .on_click(cx.listener(move |_, _, _, cx| {
                                                    cx.open_url(&url);
                                                })),
                                        )
                                    })
                                    .child(
                                        Button::new("retry-check-updates")
                                            .outline()
                                            .icon(IconName::RefreshCw)
                                            .label(lang.t("重新检查", "Check again"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.check_for_updates(cx);
                                            })),
                                    )
                                    .when_some(release_for_retry, |row, rel| {
                                        row.child(
                                            Button::new("retry-install-update")
                                                .primary()
                                                .icon(IconName::Download)
                                                .label(lang.t("重试安装", "Retry install"))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.start_install_update(rel.clone(), cx);
                                                })),
                                        )
                                    }),
                            ),
                    );
            }
        }
        card
    }

    fn resource_usage(&self, pad: f32, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        let t = cx.theme();
        let usage = self.snapshot.resources;
        let scope = if usage.process_count > 1 {
            if lang == Language::Chinese {
                format!("桌面端 + 后台服务（共 {} 个进程）", usage.process_count)
            } else {
                format!(
                    "Desktop app + background service ({} processes)",
                    usage.process_count
                )
            }
        } else if self.snapshot.controller.embedded || self.snapshot.node.embedded {
            lang.t(
                "桌面端进程（含内嵌服务）",
                "Desktop app (incl. embedded services)",
            )
            .to_string()
        } else {
            lang.t("桌面端进程", "Desktop app process").to_string()
        };
        let stat = |label: &'static str, value: String| {
            v_flex()
                .min_w(px(96.))
                .px(px(14.))
                .py(px(8.))
                .gap(px(2.))
                .rounded(px(9.))
                .bg(t.muted)
                .child(text(label, 11., t.muted_foreground))
                .child(mono(value, 15., cx).font_weight(FontWeight::MEDIUM))
        };
        let ram = if usage.memory_bytes > 0 {
            usage.format_memory()
        } else {
            "—".to_string()
        };
        panel(cx)
            .p(px(pad))
            .gap(px(14.))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(section(
                        IconName::Gauge,
                        lang.t("资源占用", "Resource usage"),
                        cx,
                    ))
                    .child(muted(scope, cx)),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(px(18.))
                    .child(row_label(
                        lang.t("DeskMesh 自身占用", "DeskMesh usage"),
                        lang.t(
                            "仅统计 DeskMesh 自身进程，每 2 秒采样一次。",
                            "Samples only DeskMesh processes every 2 seconds.",
                        ),
                        cx,
                    ))
                    .child(
                        h_flex()
                            .gap(px(10.))
                            .flex_shrink_0()
                            .child(stat("CPU", usage.format_cpu()))
                            .child(stat("RAM", ram)),
                    ),
            )
    }

    pub fn render_settings_view(&self, width: f32, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        let t = cx.theme();
        let prefs = self.preferences;
        let pad = if width < 700. { 18. } else { 23. };
        let mut content = v_flex().gap(px(18.));
        let error = match self.save_state {
            SaveState::ReadError => Some(lang.t(
                "无法读取本机设置，已使用默认值。下次更改时会重新保存。",
                "Could not read settings. Using defaults until you save a change.",
            )),
            SaveState::WriteError => Some(lang.t(
                "更改仅在本次运行中生效，无法保存到此电脑。",
                "Changes apply to this session only. Could not save settings.",
            )),
            _ => None,
        };
        if let Some(message) = error {
            content = content.child(
                notice(message, t.warning, IconName::CircleAlert)
                    .items_center()
                    .when(self.save_state == SaveState::WriteError, |row| {
                        row.child(
                            Button::new("retry-save")
                                .small()
                                .outline()
                                .label(lang.t("重试", "Retry"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.set_preferences(this.preferences, window, cx)
                                })),
                        )
                    }),
            );
        }
        let mut previews = h_flex().gap(px(13.)).items_stretch();
        for (index, (appearance, label)) in [
            (Appearance::System, lang.t("跟随系统", "System")),
            (Appearance::Light, lang.t("浅色", "Light")),
            (Appearance::Dark, lang.t("深色", "Dark")),
        ]
        .into_iter()
        .enumerate()
        {
            let active = prefs.appearance == appearance;
            let color = if active { t.link } else { t.sidebar_foreground };
            let card = Button::new(("appearance", index))
                .ghost()
                .flex_1()
                .min_w_0()
                .h(px(119.))
                .rounded(px(11.))
                .border_1()
                .px(px(11.))
                .border_color(if active { t.link } else { t.border })
                .when(active, |b| b.bg(t.primary.opacity(0.055)))
                .accessibility_label(option_label(
                    lang.t("外观", "Appearance"),
                    label,
                    active,
                    lang,
                ))
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(9.))
                        .child(theme_preview(appearance))
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .child(text(label, 13., color).font_weight(FontWeight::MEDIUM))
                                .when(active, |row| {
                                    row.child(icon(IconName::CircleCheck, 16., color))
                                }),
                        ),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_preferences(
                        Preferences {
                            appearance,
                            ..this.preferences
                        },
                        window,
                        cx,
                    )
                }));
            previews = previews.child(card);
        }

        let languages = self.choices(
            "locale",
            lang.t("界面语言", "Language"),
            [
                (
                    lang.t("跟随系统", "System"),
                    Preferences {
                        language: None,
                        ..prefs
                    },
                ),
                (
                    "简体中文",
                    Preferences {
                        language: Some(Language::Chinese),
                        ..prefs
                    },
                ),
                (
                    "English",
                    Preferences {
                        language: Some(Language::English),
                        ..prefs
                    },
                ),
            ],
            cx,
        );
        let general = panel(cx)
            .p(px(pad))
            .gap(px(19.))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(section(
                        IconName::Palette,
                        lang.t("外观与语言", "Appearance & language"),
                        cx,
                    ))
                    .when(error.is_none(), |row| {
                        let saved = self.save_state == SaveState::Saved;
                        let color = if saved { t.success } else { t.muted_foreground };
                        row.child(
                            h_flex()
                                .items_center()
                                .gap(px(6.))
                                .child(icon(
                                    if saved {
                                        IconName::Check
                                    } else {
                                        IconName::Laptop
                                    },
                                    15.,
                                    color,
                                ))
                                .child(text(
                                    if saved {
                                        lang.t("已保存到本机", "Saved on this computer")
                                    } else {
                                        lang.t("自动保存在本机", "Autosaved on this computer")
                                    },
                                    12.,
                                    color,
                                )),
                        )
                    }),
            )
            .child(previews)
            .child(divider(cx))
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(title(lang.t("界面语言", "Interface language"), 14., cx))
                    .child(languages),
            );

        let intervals = self.choices(
            "sampling",
            lang.t("采样间隔", "Sampling interval"),
            [
                (
                    lang.t("手动", "Manual"),
                    Preferences {
                        interval: Interval::Manual,
                        ..prefs
                    },
                ),
                (
                    lang.t("2 秒", "2 s"),
                    Preferences {
                        interval: Interval::TwoSeconds,
                        ..prefs
                    },
                ),
                (
                    lang.t("5 秒", "5 s"),
                    Preferences {
                        interval: Interval::FiveSeconds,
                        ..prefs
                    },
                ),
                (
                    lang.t("10 秒", "10 s"),
                    Preferences {
                        interval: Interval::TenSeconds,
                        ..prefs
                    },
                ),
            ],
            cx,
        );
        let monitoring = panel(cx).p(px(pad)).gap(px(16.))
            .child(section(IconName::Activity, lang.t("网络监控", "Network monitoring"), cx))
            .child(h_flex().items_center().gap(px(18.))
                .child(row_label(lang.t("采样间隔", "Sampling interval"),
                    lang.t("仅在网络拓扑页采样，离开后清空图表。", "Only while viewing Topology. Leaving clears the charts."), cx))
                .child(intervals))
            .child(notice(lang.t(
                "仅向已配对节点请求系统负载。流量按主控视角统计当前 DeskMesh 连接的收发量，包含采样通信。",
                "Only paired nodes report load. Traffic is measured at the controller for each DeskMesh connection and includes sampling.",
            ), t.sidebar_foreground, IconName::Info));

        let hide = lang.t("默认隐藏配对码", "Hide pairing codes by default");
        let privacy = panel(cx).p(px(pad)).gap(px(16.))
            .child(section(IconName::ShieldCheck, lang.t("本机隐私", "Local privacy"), cx))
            .child(h_flex().items_center().gap(px(18.))
                .child(row_label(hide, lang.t(
                    "打开本机节点页或生成新码时自动遮挡，点击眼睛图标可临时查看。",
                    "Hide codes when opening Local node or generating a new code. Use the eye icon to reveal it.",
                ), cx))
                .child(Switch::new("mask-pairing-code").checked(prefs.hide_code).accessibility_label(hide)
                    .on_change(cx.listener(|this, value: &bool, window, cx| {
                        this.set_preferences(Preferences { hide_code: *value, ..this.preferences }, window, cx)
                    }))));
        content
            .child(self.software_update(pad, cx))
            .child(self.resource_usage(pad, cx))
            .child(general)
            .child(monitoring)
            .child(privacy)
    }
}
