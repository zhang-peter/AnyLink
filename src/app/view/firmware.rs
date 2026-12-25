use std::path::Path;

use anylink::backend::{self, esp};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Input,
    select::Select,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{AnyLinkApp, heading, hint};
use crate::app::EspImageRow;

impl AnyLinkApp {
    pub(super) fn render_firmware(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let locked = self.busy() || self.choosing_file;
        let title = if self.esp_usb {
            "固件镜像"
        } else {
            "Intel HEX 固件"
        };
        let multiple = self.esp_usb && self.esp_images.len() > 1;
        let header = h_flex()
            .items_center()
            .gap_2()
            .child(heading(IconName::Files, title, cx))
            .when(multiple, |row| {
                row.child(hint(cx).child(format!("{} 个", self.esp_images.len())))
            })
            .child(div().flex_1())
            .when(multiple, |row| {
                row.child(
                    Button::new("clear-esp-images")
                        .ghost()
                        .small()
                        .label("清空")
                        .disabled(locked)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.replace_esp_image_rows(window, cx, None, Vec::new());
                            this.result = None;
                            cx.notify();
                        })),
                )
            })
            .when(self.esp_usb, |row| {
                row.child(
                    Button::new("add-esp-bins")
                        .ghost()
                        .small()
                        .icon(IconName::Plus)
                        .label("添加 BIN")
                        .tooltip("追加一个或多个 BIN 镜像")
                        .disabled(locked)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.choose_esp_additional_files(window, cx)
                        })),
                )
            })
            .child(
                Button::new("browse-firmware")
                    .outline()
                    .small()
                    .h(px(31.))
                    .px_3()
                    .icon(IconName::FolderOpen)
                    .label(if self.choosing_file {
                        "选择中…"
                    } else {
                        "选择固件"
                    })
                    .tooltip(if self.esp_usb {
                        "使用 BIN、ELF 或 flasher_args.json 替换当前列表"
                    } else {
                        "选择 Intel HEX 固件"
                    })
                    .loading(self.choosing_file)
                    .disabled(locked)
                    .on_click(cx.listener(|this, _, window, cx| this.choose_hex_file(window, cx))),
            );
        let column = v_flex()
            .gap(px(if multiple { 12. } else { 16. }))
            .child(header);
        if !self.esp_usb {
            return column.child(match &self.hex_path {
                Some(path) => file_row(0, path, None, backend::validate_hex_path(path), false, cx)
                    .into_any_element(),
                None => self.empty_file(cx).into_any_element(),
            });
        }
        if self.esp_images.is_empty() {
            return column.child(self.empty_file(cx));
        }

        let single_manual = !multiple && self.esp_manifest_path.is_none();
        column
            .when_some(self.esp_manifest_path.as_deref(), |column, path| {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("flasher_args.json");
                column.child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(IconName::LockKeyhole)
                                .small()
                                .text_color(cx.theme().muted_foreground),
                        )
                        .child(
                            hint(cx)
                                .flex_1()
                                .min_w_0()
                                .child(format!("{name}  ·  清单地址只读，烧写前自动复核")),
                        )
                        .child(
                            Button::new("reload-esp-manifest")
                                .small()
                                .ghost()
                                .icon(IconName::RefreshCw)
                                .label("重新载入")
                                .disabled(locked)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.reload_esp_manifest(window, cx)
                                })),
                        ),
                )
            })
            .child(
                v_flex()
                    .gap(px(6.))
                    .children(self.esp_images.iter().map(|row| {
                        let id = row.id;
                        file_row(
                            id,
                            &row.path,
                            row.label.as_deref(),
                            esp::validate_image_path(&row.path),
                            multiple,
                            cx,
                        )
                        .when(!single_manual, |line| {
                            line.child(
                                v_flex()
                                    .w(px(if row.from_manifest { 96. } else { 138. }))
                                    .flex_shrink_0()
                                    .when(!row.from_manifest, |field| field.gap_1())
                                    .child(hint(cx).child(if row.from_manifest {
                                        "清单地址"
                                    } else {
                                        "烧写地址"
                                    }))
                                    .child(self.address_field(row, cx)),
                            )
                        })
                        .child(
                            Button::new(SharedString::from(format!("remove-esp-image-{id}")))
                                .small()
                                .ghost()
                                .icon(IconName::Close)
                                .accessibility_label("移除该镜像")
                                .tooltip("移除该镜像")
                                .disabled(locked)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.remove_esp_image_row(id, cx)
                                })),
                        )
                    })),
            )
            .when(single_manual, |column| {
                column.child(self.render_address(&self.esp_images[0], cx))
            })
            .when(self.esp_images.iter().any(EspImageRow::is_elf), |column| {
                column.child(self.render_elf_options(cx))
            })
    }

    fn empty_file(&self, cx: &Context<Self>) -> impl IntoElement {
        v_flex()
            .id("select-file-area")
            .items_center()
            .justify_center()
            .gap_2()
            .py_5()
            .rounded_lg()
            .bg(cx.theme().muted)
            .when(!self.busy() && !self.choosing_file, |area| {
                area.cursor_pointer()
                    .hover(|style| style.bg(cx.theme().accent))
                    .on_click(cx.listener(|this, _, window, cx| this.choose_hex_file(window, cx)))
            })
            .child(
                Icon::new(IconName::FolderOpen)
                    .with_size(px(26.))
                    .text_color(cx.theme().primary),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child("点击选择固件"),
            )
            .child(hint(cx).child(if self.esp_usb {
                "支持 BIN、ELF 和 flasher_args.json"
            } else {
                "支持 Intel HEX 文件（.hex）"
            }))
    }

    fn address_field(&self, row: &EspImageRow, cx: &Context<Self>) -> Div {
        let text = row.offset.read(cx).value();
        if row.from_manifest {
            return div()
                .font_family(cx.theme().mono_font_family.clone())
                .text_sm()
                .child(text.to_string());
        }
        let error = match esp::parse_offset(&text) {
            Ok(_) => None,
            Err(_) if text.trim().is_empty() => Some("请输入烧写地址"),
            Err(error) if error.contains("对齐") => Some("地址须按 4 KiB 对齐"),
            Err(error) if error.contains("32 位") => Some("地址超出 32 位范围"),
            Err(_) => Some("地址格式无效"),
        };
        v_flex()
            .gap_1()
            .child(Input::new(&row.offset).disabled(self.busy()).w_full())
            .when_some(error, |column, error| {
                column.child(hint(cx).text_color(cx.theme().danger).child(error))
            })
    }

    fn render_address(&self, row: &EspImageRow, cx: &Context<Self>) -> Div {
        let current = esp::parse_offset(&row.offset.read(cx).value()).ok();
        let previous = self
            .config
            .esp
            .last_valid_offset
            .filter(|&offset| offset != 0 && Some(offset) != current);
        h_flex()
            .items_start()
            .gap_4()
            .child(
                v_flex()
                    .w(relative(0.38))
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(field_label("烧写地址"))
                            .child(hint(cx).child("4 KiB 对齐")),
                    )
                    .child(self.address_field(row, cx)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(field_label("地址预设"))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div().flex_1().min_w_0().child(
                                    Select::new(&self.esp_offset_preset_select)
                                        .accessibility_label("地址预设")
                                        .placeholder("选择常用地址，请核对工程配置")
                                        .search_placeholder("输入地址或用途过滤")
                                        .disabled(self.busy())
                                        .w_full(),
                                ),
                            )
                            .when_some(previous, |line, offset| {
                                line.child(
                                    Button::new("apply-last-valid-offset")
                                        .small()
                                        .outline()
                                        .label(format!("最近 {offset:#X}"))
                                        .disabled(self.busy())
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_esp_offset_preset(
                                                &format!("{offset:#X}"),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                            }),
                    ),
            )
    }

    fn render_elf_options(&self, cx: &Context<Self>) -> Div {
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .items_start()
                    .gap_4()
                    .child(
                        v_flex()
                            .w(relative(0.38))
                            .gap_2()
                            .child(field_label("ELF Flash 模式"))
                            .child(
                                Select::new(&self.esp_elf_flash_mode_select)
                                    .accessibility_label("ELF Flash 模式")
                                    .disabled(self.busy())
                                    .w_full(),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(field_label("ELF Flash 频率"))
                            .child(
                                Select::new(&self.esp_elf_flash_frequency_select)
                                    .accessibility_label("ELF Flash 频率")
                                    .disabled(self.busy())
                                    .w_full(),
                            ),
                    ),
            )
            .child(hint(cx).child(
                "请使用工程的 Flash 参数，80 MHz 需手动选择。ELF 只生成应用镜像，不补写 bootloader、分区表或 otadata。",
            ))
    }
}

