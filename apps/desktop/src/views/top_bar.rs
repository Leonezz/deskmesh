use crate::app::{AppMode, DeskMeshApp};
use deskmesh_protocol::PROTOCOL_VERSION;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, ThemeMode,
    button::{Button, ButtonVariants as _},
    h_flex,
    label::Label,
    tab::{Tab, TabBar},
    tag::Tag,
};
use gpui_kit::*;

impl DeskMeshApp {
    pub fn render_top_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let stopped = self.is_emergency_stopped();
        let selected_tab = match self.mode {
            AppMode::Controller => 0,
            AppMode::Node => 1,
        };
        let is_dark = self.theme_mode == ThemeMode::Dark;
        let badge = if self.snapshot.controller.connected {
            if self.snapshot.controller.embedded {
                format!("v{PROTOCOL_VERSION} · Embedded IPC")
            } else {
                format!("v{PROTOCOL_VERSION} · Daemon IPC")
            }
        } else {
            format!("v{PROTOCOL_VERSION} · Connecting...")
        };

        let kill_switch_btn = if stopped {
            Button::new("kill-switch-btn")
                .primary()
                .small()
                .icon(IconName::Play)
                .label("Resume Control")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_emergency_stop(cx);
                }))
        } else {
            Button::new("kill-switch-btn")
                .danger()
                .small()
                .icon(IconName::OctagonAlert)
                .label("Emergency Stop")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_emergency_stop(cx);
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
                    .child(Tag::secondary().small().outline().child(badge)),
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
}
