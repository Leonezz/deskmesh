use super::controller::{device_icon, illustrated_panel};
use super::*;
use crate::app::{AppMode, DeskMeshApp};
use crate::monitor::{Rate, Reachability};
use deskmesh_protocol::{LinkStats, NodeInfo, NodeLoad};
use gpui_kit::component::Disableable as _;
use gpui_kit::prelude::FluentBuilder as _;

const PER_PAGE: usize = 6;
const HEIGHT: f32 = 342.;
const CARD_HEIGHT: f32 = 64.;
const GAP: f32 = 16.;
const EMPTY: &str = "—";

fn bytes(mut value: f64) -> String {
    let mut unit = "B";
    for next in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        if value < 1024. {
            break;
        }
        value /= 1024.;
        unit = next;
    }
    if value >= 100. || unit == "B" {
        format!("{value:.0} {unit}")
    } else {
        format!("{value:.1} {unit}")
    }
}

fn speed(value: Option<f64>) -> String {
    value.map_or_else(|| EMPTY.into(), |rate| format!("{}/s", bytes(rate)))
}

fn latency(link: Option<LinkStats>) -> String {
    match link.map(|s| s.rtt_us) {
        None => EMPTY.into(),
        Some(us) if us < 100 => "<0.1 ms".into(),
        Some(us) if us < 10_000 => format!("{:.1} ms", us as f64 / 1000.),
        Some(us) => format!("{:.0} ms", us as f64 / 1000.),
    }
}

fn uptime(secs: u64, lang: Language) -> String {
    let (days, hours, minutes) = (secs / 86400, secs / 3600 % 24, secs / 60 % 60);
    match (lang, days, hours) {
        (Language::Chinese, 0, 0) => format!("{minutes} 分 {} 秒", secs % 60),
        (Language::Chinese, 0, _) => format!("{hours} 小时 {minutes} 分"),
        (Language::Chinese, _, _) => format!("{days} 天 {hours} 小时"),
        (Language::English, 0, 0) => format!("{minutes}m {}s", secs % 60),
        (Language::English, 0, _) => format!("{hours}h {minutes}m"),
        (Language::English, _, _) => format!("{days}d {hours}h"),
    }
}

fn percent(value: Option<f32>) -> String {
    value.map_or_else(
        || EMPTY.into(),
        |fraction| format!("{:.0}%", fraction * 100.),
    )
}

fn cpu(load: NodeLoad) -> Option<f32> {
    load.cpu_tenths_percent
        .filter(|value| *value <= 1000)
        .map(|value| value as f32 / 1000.)
}

fn memory(load: NodeLoad) -> Option<f32> {
    (load.total_memory_bytes > 0 && load.used_memory_bytes <= load.total_memory_bytes)
        .then(|| load.used_memory_bytes as f32 / load.total_memory_bytes as f32)
}

fn state_label(
    state: Reachability,
    lang: Language,
    refreshing: bool,
    cx: &App,
) -> (&'static str, Hsla) {
    let t = cx.theme();
    match state {
        Reachability::Online => (lang.t("在线", "Online"), t.success),
        Reachability::Paused => (lang.t("已暂停", "Paused"), t.warning),
        Reachability::NoAddress => (lang.t("无地址", "No address"), t.muted_foreground),
        Reachability::Unreachable => (lang.t("无响应", "No reply"), t.danger),
        Reachability::Unknown if refreshing => (lang.t("检测中", "Checking"), t.link),
        Reachability::Unknown => (lang.t("待采样", "Unchecked"), t.muted_foreground),
    }
}

fn traffic_colors(cx: &App) -> (Hsla, Hsla) {
    (
        cx.theme().link,
        rgb(if cx.theme().is_dark() {
            0x42d1b4
        } else {
            0x068572
        })
        .into(),
    )
}

struct Edge {
    x: f32,
    y: f32,
    color: Hsla,
    connected: bool,
    selected: bool,
}