fn field_label(label: &'static str) -> Div {
    div().text_sm().font_weight(FontWeight::MEDIUM).child(label)
}

fn file_row(
    id: u64,
    path: &Path,
    label: Option<&str>,
    size: Result<u64, String>,
    compact: bool,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("未命名文件");
    let full_path = path.display().to_string();
    let kind = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_uppercase();
    let accent = match kind.as_str() {
        "ELF" => rgb(0x7551BB).into(),
        "HEX" => theme.success,
        _ => theme.primary,
    };
    let (detail, tooltip) = match &size {
        Ok(_) => {
            let folder = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(|parent| parent.display().to_string())
                .unwrap_or_else(|| full_path.clone());
            let detail = match label {
                Some(role) => format!("{role}  ·  {folder}"),
                None => folder,
            };
            (detail, full_path)
        }
        Err(error) => ("文件不可用，请重新选择".into(), error.clone()),
    };
    h_flex()
        .items_center()
        .gap_3()
        .px_3()
        .py(px(if compact { 5. } else { 12. }))
        .rounded_lg()
        .bg(theme.muted)
        .child(
            h_flex()
                .flex_shrink_0()
                .size(px(if compact { 36. } else { 42. }))
                .rounded_lg()
                .justify_center()
                .items_center()
                .bg(accent.opacity(0.10))
                .text_color(accent)
                .font_family(theme.mono_font_family.clone())
                .text_sm()
                .font_weight(FontWeight::BOLD)
                .child(kind),
        )
        .child(
            v_flex()
                .id(("file", id))
                .flex_1()
                .min_w_0()
                .when(!compact, |file| file.gap_1())
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name.to_string()),
                )
                .child(
                    hint(cx)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .when(size.is_err(), |line| line.text_color(theme.danger))
                        .child(detail),
                ),
        )
        .when_some(size.ok(), |line, size| {
            line.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(13.))
                    .text_color(theme.secondary_foreground)
                    .font_weight(FontWeight::MEDIUM)
                    .child(backend::format_bytes(size)),
            )
        })
}
