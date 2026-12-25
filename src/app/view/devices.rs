use anylink::backend::{ChipInfo, esp::EspPortState};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    select::Select,
    switch::Switch,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{AnyLinkApp, heading, hint};

fn status(label: impl Into<SharedString>, color: Hsla) -> Div {
    h_flex()
        .items_center()
        .gap_2()
        .text_size(px(13.))
        .text_color(color)
        .child(div().flex_shrink_0().size(px(7.)).rounded_full().bg(color))
        .child(label.into())
}

fn property(label: &'static str, value: String, cx: &App) -> Div {
    h_flex()
        .items_start()
        .gap_3()
        .child(hint(cx).w(px(66.)).flex_shrink_0().child(label))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(13.))
                .text_right()
                .child(value),
        )
}

impl AnyLinkApp {
    pub(super) fn render_device(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let (icon, title, loading) = if self.esp_usb {
            (IconName::Usb, "设备连接", self.esp_ports_loading)
        } else {
            (IconName::Cable, "调试器", self.probes_loading)
        };
        v_flex()
            .gap(px(if compact { 12. } else { 16. }))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(heading(icon, title, cx))
                    .when(!(self.esp_usb && self.dry_run), |row| {
                        row.child(
                            Button::new("refresh-devices")
                                .small()
                                .ghost()
                                .icon(IconName::RefreshCw)
                                .label("刷新")
                                .accessibility_label("刷新设备")
                                .loading(loading)
                                .disabled(self.busy() || self.chip_connecting || loading)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.result = None;
                                    if this.esp_usb {
                                        this.refresh_esp_ports(cx);
                                    } else {
                                        this.refresh_probes(cx);
                                    }
                                })),
                        )
                    }),
            )
            .when(self.esp_usb, |column| {
                column.child(self.render_ports(compact, cx))
            })
            .when(!self.esp_usb, |column| column.child(self.render_probes(cx)))
    }

    fn render_ports(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        if self.dry_run {
            return v_flex()
                .gap_2()
                .child(status("离线检查", theme.warning))
                .child(
                    hint(cx)
                        .child("无需连接开发板。只检查固件和地址，不打开串口、不擦写、不复位。"),
                );
        }
        let port = self.selected_esp_port(cx);
        let fields = v_flex().gap(px(if compact { 8. } else { 12. })).child(
            Select::new(&self.esp_port_select)
                .accessibility_label("USB 下载口")
                .placeholder("选择 USB 下载口")
                .search_placeholder("搜索串口")
                .cleanable(true)
                .disabled(self.busy() || self.esp_ports_loading)
                .w_full(),
        );
        if self.esp_ports_loading {
            return fields.child(status("正在扫描 USB 串口…", theme.muted_foreground));
        }
        let Some(port) = port else {
            return fields
                .child(hint(cx).child(self.esp_port_message.clone()))
                .child(
                    hint(cx)
                        .rounded_md()
                        .p_3()
                        .bg(theme.muted)
                        .child("按住 BOOT，点按 EN / RESET，松开 BOOT 后刷新。"),
                );
        };
        let (label, color) = match &port.state {
            EspPortState::DownloadReady if port.is_s31_usb_otg() => {
                ("ESP32-S31  ·  下载握手通过", theme.success)
            }
            EspPortState::DownloadReady => ("下载握手通过", theme.success),
            EspPortState::NotInDownloadMode => ("未响应下载握手", theme.warning),
            EspPortState::RuntimeOnly => ("运行态接口，无法烧写", theme.danger),
            EspPortState::NotProbed => ("请手动确认下载模式", theme.muted_foreground),
            EspPortState::Unavailable(_) => ("端口或握手不可用", theme.danger),
        };
        let serial = port
            .key
            .serial_number
            .as_ref()
            .filter(|sn| !sn.trim().is_empty());
        fields
            .child(status(label, color))
            .child(
                v_flex()
                    .gap(px(if compact { 4. } else { 8. }))
                    .child(property(
                        "USB ID",
                        format!("{:04X}:{:04X}", port.key.vid, port.key.pid),
                        cx,
                    ))
                    .when_some(serial, |column, serial| {
                        column.child(property("序列号", serial.clone(), cx))
                    })
                    .child(property("波特率", "115200".into(), cx)),
            )
            .when(port.state != EspPortState::DownloadReady, |column| {
                let message = match &port.state {
                    EspPortState::Unavailable(reason) => reason.clone(),
                    EspPortState::NotProbed => {
                        "USB 转串口桥不会自动探测，请先让开发板进入下载模式。".into()
                    }
                    _ => "按住 BOOT，点按 EN / RESET，松开 BOOT 后刷新。".into(),
                };
                column.child(hint(cx).child(message))
            })
    }

    fn render_probes(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let locked = self.busy() || self.chip_connecting || self.probes_loading;
        v_flex()
            .gap_2()
            .when(self.probes_loading || self.probes.is_empty(), |column| {
                column.child(hint(cx).child(self.probe_message.clone()))
            })
            .children(self.probes.iter().enumerate().map(|(index, probe)| {
                let key = probe.key.clone();
                let selected = self.selected_probe.as_ref() == Some(&key);
                v_flex()
                    .id(("probe", index))
                    .p_3()
                    .gap_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(if selected {
                        theme.primary
                    } else {
                        theme.border
                    })
                    .bg(if selected { theme.accent } else { theme.muted })
                    .when(!locked, |item| {
                        item.cursor_pointer().on_click(
                            cx.listener(move |this, _, _, cx| this.choose_probe(key.clone(), cx)),
                        )
                    })
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(probe.name.clone()),
                            )
                            .when(selected, |row| {
                                row.child(
                                    Icon::new(IconName::Check).small().text_color(theme.primary),
                                )
                            }),
                    )
                    .child(hint(cx).child(probe.detail()))
            }))
    }

    pub(super) fn render_options(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let fixed_md5 = self.esp_usb
            && !self.dry_run
            && self
                .selected_esp_port(cx)
                .is_some_and(|port| port.is_s31_usb_otg());
        let reset = if self.esp_usb {
            self.esp_reset_after_flash
        } else {
            self.reset_after_flash
        };
        let verify_label = if self.esp_usb {
            "烧写后校验"
        } else {
            "下载后回读校验"
        };
        let reset_label = if self.esp_usb {
            "烧写后复位运行"
        } else {
            "下载后复位运行"
        };
        let erase_label = "烧写前整片擦除";
        let option =
            |title: &'static str, subtitle: &'static str, control: Switch, danger: bool| {
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                            .child(
                                hint(cx)
                                    .when(danger, |hint| hint.text_color(theme.danger))
                                    .child(subtitle),
                            ),
                    )
                    .child(control.accessibility_label(title))
            };
        v_flex()
            .gap(px(if compact { 12. } else { 20. }))
            .child(heading(IconName::SlidersHorizontal, "写入选项", cx))
            .child(option(
                verify_label,
                if fixed_md5 {
                    "S31 USB-OTG 强制校验 MD5"
                } else if self.esp_usb {
                    "比对芯片与镜像的 MD5"
                } else {
                    "比对 Flash 与固件内容"
                },
                Switch::new("verify")
                    .checked(fixed_md5 || self.verify)
                    .disabled(self.busy() || fixed_md5)
                    .on_change(cx.listener(|this, checked, _, cx| {
                        this.verify = *checked;
                        this.option_changed(cx);
                    })),
                false,
            ))
            .child(option(
                reset_label,
                if reset && fixed_md5 {
                    "复位后 USB 端口可能变化"
                } else if reset {
                    "成功后自动复位"
                } else if self.esp_usb {
                    "启动应用需手动复位"
                } else {
                    "完成后保持暂停"
                },
                Switch::new("reset-after-flash")
                    .checked(reset)
                    .disabled(self.busy())
                    .on_change(cx.listener(|this, checked, _, cx| {
                        if this.esp_usb {
                            this.esp_reset_after_flash = *checked;
                        } else {
                            this.reset_after_flash = *checked;
                        }
                        this.option_changed(cx);
                    })),
                false,
            ))
            .child(option(
                erase_label,
                if self.chip_erase {
                    "将清空全部 Flash，无法撤销"
                } else {
                    "仅擦除固件覆盖的扇区"
                },
                Switch::new("chip-erase")
                    .color(theme.danger)
                    .checked(self.chip_erase)
                    .disabled(self.busy())
                    .on_change(cx.listener(|this, checked, _, cx| {
                        this.chip_erase = *checked;
                        this.option_changed(cx);
                    })),
                self.chip_erase,
            ))
    }

    fn option_changed(&mut self, cx: &mut Context<Self>) {
        self.result = None;
        self.confirm_chip_erase = false;
        self.persist_current_settings(cx);
        cx.notify();
    }

    pub(super) fn render_target(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let connected = self.chip_info.is_some();
        let locked = self.busy() || self.chip_connecting;
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(heading(IconName::Cpu, "目标芯片", cx))
                    .child(hint(cx).child(if self.target_catalog_loading {
                        "正在加载芯片库…".to_string()
                    } else {
                        format!("{} 个型号", self.target_catalog.len())
                    }))
                    .child(div().flex_1())
                    .when(connected, |row| {
                        row.child(status("已连接", cx.theme().success))
                    })
                    .when(connected || self.chip_error.is_some(), |row| {
                        row.child(
                            Button::new("disconnect-chip")
                                .small()
                                .ghost()
                                .label("断开")
                                .disabled(locked)
                                .on_click(cx.listener(|this, _, _, cx| this.disconnect_chip(cx))),
                        )
                    }),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div().flex_1().min_w_0().child(
                            Select::new(&self.target_select)
                                .accessibility_label("目标芯片")
                                .placeholder("搜索目标芯片")
                                .search_placeholder("输入型号，例如 STM32H743ZI")
                                .highlight_matches(true)
                                .cleanable(true)
                                .disabled(locked)
                                .menu_max_h(px(340.))
                                .w_full(),
                        ),
                    )
                    .child(
                        Button::new("connect-chip")
                            .outline()
                            .icon(IconName::Cable)
                            .label(if connected {
                                "重新读取"
                            } else {
                                "连接芯片"
                            })
                            .tooltip("读取芯片信息，不擦写 Flash")
                            .loading(self.chip_connecting)
                            .disabled(!self.can_connect_chip(cx))
                            .on_click(cx.listener(|this, _, _, cx| this.connect_chip(cx))),
                    ),
            )
            .when_some(self.chip_error.as_ref(), |column, error| {
                column.child(hint(cx).text_color(cx.theme().danger).child(error.clone()))
            })
            .when_some(self.chip_info.as_ref(), |column, info| {
                column.child(chip_details(info, cx))
            })
    }
}

