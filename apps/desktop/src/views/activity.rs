use super::*;
use crate::app::DeskMeshApp;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use time::OffsetDateTime;

fn event_time(timestamp: u64) -> String {
    i64::try_from(timestamp)
        .ok()
        .and_then(|secs| OffsetDateTime::from_unix_timestamp(secs).ok())
        .map(|dt| {
            format!(
                "{} {:02}:{:02}:{:02}",
                dt.date(),
                dt.hour(),
                dt.minute(),
                dt.second()
            )
        })
        .unwrap_or_else(|| "—".to_string())
}

fn event_label(action: &str, lang: Language) -> (IconName, &str) {
    match action {
        "pair_node" => (IconName::Link2, lang.t("配对设备", "Pair device")),
        "emergency_stop" => (IconName::OctagonPause, lang.t("请求急停", "Emergency stop")),
        "resume_control" => (IconName::Play, lang.t("恢复控制", "Resume control")),
        "set_emergency_stop" => (
            IconName::OctagonPause,
            lang.t("急停状态变更", "Stop state changed"),
        ),
        "push_file" => (IconName::Upload, lang.t("发送文件", "Send file")),
        "pull_file" => (IconName::Download, lang.t("取回文件", "Retrieve file")),
        "exec_command" => (IconName::Terminal, lang.t("执行命令", "Run command")),
        "process_start" => (IconName::Play, lang.t("启动进程", "Start process")),
        "process_kill" => (IconName::Square, lang.t("终止进程", "Stop process")),
        "screen_observe" => (IconName::ScanLine, lang.t("查看屏幕", "Observe screen")),
        "ui_action" => (
            IconName::MousePointer2,
            lang.t("操作界面", "Interact with UI"),
        ),
        "rollback_snapshot" => (IconName::RotateCcw, lang.t("回滚快照", "Restore snapshot")),
        _ => (IconName::Activity, action),
    }
}

impl DeskMeshApp {
    pub fn render_activity_view(&self, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        let t = cx.theme();
        let mut content = v_flex().gap(px(20.));
        let filter = |errors, label: &'static str| {
            Button::new(("filter", usize::from(errors)))
                .ghost()
                .label(label)
                .when(errors == self.errors_only, |b| {
                    b.bg(t.sidebar_accent).text_color(t.link)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.errors_only = errors;
                    cx.notify();
                }))
        };
        let recent = self.activity.as_ref().map_or(0, Vec::len);
        let failed = self
            .activity
            .as_ref()
            .map_or(0, |items| items.iter().filter(|event| !event.ok).count());
        content = content.child(
            h_flex()
                .items_center()
                .gap(px(6.))
                .child(filter(false, lang.t("全部请求", "All requests")))
                .child(filter(true, lang.t("仅看失败", "Failed only")))
                .child(div().flex_1())
                .when(recent > 0, |bar| {
                    bar.child(muted(
                        if lang == Language::Chinese {
                            format!("最近 {recent} 条请求中有 {failed} 条失败")
                        } else {
                            format!("{failed} failed out of {recent} recent requests")
                        },
                        cx,
                    ))
                }),
        );
        let events = match &self.activity {
            Ok(events) => events,
            Err(err) => return content.child(notice(err.clone(), t.danger, IconName::CircleAlert)),
        };
        let mut rows = panel(cx).overflow_hidden();
        let mut count: usize = 0;
        for event in events.iter().filter(|event| !self.errors_only || !event.ok) {
            if count == 0 {
                rows = rows.child(
                    h_flex()
                        .h(px(43.))
                        .bg(t.muted)
                        .px(px(20.))
                        .gap(px(12.))
                        .child(muted(lang.t("操作与详情", "Action & details"), cx).flex_1())
                        .child(muted(lang.t("目标", "Target"), cx).w(px(180.)))
                        .child(muted(lang.t("请求结果", "Request"), cx).w(px(80.)))
                        .child(muted(lang.t("时间 (UTC)", "Time (UTC)"), cx).w(px(150.))),
                );
            }
            let (glyph, label) = event_label(&event.action, lang);
            let mut summary = v_flex()
                .flex_1()
                .min_w_0()
                .child(text(label.to_string(), 14., t.foreground).truncate());
            if !event.detail.is_empty() {
                let detail: SharedString = event.detail.clone().into();
                summary = summary.child(
                    h_flex()
                        .min_w_0()
                        .gap(px(4.))
                        .items_center()
                        .child(
                            mono(detail.clone(), 12., cx)
                                .id(("activity-detail", count))
                                .text_color(t.muted_foreground)
                                .min_w_0()
                                .truncate()
                                .tooltip({
                                    let detail = detail.clone();
                                    move |window, cx| Tooltip::new(detail.clone()).build(window, cx)
                                }),
                        )
                        .child(copy_button(("activity-copy", count), detail, lang)),
                );
            }
            rows = rows.child(divider(cx)).child(
                h_flex()
                    .min_h(px(54.))
                    .py(px(8.))
                    .gap(px(12.))
                    .px(px(20.))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(10.))
                            .child(icon(glyph, 16., t.link))
                            .child(summary),
                    )
                    .child(
                        muted(
                            event
                                .node
                                .clone()
                                .unwrap_or_else(|| lang.t("主控", "Controller").into()),
                            cx,
                        )
                        .w(px(180.))
                        .flex_shrink_0()
                        .truncate(),
                    )
                    .child(div().w(px(80.)).child(if event.ok {
                        status(lang.t("成功", "OK"), t.success)
                    } else {
                        status(lang.t("失败", "Failed"), t.danger)
                    }))
                    .child(
                        mono(event_time(event.timestamp), 12., cx)
                            .text_color(t.muted_foreground)
                            .w(px(150.)),
                    ),
            );
            count += 1;
        }
        if count == 0 {
            rows = rows.child(
                v_flex()
                    .items_center()
                    .justify_center()
                    .min_h(px(275.))
                    .gap(px(9.))
                    .child(icon(
                        if self.errors_only {
                            IconName::CircleCheck
                        } else {
                            IconName::Clock3
                        },
                        32.,
                        t.link,
                    ))
                    .child(title(
                        if self.errors_only {
                            lang.t("近期没有失败的请求", "No recent failures")
                        } else {
                            lang.t("还没有活动记录", "No activity yet")
                        },
                        17.,
                        cx,
                    ))
                    .child(muted(
                        if self.errors_only && recent > 0 {
                            lang.t(
                                "切换至「全部请求」查看其他记录。",
                                "Select All requests to view the history.",
                            )
                        } else {
                            lang.t(
                                "配对设备或通过 Agent 发起操作后，记录会出现在这里。",
                                "Pair a device or use an agent to see activity here.",
                            )
                        },
                        cx,
                    )),
            );
        }
        content.child(rows)
            .child(v_flex().gap(px(5.))
                .child(muted(lang.t("仅显示本机默认主控日志。请求成功不代表命令退出码为零。", "Default local controller log. A successful request can still have a nonzero exit code."), cx))
                .child(mono("~/.deskmesh/controller/audit_log.jsonl", 12., cx).text_color(t.muted_foreground)))
    }
}
