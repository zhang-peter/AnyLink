mod devices;
mod firmware;

use anylink::{APP_NAME, APP_VERSION, backend};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::AnyLinkApp;
use super::progress::Feedback;

fn content_row() -> Div {
    h_flex().w_full().max_w(px(1320.)).mx_auto().px_5()
}

pub(super) fn panel(cx: &App) -> Div {
    v_flex()
        .rounded(px(12.))
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().background)
        .overflow_hidden()
}

pub(super) fn heading(icon: IconName, label: &'static str, cx: &App) -> Div {
    h_flex()
        .items_center()
        .gap_2()
        .flex_shrink_0()
        .child(
            Icon::new(icon)
                .with_size(px(18.))
                .text_color(cx.theme().primary),
        )
        .child(
            div()
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        )
}

pub(super) fn status_icon(icon: IconName, color: Hsla) -> Div {
    h_flex()
        .size(px(44.))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(color.opacity(0.10))
        .child(Icon::new(icon).with_size(px(24.)).text_color(color))
}

fn hint(cx: &App) -> Div {
    div()
        .text_size(px(13.))
        .line_height(px(20.))
        .text_color(cx.theme().muted_foreground)
}

fn divider(cx: &App) -> Div {
    div()
        .w_full()
        .flex_shrink_0()
        .h(px(1.))
        .bg(cx.theme().border)
}

impl Render for AnyLinkApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let compact = viewport.height < px(720.);
        let sidebar = panel(cx)
            .w(px(if viewport.width < px(940.) {
                270.
            } else {
                300.
            }))
            .flex_shrink_0()
            .h_full()
            .child(
                div()
                    .id("setup-scroll")
                    .size_full()
                    .overflow_y_scrollbar()
                    .child(
                        v_flex()
                            .p(px(if compact { 16. } else { 20. }))
                            .gap(px(if compact { 12. } else { 20. }))
                            .child(self.render_device(compact, cx))
                            .child(divider(cx))
                            .child(self.render_options(compact, cx)),
                    ),
            );
        let editor = panel(cx)
            .min_h_0()
            .when(self.logs.open, |editor| editor.max_h(relative(0.69)))
            .when(!self.logs.open, |editor| editor.flex_1())
            .child(
                div()
                    .id("editor-scroll")
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(
                        v_flex()
                            .p(px(if compact { 16. } else { 20. }))
                            .gap_4()
                            .when(!self.esp_usb, |editor| {
                                editor.child(self.render_target(cx)).child(divider(cx))
                            })
                            .child(self.render_firmware(cx)),
                    ),
            );
        let workspace = content_row()
            .flex_1()
            .min_h_0()
            .py(px(if compact { 12. } else { 20. }))
            .gap_4()
            .child(sidebar)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_4()
                    .child(editor)
                    .child(self.logs.render(cx)),
            );

        // Only the workspace panes scroll. The current operation must be
        // visible even with a long manifest or an expanded diagnostic report.
        v_flex()
            .id("app-page")
            .size_full()
            .overflow_hidden()
            .bg(cx.theme().secondary)
            .text_color(cx.theme().foreground)
            .child(self.render_header(compact, cx))
            .child(workspace)
            .child(
                div()
                    .flex_shrink_0()
                    .bg(cx.theme().background)
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        content_row()
                            .min_h(px(if compact { 92. } else { 100. }))
                            .py_3()
                            .items_center()
                            .child(self.render_actions(cx)),
                    ),
            )
    }
}

