use super::*;
use crate::app::DeskMeshApp;
use deskmesh_mcp::core_tool_specs;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use serde_json::json;
use std::sync::LazyLock;

const COMMAND: &str = "deskmesh mcp --transport stdio";

static CLIENT_CONFIG: LazyLock<String> = LazyLock::new(client_config);

fn client_config() -> String {
    // Bundled desktop installers can put the CLI beside the app, outside the client's PATH.
    let executable = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(format!("deskmesh{}", std::env::consts::EXE_SUFFIX)))
        .filter(|path| path.is_file())
        .and_then(|path| path.into_os_string().into_string().ok())
        .unwrap_or_else(|| "deskmesh".into());
    let command = json!(executable);
    format!(
        "{{\n  \"mcpServers\": {{\n    \"deskmesh\": {{\n      \"command\": {command},\n      \"args\": [\"mcp\", \"--transport\", \"stdio\"]\n    }}\n  }}\n}}"
    )
}

fn tool_text(name: &str, lang: Language) -> &'static str {
    match name {
        "list_nodes" => lang.t("列出已配对的测试机", "List paired devices"),
        "push_file" => lang.t("发送安装包或测试文件", "Send a build or test file"),
        "pull_file" => lang.t("取回日志和测试产物", "Retrieve logs and artifacts"),
        "exec_command" => lang.t("在目标电脑上运行命令", "Run a command on a device"),
        "process_start" => lang.t("启动后台任务或应用", "Start a background task or app"),
        "process_list" => lang.t("列出托管的后台进程", "List managed background processes"),
        "process_poll" => lang.t("查看进程状态和输出", "Read process status and output"),
        "process_kill" => lang.t("终止托管进程", "Stop a managed process"),
        "screen_observe" => lang.t("获取截图或界面元素树", "Capture the screen or UI tree"),
        "android_device" => lang.t(
            "管理 Android 设备、安装 APK 与全局应用控制",
            "Manage Android device, install APKs & control apps",
        ),
        "ui_action" => lang.t("模拟点击、输入和拖动", "Click, type or drag"),
        "rollback_snapshot" => lang.t("将测试虚拟机恢复到快照", "Restore a test VM snapshot"),
        _ => "",
    }
}

impl DeskMeshApp {
    pub fn render_agent_view(&self, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        let t = cx.theme();
        let tabs = |json: bool, label: &'static str| {
            Button::new(("format", usize::from(json)))
                .ghost()
                .label(label)
                .when(json == self.show_json, |btn| {
                    btn.bg(t.sidebar_accent).text_color(t.link)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.show_json = json;
                    cx.notify();
                }))
        };
        let value = if self.show_json {
            CLIENT_CONFIG.clone()
        } else {
            COMMAND.into()
        };
        let config = panel(cx).p(px(24.)).gap(px(15.))
            .child(h_flex().justify_between().items_center().gap(px(10.))
                .child(section(IconName::Plug, lang.t("连接 AI Agent", "Connect an AI agent"), cx))
                .child(h_flex().gap(px(4.))
                    .child(tabs(true, "JSON"))
                    .child(tabs(false, lang.t("命令行", "Command")))))
            .child(muted(if self.show_json {
                lang.t("把 deskmesh 条目加入客户端的 mcpServers 配置。所有已配对设备共用这一个入口。",
                    "Add the deskmesh entry to your client’s mcpServers configuration. One entry covers all paired devices.")
            } else {
                lang.t("在支持 stdio 的客户端中设置以下启动命令。请确保客户端可以找到 deskmesh 命令。",
                    "Use this launch command in a stdio client. The deskmesh CLI must be on the client’s PATH.")
            }, cx))
            .child(h_flex().items_start().gap(px(10.)).p(px(15.)).rounded(px(9.)).bg(t.muted)
                .child(div().id("config-source").flex_1().min_w_0().overflow_x_scrollbar()
                    .child(mono(value.clone(), 13., cx).whitespace_nowrap().line_height(px(21.))))
                .child(copy_button("copy-config", value, lang).label(lang.t("复制", "Copy"))))
            .child(h_flex().gap(px(8.)).items_center()
                .child(icon(IconName::Info, 15., t.link))
                .child(muted(lang.t("重新加载客户端后，让 Agent 调用 list_nodes 来验证接入。",
                    "Reload the client, then ask your agent to run list_nodes to verify the connection."), cx)));
        let tools = core_tool_specs();
        let mut table = panel(cx).overflow_hidden().child(
            h_flex()
                .px(px(24.))
                .py(px(18.))
                .items_center()
                .justify_between()
                .child(section(
                    IconName::Blocks,
                    lang.t("MCP 工具", "MCP tools"),
                    cx,
                ))
                .child(muted(
                    if lang == Language::Chinese {
                        format!("共 {} 项", tools.len())
                    } else {
                        format!("{} tools", tools.len())
                    },
                    cx,
                )),
        );
        for tool in tools {
            let label = if tool.read_only {
                lang.t("只读", "Read only")
            } else {
                lang.t("可更改", "Can modify")
            };
            table = table.child(divider(cx)).child(
                h_flex()
                    .px(px(24.))
                    .py(px(13.))
                    .gap(px(12.))
                    .child(mono(tool.name, 13., cx).w(px(170.)))
                    .child(muted(tool_text(tool.name, lang), cx).flex_1())
                    .child(text(
                        label,
                        12.,
                        if tool.read_only {
                            t.success
                        } else {
                            t.muted_foreground
                        },
                    )),
            );
        }
        v_flex().gap(px(20.)).child(config).child(table)
    }
}

#[cfg(test)]
mod tests {
    use super::{Language, client_config, core_tool_specs, json, tool_text};

    #[test]
    fn configuration_and_tool_descriptions_match_the_mcp_server() {
        let value: serde_json::Value = serde_json::from_str(&client_config()).unwrap();
        let entry = &value["mcpServers"]["deskmesh"];
        assert_eq!(entry["args"], json!(["mcp", "--transport", "stdio"]));
        assert!(
            entry["command"]
                .as_str()
                .unwrap()
                .ends_with(&format!("deskmesh{}", std::env::consts::EXE_SUFFIX))
                || entry["command"] == "deskmesh"
        );
        for tool in core_tool_specs() {
            for lang in [Language::Chinese, Language::English] {
                assert!(!tool_text(tool.name, lang).is_empty());
            }
        }
    }
}
