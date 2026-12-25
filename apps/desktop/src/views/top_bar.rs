use super::*;
use crate::app::{AppMode, DeskMeshApp};
use crate::backend::EmergencyAction;
use crate::preferences::{Appearance, Preferences};
use deskmesh_protocol::{Arch, OsKind};
use gpui_kit::component::{Disableable as _, scroll::ScrollableElement as _};
use gpui_kit::prelude::FluentBuilder as _;
use std::sync::{Arc, LazyLock};

static LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        include_bytes!("../../../../packaging/assets/deskmesh-256.png").to_vec(),
    ))
});

impl AppMode {
    fn label(self, lang: Language) -> &'static str {
        match self {
            Self::Controller => lang.t("设备网络", "Devices"),
            Self::Topology => lang.t("网络拓扑", "Topology"),
            Self::Settings => lang.t("设置", "Settings"),
            Self::Agent => lang.t("MCP 接入", "MCP setup"),
            Self::Activity => lang.t("活动记录", "Activity"),
            Self::Node => lang.t("本机节点", "Local node"),
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Controller => IconName::Network,
            Self::Topology => IconName::Waypoints,
            Self::Settings => IconName::Settings,
            Self::Agent => IconName::Plug,
            Self::Activity => IconName::Clock3,
            Self::Node => IconName::Monitor,
        }
    }
}

