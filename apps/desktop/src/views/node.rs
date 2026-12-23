use crate::app::DeskMeshApp;
use deskmesh_protocol::{CheckStatus, PermissionLevel};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    group_box::{GroupBox, GroupBoxVariants as _},
    h_flex,
    label::Label,
    separator::Separator,
    tag::Tag,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

impl DeskMeshApp {
    pub fn render_node_view(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let node = self.snapshot.node.clone();
        let current_perm = node
            .info
            .as_ref()
            .map(|i| i.permission)
            .unwrap_or(PermissionLevel::TestMode);
        let code_display = node
            .pairing_code
            .clone()
            .unwrap_or_else(|| "------".to_string());
        let stopped = node.kill_switch_active;

        let permission_btn = |label: &'static str, level: PermissionLevel, id: &'static str| {
            let active = node.running && current_perm == level;
            let button = Button::new(id)
                .small()
                .label(label)
                .disabled(!node.running)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_node_permission(level, cx);
                }));

            if active {
                button.primary()
            } else {
                button.outline()
            }
        };

        let mut checklist_body = v_flex();
        for (idx, item) in node.health_items.into_iter().enumerate() {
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

        let service_controls = if node.running {
            h_flex()
                .items_center()
                .gap_2()
                .child(Tag::success().small().child(if node.embedded {
                    "Running (Embedded)"
                } else {
                    "Connected (Daemon)"
                }))
                .when(node.embedded, |row| {
                    row.child(
                        Button::new("stop-node-btn")
                            .outline()
                            .small()
                            .label("Stop Node")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.stop_local_node(cx);
                            })),
                    )
                })
        } else {
            h_flex()
                .items_center()
                .gap_2()
                .child(Tag::secondary().small().child("Not Running"))
                .child(
                    Button::new("start-node-btn")
                        .primary()
                        .small()
                        .label("Start Local Node")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.start_local_node(cx);
                        })),
                )
        };

        v_flex()
            .flex_1()
            .gap_5()
            .p_6()
            .when_some(self.node_status_msg.clone(), |root, msg| {
                root.child(Alert::error("node-ipc-error", msg))
            })
            .child(
                GroupBox::new()
                    .outline()
                    .title("Local Node Daemon (IPC)")
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_4()
                            .child(
                                v_flex()
                                    .gap_1()
                                    .child(Label::new(
                                        if let Some(info) = &node.info {
                                            format!(
                                                "{} ({}) · {}",
                                                info.name,
                                                info.id.as_str(),
                                                info.address.as_deref().unwrap_or("unbound")
                                            )
                                        } else {
                                            "No local Node daemon detected. Start one here or run `deskmesh node`.".to_string()
                                        },
                                    ).text_sm())
                                    .child(
                                        Label::new(format!(
                                            "Node fp:{} · Paired controllers: {}",
                                            node.fingerprint_short, node.paired_count
                                        ))
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground),
                                    ),
                            )
                            .child(service_controls),
                    ),
            )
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
                                        Label::new(if !node.running {
                                            "Start the local Node daemon to activate a real 6-digit pairing ticket."
                                        } else if stopped {
                                            "Emergency Stop active — remote control suspended."
                                        } else {
                                            "Active 6-digit SPAKE2 pairing ticket bound to the Node Ed25519 certificate."
                                        })
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground),
                                    ),
                            )
                            .child(
                                Button::new("regen-code-btn")
                                    .outline()
                                    .disabled(!node.running)
                                    .icon(IconName::RefreshCw)
                                    .label("Regenerate Code")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.regenerate_node_code(cx);
                                    })),
                            ),
                    ),
            )
            .child(
                GroupBox::new()
                    .outline()
                    .title("Local Permission Tier (Node-Enforced Only)")
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Icon::new(IconName::Shield)
                                    .size_4()
                                    .text_color(cx.theme().primary),
                            )
                            .child(permission_btn(
                                "ReadOnly",
                                PermissionLevel::ReadOnly,
                                "perm-ro",
                            ))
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