fn chip_details(info: &ChipInfo, cx: &App) -> Div {
    let mut values = vec![("芯片型号", info.target.clone())];
    if let Some(id) = info.device_id {
        let id = match info.revision_id {
            Some(revision) => format!("{id:#06X} · Revision {revision:#06X}"),
            None => format!("{id:#06X}"),
        };
        values.push(("设备 ID", id));
    }
    if let Some(uid) = &info.unique_id {
        values.push(("唯一 ID", uid.clone()));
    }
    let probe = match &info.probe_serial {
        Some(serial) => format!("{} · {serial}", info.probe_name),
        None => info.probe_name.clone(),
    };
    values.extend([
        ("内核", info.core_summary()),
        ("架构", info.architecture.clone()),
        ("Flash", info.flash_summary()),
        ("RAM", info.ram_summary()),
        ("调试器", probe),
    ]);
    if let Some(v) = info.voltage {
        values.push(("目标电压", format!("{v:.2} V")));
    }
    values.push(("读取耗时", format!("{} ms", info.elapsed.as_millis())));
    v_flex()
        .p_3()
        .gap_2()
        .bg(cx.theme().muted)
        .rounded_lg()
        .children(
            values
                .into_iter()
                .map(|(label, value)| property(label, value, cx)),
        )
}