impl DeskMeshApp {
    fn navigation(&self, page: AppMode, compact: bool, cx: &Context<Self>) -> Button {
        let selected = self.mode == page;
        let t = cx.theme();
        let color = if selected {
            t.sidebar_accent_foreground
        } else {
            t.sidebar_foreground
        };
        let label = page.label(self.lang);
        Button::new(("page", page as usize))
            .ghost()
            .w_full()
            .h(px(40.))
            .rounded(px(9.))
            .when(selected, |button| button.bg(t.sidebar_accent))
            .when(compact, |button| button.tooltip(label))
            .accessibility_label(label)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(12.))
                    .when(compact, |row| row.justify_center())
                    .child(icon(page.icon(), 18., color))
                    .when(!compact, |row| {
                        row.child(text(label, 14., color).flex_1().font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        }))
                        .when(
                            page == AppMode::Controller
                                && !self.snapshot.controller.paired.is_empty(),
                            |row| {
                                row.child(
                                    text(
                                        self.snapshot.controller.paired.len().to_string(),
                                        12.,
                                        color,
                                    )
                                    .font_weight(FontWeight::MEDIUM),
                                )
                            },
                        )
                        .when(page == AppMode::Node && self.snapshot.node.running, |row| {
                            row.child(dot(if self.snapshot.node.kill_switch_active {
                                t.warning
                            } else {
                                t.success
                            }))
                        })
                        .when(
                            page == AppMode::Settings && self.available_update_version().is_some(),
                            |row| row.child(dot(t.link)),
                        )
                    }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.navigate(page, window, cx);
            }))
    }

    fn sidebar(&self, width: f32, compact: bool, short: bool, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        let t = cx.theme();
        let dark = t.is_dark();
        let ctrl = &self.snapshot.controller;
        let group = |label| {
            text(label, 12., t.muted_foreground)
                .pl(px(11.))
                .mb(px(4.))
                .font_weight(FontWeight::MEDIUM)
        };
        let theme = if dark {
            Appearance::Light
        } else {
            Appearance::Dark
        };
        let language = lang.t("English", "简体中文");
        let lang_button = Button::new("language")
            .ghost()
            .icon(IconName::Languages)
            .accessibility_label(language)
            .when(compact, |button| button.tooltip(language))
            .when(!compact, |button| button.label(language))
            .on_click(cx.listener(|this, _, window, cx| {
                let language = match this.lang {
                    Language::Chinese => Language::English,
                    Language::English => Language::Chinese,
                };
                this.set_preferences(
                    Preferences {
                        language: Some(language),
                        ..this.preferences
                    },
                    window,
                    cx,
                );
            }));
        let theme_button = icon_button(
            "theme-toggle",
            if dark { IconName::Sun } else { IconName::Moon },
            if dark {
                lang.t("切换到浅色", "Use light theme")
            } else {
                lang.t("切换到深色", "Use dark theme")
            },
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.set_preferences(
                Preferences {
                    appearance: theme,
                    ..this.preferences
                },
                window,
                cx,
            );
        }));

        v_flex()
            .h_full()
            .w(px(width))
            .flex_shrink_0()
            .bg(t.sidebar)
            .border_r_1()
            .border_color(t.border)
            .px(px(if compact { 16. } else { 14. }))
            .pb(px(15.))
            .pt(px(if cfg!(target_os = "macos") { 50. } else { 26. }))
            .child(
                h_flex()
                    .gap(px(8.))
                    .items_center()
                    .mb(px(if short { 14. } else { 32. }))
                    .when(compact, |row| row.justify_center())
                    .when(!compact, |row| row.pl(px(5.)))
                    .child(img(LOGO.clone()).size(px(39.)))
                    .when(!compact, |row| {
                        row.child(title("DeskMesh", 20., cx).font_weight(FontWeight::BOLD))
                    }),
            )
            .child(
                v_flex()
                    .gap(px(5.))
                    .when(!compact, |nav| {
                        nav.child(group(lang.t("主控台", "Controller")))
                    })
                    .child(self.navigation(AppMode::Controller, compact, cx))
                    .child(self.navigation(AppMode::Topology, compact, cx))
                    .child(self.navigation(AppMode::Agent, compact, cx))
                    .child(self.navigation(AppMode::Activity, compact, cx))
                    .child(div().h(px(if short { 5. } else { 15. })))
                    .when(!compact, |nav| {
                        nav.child(group(lang.t("此电脑", "This computer")))
                    })
                    .when(compact, |nav| nav.child(divider(cx)))
                    .child(self.navigation(AppMode::Node, compact, cx))
                    .child(self.navigation(AppMode::Settings, compact, cx)),
            )
            .child(div().flex_1())
            .when(!compact && !short, |side| {
                side.child(
                    v_flex()
                        .mx(px(10.))
                        .gap(px(5.))
                        .mb(px(19.))
                        .child(
                            h_flex()
                                .gap(px(7.))
                                .items_center()
                                .child(icon(IconName::Laptop, 15., t.muted_foreground))
                                .child(
                                    text(
                                        format!(
                                            "{}  ·  {}",
                                            OsKind::current().label(),
                                            Arch::current().label()
                                        ),
                                        13.,
                                        t.sidebar_foreground,
                                    )
                                    .font_weight(FontWeight::MEDIUM),
                                ),
                        )
                        .when(ctrl.connected, |info| {
                            info.child(
                                h_flex()
                                    .gap(px(6.))
                                    .items_center()
                                    .child(icon(
                                        IconName::FingerprintPattern,
                                        15.,
                                        t.muted_foreground,
                                    ))
                                    .child(
                                        mono(ctrl.fingerprint_short.clone(), 11., cx)
                                            .text_color(t.muted_foreground)
                                            .flex_1()
                                            .truncate(),
                                    )
                                    .child(
                                        copy_button(
                                            "copy-fingerprint",
                                            ctrl.fingerprint_short.clone(),
                                            lang,
                                        )
                                        .xsmall()
                                        .tooltip(
                                            lang.t("复制主控指纹", "Copy controller fingerprint"),
                                        )
                                        .accessibility_label(
                                            lang.t("复制主控指纹", "Copy controller fingerprint"),
                                        ),
                                    ),
                            )
                        })
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.))
                                .child(text(
                                    format!("DeskMesh v{}", env!("CARGO_PKG_VERSION")),
                                    12.,
                                    t.muted_foreground,
                                ))
                                .when_some(
                                    self.available_update_version().map(ToOwned::to_owned),
                                    |row, ver| {
                                        row.child(text(
                                            if lang == Language::Chinese {
                                                format!("v{ver} 可更新")
                                            } else {
                                                format!("v{ver} ready")
                                            },
                                            11.,
                                            t.link,
                                        ))
                                    },
                                ),
                        )
                        .when(self.snapshot.resources.memory_bytes > 0, |info| {
                            info.child(
                                h_flex()
                                    .gap(px(6.))
                                    .items_center()
                                    .child(icon(IconName::Gauge, 13., t.muted_foreground))
                                    .child(
                                        mono(
                                            format!(
                                                "CPU {} · {}",
                                                self.snapshot.resources.format_cpu(),
                                                self.snapshot.resources.format_memory(),
                                            ),
                                            11.,
                                            cx,
                                        )
                                        .text_color(t.muted_foreground)
                                        .truncate(),
                                    ),
                            )
                        }),
                )
            })
            .child(divider(cx))
            .child(
                div()
                    .mt(px(12.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .when(compact, |row| row.flex_col().gap(px(6.)))
                    .child(lang_button)
                    .child(theme_button),
            )
    }

    fn header(&self, padding: f32, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        let t = cx.theme();
        let ctrl = &self.snapshot.controller;
        let stopped = self.snapshot.fully_stopped();
        let action = if stopped {
            self.snapshot
                .resume_action()
                .unwrap_or(EmergencyAction::StopAll)
        } else {
            EmergencyAction::StopAll
        };
        let state = if self.stale {
            status(
                lang.t("服务超时，状态可能已过期", "Status may be outdated"),
                t.warning,
            )
        } else if ctrl.emergency_stopped {
            status(lang.t("主控已急停", "Controller paused"), t.danger)
        } else if ctrl.connected {
            status(
                if ctrl.embedded {
                    lang.t("内置主控运行中", "Built-in controller")
                } else {
                    lang.t("已连接主控服务", "Controller connected")
                },
                t.success,
            )
        } else if self.loaded {
            status(lang.t("主控未连接", "Controller offline"), t.warning)
        } else {
            status(lang.t("正在连接主控", "Connecting"), t.muted_foreground)
        };
        let stop_button = Button::new("emergency-stop")
            .h(px(34.))
            .px(px(13.))
            .rounded(px(8.))
            .when(stopped, |b| {
                b.primary()
                    .icon(IconName::Play)
                    .label(if action == EmergencyAction::ResumeAll {
                        lang.t("全部恢复", "Resume all")
                    } else {
                        lang.t("恢复主控", "Resume controller")
                    })
            })
            .when(!stopped, |b| {
                b.danger()
                    .outline()
                    .icon(IconName::OctagonPause)
                    .label(lang.t("紧急停止", "Emergency stop"))
            })
            .loading(self.stop_pending)
            .disabled(self.stop_pending)
            .on_click(cx.listener(move |this, _, _, cx| this.emergency_action(action, cx)));
        h_flex()
            .h(px(84.))
            .flex_shrink_0()
            .items_center()
            .px(px(padding))
            .gap(px(17.))
            .child(title(self.mode.label(lang), 24., cx).flex_1())
            .child(state)
            .child(div().h(px(18.)).w(px(1.)).bg(t.border))
            .child(stop_button)
    }
}