impl AnyLinkApp {
    fn render_header(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let locked = self.busy()
            || self.chip_connecting
            || self.choosing_file
            || self.probes_loading
            || self.esp_ports_loading;
        let modes = [
            (
                false,
                "probe-mode",
                IconName::CircuitBoard,
                "DAP-Link / ST-Link",
            ),
            (true, "esp-usb-mode", IconName::Usb, "ESP32 USB"),
        ];
        let switcher = h_flex()
            .items_center()
            .p_1()
            .gap_1()
            .rounded(px(10.))
            .bg(cx.theme().secondary)
            .children(modes.into_iter().map(|(esp, id, icon, label)| {
                let active = esp == self.esp_usb;
                div()
                    .rounded(px(7.))
                    .when(active, |tab| tab.bg(cx.theme().background).shadow_sm())
                    .child(
                        Button::new(id)
                            .ghost()
                            .icon(icon)
                            .label(label)
                            .h(px(32.))
                            .px_4()
                            .text_sm()
                            .text_color(if active {
                                cx.theme().primary
                            } else {
                                cx.theme().secondary_foreground
                            })
                            .when(active, |tab| tab.font_weight(FontWeight::SEMIBOLD))
                            .disabled(locked && !active)
                            .on_click(cx.listener(move |this, _, _, cx| this.switch_mode(esp, cx))),
                    )
            }));

        div()
            .flex_shrink_0()
            .bg(cx.theme().background)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                content_row()
                    .h(px(if compact { 64. } else { 70. }))
                    .items_center()
                    .gap_3()
                    .child(img(crate::LOGO_PATH).id("anylink-logo").size(px(38.)))
                    .child(
                        div()
                            .text_size(px(23.))
                            .font_weight(FontWeight::BOLD)
                            .child(APP_NAME),
                    )
                    .child(hint(cx).child(format!("v{APP_VERSION}")))
                    .when(self.dry_run, |row| {
                        row.child(
                            div()
                                .rounded_md()
                                .px_2()
                                .py_1()
                                .bg(cx.theme().warning.opacity(0.10))
                                .text_color(cx.theme().warning)
                                .text_size(px(13.))
                                .child("DRY RUN · 不写入"),
                        )
                    })
                    .child(div().flex_1())
                    .child(switcher),
            )
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(activity) = &self.activity {
            return activity.clone().into_any_element();
        }
        if self.confirm_chip_erase {
            return self.render_erase_confirmation(cx).into_any_element();
        }
        let ready = self.can_download(cx);
        let (icon, color, title, detail) = match &self.result {
            Some(Feedback::Completed(done)) => (
                IconName::CircleCheck,
                cx.theme().success,
                done.title,
                done.detail.clone(),
            ),
            Some(Feedback::Failed { title, detail }) => {
                (IconName::CircleX, cx.theme().danger, *title, detail.clone())
            }
            None => {
                let (title, detail) = self.idle_summary(cx);
                if ready {
                    (IconName::ShieldCheck, cx.theme().primary, title, detail)
                } else {
                    (IconName::Info, cx.theme().muted_foreground, title, detail)
                }
            }
        };
        let button_label = match (self.esp_usb, self.dry_run) {
            (true, true) => "离线检查",
            (false, true) => "检查布局",
            (true, false) => "开始烧写",
            (false, false) => "一键下载",
        };
        h_flex()
            .w_full()
            .items_center()
            .gap_3()
            .child(status_icon(icon, color))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(self.result.is_some(), |title| title.text_color(color))
                            .child(title),
                    )
                    .child(
                        hint(cx)
                            .id("action-detail")
                            .max_h(px(84.))
                            .overflow_y_scrollbar()
                            .child(detail),
                    ),
            )
            .when(!self.esp_usb, |row| {
                row.child(
                    Button::new("erase-chip-only")
                        .danger()
                        .outline()
                        .h(px(42.))
                        .icon(IconName::TriangleAlert)
                        .label("仅整片擦除")
                        .disabled(!self.can_erase_chip(cx))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_chip_erase = true;
                            cx.notify();
                        })),
                )
            })
            .child(
                Button::new("download")
                    .primary()
                    .large()
                    .w(px(154.))
                    .h(px(44.))
                    .icon(if self.dry_run {
                        IconName::ShieldCheck
                    } else {
                        IconName::Play
                    })
                    .label(button_label)
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, window, cx| this.start_flash(window, cx))),
            )
            .into_any_element()
    }

    fn idle_summary(&self, cx: &Context<Self>) -> (&'static str, String) {
        if self.choosing_file {
            return ("正在选择固件", "请在文件窗口中选择要载入的文件。".into());
        }
        if self.esp_usb {
            if self.esp_ports_loading {
                return ("正在查找下载口", "正在检测 USB 串口和下载模式。".into());
            }
            let port = self.selected_esp_port(cx);
            if !self.dry_run && port.is_none_or(|port| port.is_runtime_only()) {
                return (
                    "等待选择下载口",
                    "请让开发板进入下载模式，刷新后选择对应的 USB 串口。".into(),
                );
            }
            if self.esp_images.is_empty() {
                return (
                    "等待选择固件",
                    "请选择 BIN、ELF 或 ESP-IDF 烧写清单。".into(),
                );
            }
            if !self.esp_image_inputs_ready(cx) {
                return (
                    "请检查镜像列表",
                    "确认文件可用，地址互不重复且按 4 KiB 对齐。".into(),
                );
            }
            let size = self
                .esp_images
                .iter()
                .filter_map(|row| backend::esp::validate_image_path(&row.path).ok())
                .sum();
            let summary = format!(
                "{} 个镜像  ·  {}",
                self.esp_images.len(),
                backend::format_bytes(size)
            );
            if let Some(port) = port {
                let title = if port.state == backend::esp::EspPortState::DownloadReady {
                    "准备就绪"
                } else {
                    "请确认设备已进入下载模式"
                };
                return (title, format!("{}  ·  {summary}", port.port_name));
            }
            return ("可进行离线检查", summary);
        }
        if self.selected_probe.is_none() {
            return (
                "等待连接调试器",
                "请连接 DAP-Link 或 ST-Link，然后刷新设备。".into(),
            );
        }
        if self.chip_connecting {
            return ("正在读取芯片", "本次连接只读取芯片信息。".into());
        }
        let target = self.target_value(cx);
        if target.is_empty() {
            return ("等待选择目标芯片", "可输入芯片型号快速搜索。".into());
        }
        if !self.hex_is_ready() {
            return ("等待选择 HEX 文件", format!("目标芯片  ·  {target}"));
        }
        ("准备就绪", format!("{target}  ·  Intel HEX"))
    }

    fn render_erase_confirmation(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .items_center()
            .gap_3()
            .child(
                Icon::new(IconName::TriangleAlert)
                    .large()
                    .text_color(cx.theme().danger),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(cx.theme().danger)
                            .child(format!("确认清空 {} 的全部 Flash？", self.target_value(cx))),
                    )
                    .child(hint(cx).child("此操作无法撤销，擦除后不会下载固件。")),
            )
            .child(
                Button::new("cancel-erase-chip")
                    .label("取消")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_chip_erase = false;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("confirm-erase-chip")
                    .danger()
                    .label("确认整片擦除")
                    .disabled(!self.can_erase_chip(cx))
                    .on_click(cx.listener(|this, _, _, cx| this.start_chip_erase(cx))),
            )
    }
}
