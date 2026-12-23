mod activity;
mod agent;
mod controller;
mod node;
mod settings;
mod top_bar;
mod topology;

use crate::app::Language;
use deskmesh_protocol::PermissionLevel;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Theme, ThemeMode,
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    h_flex, v_flex,
};
use gpui_kit::*;

fn permission_name(level: PermissionLevel, lang: Language) -> &'static str {
    match level {
        PermissionLevel::ReadOnly => lang.t("只读", "Read only"),
        PermissionLevel::TestMode => lang.t("测试模式", "Test mode"),
        PermissionLevel::FullControl => lang.t("完全控制", "Full control"),
    }
}

pub fn apply_theme(mode: ThemeMode, cx: &mut App) {
    Theme::change(mode, None, cx);
    let tone = |light, dark| Hsla::from(rgb(if mode.is_dark() { dark } else { light }));
    Theme::update(cx, |theme| {
        theme.radius = px(8.);
        theme.shadow = false;
        let c = &mut theme.colors;
        c.background = tone(0xffffff, 0x171a22);
        c.foreground = tone(0x192134, 0xf3f5fb);
        c.muted_foreground = tone(0x637086, 0xa3aec2);
        c.muted = tone(0xf5f7fb, 0x212631);
        c.border = tone(0xe1e6ee, 0x313746);
        c.input = tone(0xd3dae6, 0x41495a);
        c.sidebar = tone(0xf6f8fc, 0x11141c);
        c.sidebar_foreground = tone(0x424e63, 0xc2cadc);
        c.sidebar_accent = tone(0xe5ebff, 0x23325a);
        c.sidebar_accent_foreground = tone(0x3156d5, 0xa3baff);
        c.accent = tone(0xecf0f7, 0x282e3b);
        c.accent_foreground = c.foreground;
        c.primary = tone(0x385ee7, 0x496cee);
        c.primary_hover = tone(0x2b50d4, 0x5b7bfa);
        c.primary_active = tone(0x2647b8, 0x3b5bda);
        c.primary_foreground = rgb(0xffffff).into();
        c.link = tone(0x3156d5, 0x99b5ff);
        c.ring = c.link;
        c.caret = c.link;
        c.selection = c.primary.opacity(0.2);
        c.button = c.background;
        c.button_hover = c.muted;
        c.button_active = c.accent;
        c.button_foreground = c.foreground;
        c.button_primary = c.primary;
        c.button_primary_foreground = c.primary_foreground;
        c.button_primary_hover = c.primary_hover;
        c.button_primary_active = c.primary_active;
        c.success = tone(0x087b56, 0x57d9ae);
        c.warning = tone(0xa15c10, 0xf3ba72);
        c.danger = tone(0xc33642, 0xff8991);
        c.button_danger = c.danger;
    });
}

fn icon(name: IconName, size: f32, color: Hsla) -> Icon {
    Icon::new(name).size(px(size)).text_color(color)
}

fn text(value: impl Into<SharedString>, size: f32, color: Hsla) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(size * 1.5))
        .text_color(color)
        .child(value.into())
}

fn title(value: impl Into<SharedString>, size: f32, cx: &App) -> Div {
    text(value, size, cx.theme().foreground).font_weight(FontWeight::SEMIBOLD)
}

fn muted(value: impl Into<SharedString>, cx: &App) -> Div {
    text(value, 13., cx.theme().muted_foreground)
}

fn mono(value: impl Into<SharedString>, size: f32, cx: &App) -> Div {
    text(value, size, cx.theme().foreground).font_family(cx.theme().mono_font_family.clone())
}

fn panel(cx: &App) -> Div {
    v_flex()
        .min_w_0()
        .bg(cx.theme().background)
        .rounded(px(14.))
        .border_1()
        .border_color(cx.theme().border)
}

fn section(name: IconName, label: &'static str, cx: &App) -> Div {
    h_flex()
        .gap(px(9.))
        .items_center()
        .child(icon(name, 18., cx.theme().link))
        .child(title(label, 16., cx))
}

fn dot(color: Hsla) -> Div {
    div().flex_shrink_0().size(px(7.)).rounded_full().bg(color)
}

fn status(label: impl Into<SharedString>, color: Hsla) -> Div {
    h_flex()
        .flex_shrink_0()
        .gap(px(7.))
        .items_center()
        .child(dot(color))
        .child(text(label, 12., color).font_weight(FontWeight::MEDIUM))
}

fn divider(cx: &App) -> Div {
    div()
        .w_full()
        .h(px(1.))
        .flex_shrink_0()
        .bg(cx.theme().border)
}

fn copy_button(
    id: impl Into<ElementId>,
    value: impl Into<SharedString>,
    lang: Language,
) -> Clipboard {
    let label = lang.t("复制", "Copy");
    Clipboard::new(id)
        .small()
        .value(value)
        .tooltip(label)
        .accessibility_label(label)
}

fn icon_button(id: &'static str, name: IconName, label: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .icon(name)
        .tooltip(label)
        .accessibility_label(label)
}

fn notice(value: impl Into<SharedString>, color: Hsla, glyph: IconName) -> Div {
    h_flex()
        .items_start()
        .gap(px(9.))
        .rounded(px(9.))
        .px(px(13.))
        .py(px(10.))
        .bg(color.opacity(0.08))
        .child(div().mt(px(2.)).child(icon(glyph, 16., color)))
        .child(text(value, 13., color).flex_1().min_w_0())
}

fn command_line(id: &'static str, command: String, lang: Language, cx: &App) -> Div {
    h_flex()
        .gap(px(10.))
        .items_center()
        .bg(cx.theme().background)
        .rounded(px(8.))
        .border_1()
        .border_color(cx.theme().input)
        .pl(px(12.))
        .pr(px(6.))
        .h(px(39.))
        .child(icon(IconName::Terminal, 16., cx.theme().muted_foreground))
        .child(mono(command.clone(), 13., cx).truncate().flex_1())
        .child(copy_button(id, command, lang))
}