impl Render for DeskMeshApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = f32::from(window.viewport_size().width);
        let compact = width < 975.;
        let short = window.viewport_size().height < px(625.);
        let sidebar = if compact { 96. } else { 214. };
        let pad = if width < 1050. { 23. } else { 34. };
        let content_width = (width - sidebar - 2. * pad).min(1120.);
        let header_padding = (width - sidebar - content_width) / 2.;
        let lang = self.lang;
        let body = match self.mode {
            AppMode::Controller => self
                .render_controller_view(content_width, cx)
                .into_any_element(),
            AppMode::Topology => self
                .render_topology_view(content_width, cx)
                .into_any_element(),
            AppMode::Settings => self
                .render_settings_view(content_width, cx)
                .into_any_element(),
            AppMode::Node => self.render_node_view(content_width, cx).into_any_element(),
            AppMode::Agent => self.render_agent_view(cx).into_any_element(),
            AppMode::Activity => self.render_activity_view(cx).into_any_element(),
        };
        let t = cx.theme();
        let main = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.header(header_padding, cx))
            .when_some(self.snapshot.resume_action(), |main, resume| {
                let message = match resume {
                    EmergencyAction::ResumeAll => lang.t(
                        "主控和本机节点已急停。请单独确认远端任务的状态。",
                        "Controller and local node paused. Verify remote tasks separately.",
                    ),
                    EmergencyAction::ResumeController => lang.t(
                        "主控已发出急停请求。请单独确认远端任务的状态。",
                        "The controller requested a stop. Verify remote tasks separately.",
                    ),
                    _ => lang.t(
                        "本机节点已暂停接受远程操作。",
                        "Remote operations on this computer are paused.",
                    ),
                };
                let banner = notice(message, t.danger, IconName::OctagonPause)
                    .items_center()
                    .when(!self.snapshot.fully_stopped(), |banner| {
                        banner.child(
                            Button::new("resume-service")
                                .outline()
                                .small()
                                .icon(IconName::Play)
                                .label(if resume == EmergencyAction::ResumeController {
                                    lang.t("恢复主控", "Resume controller")
                                } else {
                                    lang.t("恢复本机节点", "Resume local node")
                                })
                                .disabled(self.stop_pending)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.emergency_action(resume, cx)
                                })),
                        )
                    });
                main.child(div().px(px(header_padding)).pb(px(14.)).child(banner))
            })
            .when_some(self.stop_error.clone(), |main, message| {
                main.child(div().px(px(header_padding)).pb(px(12.)).child(notice(
                    message,
                    t.danger,
                    IconName::CircleAlert,
                )))
            })
            .child(if self.mode == AppMode::Activity {
                v_flex()
                    .id("activity-page")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_center()
                    .overflow_hidden()
                    .child(
                        v_flex()
                            .w_full()
                            .h_full()
                            .min_h_0()
                            .max_w(px(1120. + 2. * pad))
                            .px(px(pad))
                            .pb(px(24.))
                            .child(body),
                    )
                    .into_any_element()
            } else {
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(
                        v_flex()
                            .id(("page-scroll", self.mode as usize))
                            .size_full()
                            .items_center()
                            .track_scroll(&self.page_scroll)
                            .overflow_y_scroll()
                            .child(
                                v_flex()
                                    .w_full()
                                    .max_w(px(1120. + 2. * pad))
                                    .flex_shrink_0()
                                    .px(px(pad))
                                    .pb(px(32.))
                                    .child(body),
                            ),
                    )
                    .vertical_scrollbar(&self.page_scroll)
                    .into_any_element()
            });
        h_flex()
            .size_full()
            .items_stretch()
            .bg(t.background)
            .text_color(t.foreground)
            .child(self.sidebar(sidebar, compact, short, cx))
            .child(main)
    }
}