fn mesh_background(hub_x: f32, hub_y: f32, edges: Vec<Edge>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let at = |x, y| bounds.origin + point(px(x), px(y));
            let dot = |x, y, radius: f32, color: Hsla, window: &mut Window| {
                window.paint_quad(
                    fill(
                        Bounds::new(
                            at(x - radius, y - radius),
                            size(px(2. * radius), px(2. * radius)),
                        ),
                        color,
                    )
                    .corner_radii(px(radius)),
                );
            };
            let grid = cx.theme().muted_foreground.opacity(0.17);
            for x in (12..f32::from(bounds.size.width) as i32).step_by(18) {
                for y in (12..f32::from(bounds.size.height) as i32).step_by(18) {
                    dot(x as f32, y as f32, 0.85, grid, window);
                }
            }
            for edge in edges {
                let mut path = PathBuilder::stroke(px(if edge.selected { 2.1 } else { 1.6 }));
                if !edge.connected {
                    path = path.dash_array(&[px(4.), px(5.)]);
                }
                let delta = edge.x - hub_x;
                path.move_to(at(hub_x, hub_y));
                path.cubic_bezier_to(
                    at(edge.x, edge.y),
                    at(hub_x + delta * 0.65, hub_y),
                    at(hub_x + delta * 0.38, edge.y),
                );
                if let Ok(path) = path.build() {
                    window.paint_path(path, edge.color);
                }
                dot(edge.x, edge.y, 4.5, edge.color.opacity(0.20), window);
                dot(edge.x, edge.y, 2.5, edge.color, window);
            }
        },
    )
    .absolute()
    .inset_0()
}

fn hub(x: f32, y: f32, lang: Language, cx: &App) -> Div {
    let t = cx.theme();
    let halo = |d, opacity| {
        h_flex()
            .size(px(d))
            .rounded_full()
            .items_center()
            .justify_center()
            .bg(t.primary.opacity(opacity))
            .border_1()
            .border_color(t.primary.opacity(opacity * 2.))
    };
    v_flex()
        .absolute()
        .top(px(y - 59.))
        .left(px(x - 59.))
        .w(px(118.))
        .items_center()
        .child(
            halo(118., 0.045).child(
                halo(86., 0.09).child(
                    h_flex()
                        .size(px(54.))
                        .rounded(px(17.))
                        .items_center()
                        .justify_center()
                        .bg(t.primary)
                        .child(icon(IconName::Network, 26., t.primary_foreground)),
                ),
            ),
        )
        .child(
            text(lang.t("本机主控", "Controller"), 13., t.link)
                .font_weight(FontWeight::SEMIBOLD)
                .mt(px(-15.))
                .bg(t.sidebar)
                .rounded(px(7.))
                .px(px(7.))
                .py(px(2.)),
        )
}

fn gauge(label: &'static str, value: Option<f32>, caption: String, cx: &App) -> Div {
    let t = cx.theme();
    let color = if value.is_some_and(|v| v > 0.9) {
        t.warning
    } else {
        t.link
    };
    v_flex()
        .gap(px(6.))
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(text(label, 13., t.sidebar_foreground))
                .child(text(caption, 13., t.foreground).font_weight(FontWeight::MEDIUM)),
        )
        .child(
            div()
                .w_full()
                .h(px(5.))
                .bg(t.accent)
                .rounded_full()
                .when_some(value, |track, fraction| {
                    track.child(
                        div()
                            .h_full()
                            .w(relative(fraction))
                            .bg(color)
                            .rounded_full(),
                    )
                }),
        )
}

fn traffic_chart(samples: Vec<Rate>, fallback: &'static str, cx: &App) -> Div {
    let t = cx.theme();
    let area = v_flex()
        .h(px(52.))
        .w_full()
        .rounded(px(6.))
        .justify_center()
        .items_center();
    if samples.len() < 2 {
        return area
            .bg(t.muted)
            .child(text(fallback, 12., t.muted_foreground));
    }
    let (tx, rx) = traffic_colors(cx);
    let grid = t.border;
    area.child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                let start = samples[0].elapsed_ms;
                let span = (samples.last().unwrap().elapsed_ms - start).max(1) as f32;
                let peak = samples.iter().fold(1_f64, |a, s| a.max(s.tx).max(s.rx));
                let at = |x, y| bounds.origin + point(px(x), px(y));
                for y in [3., h / 2., h - 3.] {
                    window.paint_quad(fill(
                        Bounds::new(at(0., y), size(px(w), px(1.))),
                        grid.opacity(0.7),
                    ));
                }
                for (upload, color) in [(false, rx), (true, tx)] {
                    let mut line = PathBuilder::stroke(px(1.8));
                    let mut area = PathBuilder::fill();
                    area.move_to(at(0., h - 2.));
                    for (index, sample) in samples.iter().enumerate() {
                        let value = if upload { sample.tx } else { sample.rx };
                        let x = (sample.elapsed_ms - start) as f32 / span * (w - 2.) + 1.;
                        let p = at(x, h - 3. - (value / peak) as f32 * (h - 7.));
                        if index == 0 {
                            line.move_to(p);
                        } else {
                            line.line_to(p);
                        }
                        area.line_to(p);
                    }
                    area.line_to(at(w, h - 2.));
                    area.close();
                    if let Ok(path) = area.build() {
                        window.paint_path(path, color.opacity(0.08));
                    }
                    if let Ok(path) = line.build() {
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .size_full(),
    )
}

impl DeskMeshApp {
    fn topology_toolbar(&self, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let lang = self.lang;
        let nodes = &self.snapshot.controller.paired;
        let online = nodes
            .iter()
            .filter(|node| self.monitor.status(node) == Reachability::Online)
            .count();
        let available = self.can_monitor() && nodes.iter().any(|node| node.address.is_some());
        let paused = self.monitor.paused;
        let period = self.preferences.interval.period();
        let state = if !available {
            lang.t("采样不可用", "Sampling unavailable").into()
        } else if self.monitor.refreshing() {
            lang.t("正在采样", "Sampling…").into()
        } else if paused {
            lang.t("已暂停采样", "Sampling paused").into()
        } else if let Some(interval) = period {
            match lang {
                Language::Chinese => format!("每 {} 秒采样", interval.as_secs()),
                Language::English => format!("Every {}s", interval.as_secs()),
            }
        } else {
            lang.t("手动采样", "Manual sampling").into()
        };
        let checked_at = self
            .selected_node()
            .and_then(|node| self.monitor.get(&node.id))
            .and_then(|record| record.checked_at);
        let counter = if checked_at.is_none() && online == 0 {
            format!("{}  {}", nodes.len(), lang.t("个节点", "paired"))
        } else {
            format!("{online} / {}  {}", nodes.len(), lang.t("在线", "online"))
        };
        let stamp = if let Some(dt) = checked_at {
            format!(
                " · {:02}:{:02}:{:02} UTC",
                dt.hour(),
                dt.minute(),
                dt.second()
            )
        } else {
            String::new()
        };
        h_flex()
            .h(px(36.))
            .items_center()
            .gap(px(10.))
            .child(status(
                counter,
                if online > 0 {
                    t.success
                } else {
                    t.muted_foreground
                },
            ))
            .child(div().w(px(1.)).h(px(14.)).bg(t.border))
            .child(
                text(format!("{state}{stamp}"), 13., t.muted_foreground)
                    .flex_1()
                    .truncate(),
            )
            .when(period.is_some(), |row| {
                row.child(
                    Button::new("toggle-monitor")
                        .ghost()
                        .icon(if paused {
                            IconName::Play
                        } else {
                            IconName::Pause
                        })
                        .label(if paused {
                            lang.t("继续采样", "Resume")
                        } else {
                            lang.t("暂停采样", "Pause")
                        })
                        .disabled(!available)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.monitor.paused = !this.monitor.paused;
                            this.sync_monitor(false);
                            cx.notify();
                        })),
                )
            })
            .child(
                Button::new("refresh-monitor")
                    .outline()
                    .label(lang.t("刷新", "Refresh"))
                    .icon(IconName::RefreshCw)
                    .disabled(!available || self.monitor.refreshing())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sync_monitor(true);
                        cx.notify();
                    })),
            )
    }

    fn topology_map(&self, width: f32, selected: &NodeInfo, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        let t = cx.theme();
        let nodes = &self.snapshot.controller.paired;
        let index = nodes
            .iter()
            .position(|node| node.id == selected.id)
            .unwrap_or_default();
        let page = index / PER_PAGE;
        let pages = nodes.len().div_ceil(PER_PAGE);
        let start = page * PER_PAGE;
        let visible = &nodes[start..(start + PER_PAGE).min(nodes.len())];
        let width = width - 2.;
        let hub_x = width * if visible.len() == 1 { 0.28 } else { 0.5 };
        let hub_y = HEIGHT / 2. + 6.;
        let card_w = (width * 0.315).clamp(138., 183.);
        let mut edges = Vec::new();
        let mut cards = Vec::new();
        for (i, node) in visible.iter().enumerate() {
            let left = visible.len() > 1 && i % 2 == 0;
            let rows = if left {
                visible.len().div_ceil(2)
            } else {
                (visible.len() / 2).max(1)
            };
            let x = if left { 18. } else { width - 18. - card_w };
            let y = hub_y + (i as f32 / 2.).floor() * if rows == 2 { 132. } else { 96. }
                - match rows {
                    2 => 66.,
                    3 => 96.,
                    _ => 0.,
                };
            let state = self.monitor.status(node);
            let (label, color) = state_label(state, lang, self.monitor.refreshing(), cx);
            let active = node.id == selected.id;
            let connected = matches!(state, Reachability::Online | Reachability::Paused);
            edges.push(Edge {
                x: if left { x + card_w + 3. } else { x - 3. },
                y,
                color: if !connected {
                    color.opacity(0.55)
                } else if active {
                    t.link
                } else {
                    color.opacity(0.65)
                },
                connected,
                selected: active,
            });
            let link = self
                .monitor
                .get(&node.id)
                .and_then(|record| record.latest.as_ref())
                .and_then(|r| r.link);
            let detail = if state == Reachability::Online && link.is_some() {
                latency(link)
            } else {
                label.into()
            };
            let id = node.id.clone();
            let card = Button::new(("map-node", start + i))
                .ghost()
                .w(px(card_w))
                .h(px(CARD_HEIGHT))
                .px(px(10.))
                .rounded(px(11.))
                .border_1()
                .bg(if active {
                    t.sidebar_accent
                } else {
                    t.background
                })
                .border_color(if active { t.link } else { t.input })
                .tooltip(format!("{} · {label}", node.name))
                .accessibility_label(format!("{} · {label} · {detail}", node.name))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(9.))
                        .child(device_icon(node.os, cx))
                        .child(
                            v_flex()
                                .gap(px(3.))
                                .flex_1()
                                .min_w_0()
                                .child(title(node.name.clone(), 13., cx).truncate())
                                .child(status(detail, color)),
                        ),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_node(id.clone());
                    cx.notify();
                }));
            cards.push(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y - CARD_HEIGHT / 2.))
                    .child(card),
            );
        }
        let arrow = |next: bool| {
            let target = if next {
                page + 1
            } else {
                page.saturating_sub(1)
            };
            let id = nodes.get(target * PER_PAGE).map(|node| node.id.clone());
            let (key, glyph, label) = if next {
                (
                    "next-topology",
                    IconName::ChevronRight,
                    lang.t("下一组节点", "Next nodes"),
                )
            } else {
                (
                    "previous-topology",
                    IconName::ChevronLeft,
                    lang.t("上一组节点", "Previous nodes"),
                )
            };
            icon_button(key, glyph, label)
                .small()
                .disabled(id.is_none() || target == page)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(id) = &id {
                        this.select_node(id.clone());
                        cx.notify();
                    }
                }))
        };
        panel(cx)
            .relative()
            .overflow_hidden()
            .bg(t.sidebar)
            .h(px(HEIGHT))
            .flex_1()
            .child(mesh_background(hub_x, hub_y, edges))
            .child(
                h_flex()
                    .absolute()
                    .top(px(10.))
                    .left(px(17.))
                    .right(px(11.))
                    .items_center()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap(px(7.))
                            .items_center()
                            .child(icon(IconName::Waypoints, 16., t.link))
                            .child(
                                text(lang.t("连接关系", "Connections"), 13., t.sidebar_foreground)
                                    .font_weight(FontWeight::SEMIBOLD),
                            ),
                    )
                    .when(pages > 1, |header| {
                        header.child(
                            h_flex()
                                .gap(px(3.))
                                .items_center()
                                .child(arrow(false))
                                .child(muted(format!("{} / {pages}", page + 1), cx))
                                .child(arrow(true)),
                        )
                    }),
            )
            .child(hub(hub_x, hub_y, lang, cx))
            .children(cards)
    }

    fn node_inspector(&self, node: &NodeInfo, width: f32, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        let t = cx.theme();
        let state = self.monitor.status(node);
        let record = self.monitor.get(&node.id);
        let reading = record.and_then(|record| record.latest.as_ref());
        let load = reading.and_then(|r| r.load);
        let link = reading.and_then(|r| r.link);
        let subtitle = if let Some(reading) = reading {
            format!(
                "{}  ·  {}",
                reading.info.os.label(),
                permission_name(reading.info.permission, lang)
            )
        } else {
            format!("{}  ·  {}", node.os.label(), node.arch.label())
        };
        let mut pane = panel(cx)
            .p(px(18.))
            .h(px(HEIGHT))
            .w(px(width))
            .flex_shrink_0()
            .child(
                h_flex()
                    .items_center()
                    .gap(px(10.))
                    .child(device_icon(node.os, cx))
                    .child(
                        v_flex()
                            .min_w_0()
                            .flex_1()
                            .child(title(node.name.clone(), 16., cx).truncate())
                            .child(text(subtitle, 12., t.muted_foreground).truncate()),
                    )
                    .child(
                        icon_button(
                            "view-device",
                            IconName::ArrowUpRight,
                            lang.t("在设备网络中查看", "View device"),
                        )
                        .small()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.navigate(AppMode::Controller, window, cx)
                        })),
                    ),
            )
            .child(divider(cx).my(px(13.)));
        if state != Reachability::Online {
            let (label, color) = state_label(state, lang, self.monitor.refreshing(), cx);
            let (glyph, message) = match state {
                Reachability::Paused => (
                    IconName::OctagonPause,
                    lang.t(
                        "节点已暂停，暂不提供负载数据。",
                        "The node is paused. Load data is unavailable.",
                    ),
                ),
                Reachability::Unreachable => (
                    IconName::CloudOff,
                    lang.t(
                        "未收到节点回复，请检查网络和节点服务后刷新。",
                        "Check the network and node service, then refresh.",
                    ),
                ),
                Reachability::NoAddress => (
                    IconName::RadioTower,
                    lang.t(
                        "已配对，等待主控重新发现节点地址。",
                        "Paired. Waiting for the controller to discover its address.",
                    ),
                ),
                _ if !self.can_monitor() => (
                    IconName::Pause,
                    lang.t(
                        "主控连接恢复且解除急停后可采样。",
                        "Sampling requires a connected controller and no emergency stop.",
                    ),
                ),
                _ if self.monitor.refreshing() => (
                    IconName::Activity,
                    lang.t("正在请求节点状态和负载。", "Requesting status and load."),
                ),
                _ => (
                    IconName::Gauge,
                    lang.t(
                        "点击刷新，获取此节点的实时状态。",
                        "Refresh to read this node’s status.",
                    ),
                ),
            };
            return pane.child(
                v_flex()
                    .flex_1()
                    .gap(px(12.))
                    .px(px(10.))
                    .justify_center()
                    .items_center()
                    .child(icon(glyph, 27., color))
                    .child(text(label, 15., color).font_weight(FontWeight::SEMIBOLD))
                    .child(muted(message, cx).text_center()),
            );
        }

        let (tx, rx) = traffic_colors(cx);
        let rates: Vec<_> = record
            .into_iter()
            .flat_map(|r| r.history.iter().copied())
            .collect();
        let recent = rates.last().copied();
        let cpu_value = load.and_then(cpu);
        let mem = load.and_then(memory);
        let memory_caption = match (mem, load) {
            (Some(_), Some(m)) => format!(
                "{} / {}",
                bytes(m.used_memory_bytes as f64),
                bytes(m.total_memory_bytes as f64)
            ),
            _ => EMPTY.into(),
        };
        if let Some(load) = load {
            pane = pane.child(
                v_flex()
                    .gap(px(10.))
                    .child(gauge(
                        "CPU",
                        cpu_value,
                        if cpu_value.is_some() {
                            percent(cpu_value)
                        } else {
                            lang.t("等待下一次采样", "Next sample").into()
                        },
                        cx,
                    ))
                    .child(gauge(lang.t("内存", "Memory"), mem, memory_caption, cx))
                    .child(
                        h_flex()
                            .justify_between()
                            .child(text(
                                lang.t("系统运行时长", "System uptime"),
                                12.,
                                t.muted_foreground,
                            ))
                            .child(text(
                                uptime(load.uptime_secs, lang),
                                12.,
                                t.sidebar_foreground,
                            )),
                    ),
            );
        } else {
            pane = pane.child(v_flex().h(px(100.)).justify_center().child(notice(
                lang.t(
                    "节点未上报负载，请确认两端已更新。",
                    "Load unavailable. Check that both ends are up to date.",
                ),
                t.muted_foreground,
                IconName::Info,
            )));
        }
        let speed_block = |up: bool, color: Hsla| {
            let glyph = if up {
                IconName::ArrowUp
            } else {
                IconName::ArrowDown
            };
            let value = recent.map(|r| if up { r.tx } else { r.rx });
            let total = link.map(|s| if up { s.tx_bytes } else { s.rx_bytes });
            let caption = if up {
                lang.t("已发", "Sent")
            } else {
                lang.t("已收", "Received")
            };
            v_flex()
                .flex_1()
                .gap(px(3.))
                .child(
                    h_flex()
                        .gap(px(4.))
                        .items_center()
                        .child(icon(glyph, 14., color))
                        .child(text(speed(value), 13., color).font_weight(FontWeight::SEMIBOLD)),
                )
                .child(text(
                    format!(
                        "{caption} {}",
                        total.map_or_else(|| EMPTY.into(), |v| bytes(v as f64))
                    ),
                    12.,
                    t.muted_foreground,
                ))
        };
        let span = rates
            .first()
            .zip(recent)
            .map(|(first, last)| (last.elapsed_ms - first.elapsed_ms) / 1000);
        let fallback = if link.is_none() {
            lang.t(
                "当前主控未提供连接统计",
                "Connection statistics unavailable",
            )
        } else {
            lang.t("连续采样后显示趋势", "Collecting samples for the chart")
        };
        pane.child(divider(cx).my(px(11.)))
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(text(
                        lang.t("连接流量", "Connection traffic"),
                        13.,
                        t.sidebar_foreground,
                    ))
                    .when_some(span.filter(|s| *s > 0), |row, seconds| {
                        row.child(text(
                            match lang {
                                Language::Chinese => format!("近 {seconds} 秒"),
                                Language::English => format!("Last {seconds}s"),
                            },
                            12.,
                            t.muted_foreground,
                        ))
                    }),
            )
            .child(traffic_chart(rates, fallback, cx).my(px(6.)))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(speed_block(true, tx))
                    .child(speed_block(false, rx)),
            )
    }

    fn metrics_table(&self, selected: &NodeInfo, width: f32, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        let t = cx.theme();
        let (tx, rx) = traffic_colors(cx);
        let narrow = width < 760.;
        let column = |size: f32| div().w(px(size)).flex_shrink_0().text_right();
        let delay = if narrow { 68. } else { 85. };
        let load = if narrow { 53. } else { 74. };
        let speed_width = if narrow { 93. } else { 115. };
        let state_width = if narrow { 89. } else { 105. };
        let row = || {
            h_flex()
                .items_center()
                .w_full()
                .px(px(if narrow { 12. } else { 18. }))
        };
        let heading = |label| text(label, 12., t.muted_foreground).font_weight(FontWeight::MEDIUM);
        let name = || div().flex_1().min_w_0().pr(px(12.));
        let state = || div().w(px(state_width)).flex_shrink_0();
        let header = row()
            .h(px(37.))
            .bg(t.sidebar)
            .child(name().child(heading(lang.t("节点", "Node"))))
            .child(state().child(heading(lang.t("状态", "Status"))))
            .child(column(delay).child(heading(lang.t("延迟", "RTT"))))
            .child(column(load).child(heading("CPU")))
            .child(column(load).child(heading(lang.t("内存", "RAM"))))
            .child(column(speed_width).child(heading(lang.t("↑ 发送", "↑ Send"))))
            .child(column(speed_width).child(heading(lang.t("↓ 接收", "↓ Receive"))));
        let mut table = panel(cx).overflow_hidden().child(header);
        for (i, node) in self.snapshot.controller.paired.iter().enumerate() {
            let active = node.id == selected.id;
            let record = self.monitor.get(&node.id);
            let reading = record.and_then(|r| r.latest.as_ref());
            let link = reading.and_then(|r| r.link);
            let usage = reading.and_then(|r| r.load);
            let rate = record.and_then(|r| r.history.back());
            let (label, color) = state_label(
                self.monitor.status(node),
                lang,
                self.monitor.refreshing(),
                cx,
            );
            let numeric = |value, color| text(value, 12., color).whitespace_nowrap();
            let id = node.id.clone();
            let data = row()
                .child(
                    name().child(
                        text(
                            node.name.clone(),
                            13.,
                            if active { t.link } else { t.foreground },
                        )
                        .truncate()
                        .font_weight(FontWeight::MEDIUM),
                    ),
                )
                .child(state().child(status(label, color)))
                .child(column(delay).child(numeric(latency(link), t.sidebar_foreground)))
                .child(column(load).child(numeric(percent(usage.and_then(cpu)), t.foreground)))
                .child(column(load).child(numeric(percent(usage.and_then(memory)), t.foreground)))
                .child(column(speed_width).child(numeric(
                    speed(rate.map(|r| r.tx)),
                    if rate.is_some() {
                        tx
                    } else {
                        t.muted_foreground
                    },
                )))
                .child(column(speed_width).child(numeric(
                    speed(rate.map(|r| r.rx)),
                    if rate.is_some() {
                        rx
                    } else {
                        t.muted_foreground
                    },
                )));
            table = table.child(divider(cx)).child(
                Button::new(("node-row", i))
                    .tooltip(format!("{} · {}", node.name, node.id))
                    .ghost()
                    .px_0()
                    .w_full()
                    .h(px(43.))
                    .rounded_none()
                    .when(active, |b| b.bg(t.primary.opacity(0.065)))
                    .accessibility_label(format!(
                        "{} · {label} · {}",
                        node.name,
                        lang.t("查看指标", "View metrics")
                    ))
                    .child(data)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_node(id.clone());
                        this.page_scroll.set_offset(Point::default());
                        cx.notify();
                    })),
            );
        }
        table
    }

    pub fn render_topology_view(&self, width: f32, cx: &Context<Self>) -> Div {
        let lang = self.lang;
        let Some(selected) = self.selected_node() else {
            let art_width = (width * 0.48).min(445.);
            let message = if self.snapshot.controller.connected {
                lang.t(
                    "配对后即可查看主控与各节点之间的连接、流量和系统负载。",
                    "Pair a device to see its connection, traffic and system load.",
                )
            } else {
                lang.t(
                    "连接主控后即可读取配对设备。",
                    "Connect the controller to load paired devices.",
                )
            };
            let empty = v_flex()
                .items_start()
                .p(px(28.))
                .gap(px(14.))
                .child(title(lang.t("暂无节点", "No nodes yet"), 20., cx))
                .child(muted(message, cx))
                .child(
                    Button::new("manage-devices")
                        .primary()
                        .icon(IconName::Network)
                        .label(lang.t("前往设备网络", "Open devices"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.navigate(AppMode::Controller, window, cx)
                        })),
                );
            return illustrated_panel(empty, art_width, cx).min_h(px(228.));
        };
        let stacked = width < 815.;
        let inspector_width = if stacked {
            width
        } else {
            (width * 0.345).clamp(290., 340.)
        };
        let map_width = if stacked {
            width
        } else {
            width - inspector_width - GAP
        };
        let map = self
            .topology_map(map_width, selected, cx)
            .w(px(map_width))
            .flex_none();
        let inspector = self.node_inspector(selected, inspector_width, cx);
        v_flex().gap(px(GAP))
            .child(self.topology_toolbar(cx))
            .child(if stacked { v_flex() } else { h_flex() }.gap(px(GAP)).child(map).child(inspector))
            .child(self.metrics_table(selected, width, cx))
            .child(text(lang.t(
                "收发量仅统计当前 DeskMesh 连接。延迟为 QUIC 往返时间，短横线表示暂无样本。",
                "Traffic covers the current DeskMesh connection. RTT is the QUIC round trip. A dash means no sample.",
            ), 12., cx.theme().muted_foreground))
    }
}

#[cfg(test)]
mod tests {
    use super::{EMPTY, NodeLoad, cpu, memory, percent, speed};

    #[test]
    fn missing_values_are_distinct_from_zero() {
        assert_eq!(speed(None), EMPTY);
        assert_eq!(speed(Some(0.)), "0 B/s");
        assert_eq!(speed(Some(1536.)), "1.5 KiB/s");
        assert_eq!(percent(Some(0.)), "0%");
        let sample = NodeLoad {
            cpu_tenths_percent: Some(1001),
            used_memory_bytes: 1,
            total_memory_bytes: 0,
            uptime_secs: 0,
        };
        assert!(cpu(sample).is_none() && memory(sample).is_none());
    }
}
