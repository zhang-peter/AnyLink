use std::time::{Duration, Instant};

use anylink::backend::{FlashOperation, FlashOutcome, FlashProgressUpdate, format_bytes};
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, progress::Progress, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::view::status_icon;

pub(super) enum Job {
    Esp { port: String, images: usize },
    Probe,
    Erase,
    Check { esp: bool },
}

struct ProgressState {
    job: Job,
    image: usize,
    started: Instant,
    stage_started: Instant,
    update: FlashProgressUpdate,
}

impl ProgressState {
    fn new(job: Job, now: Instant) -> Self {
        let initial = match job {
            Job::Erase => FlashOperation::Connect,
            _ => FlashOperation::Fill,
        };
        Self {
            job,
            image: 0,
            started: now,
            stage_started: now,
            update: FlashProgressUpdate::waiting(initial),
        }
    }

    fn update(&mut self, update: FlashProgressUpdate, now: Instant) {
        if update.operation != self.update.operation {
            self.stage_started = now;
            // espflash starts each image with a new series of cumulative blocks.
            if update.operation == FlashOperation::Program && matches!(self.job, Job::Esp { .. }) {
                self.image += 1;
            }
        }
        self.update = update;
    }

    fn percent(&self) -> Option<u8> {
        if matches!(self.job, Job::Check { .. }) {
            return None;
        }
        self.update.display_percent()
    }

    fn failure_title(&self) -> &'static str {
        use FlashOperation::*;

        if matches!(self.job, Job::Check { .. }) {
            return "检查未通过";
        }
        match self.update.operation {
            Connect => "设备连接或检查失败",
            Erase => "擦除失败",
            Program => "写入失败",
            Verify if matches!(self.job, Job::Esp { .. }) => "写入或校验失败",
            Verify => "回读校验失败",
            Finalize => "未能确认写入结果",
            Reset => "固件已写入，复位失败",
            Fill => "准备固件失败",
        }
    }

    fn description(&self, stage_time: Duration) -> (&'static str, String) {
        use FlashOperation::*;

        let operation = self.update.operation;
        match &self.job {
            Job::Check { esp: true } => (
                "正在离线检查",
                "检查镜像、地址和扇区范围，不连接开发板。".into(),
            ),
            Job::Check { esp: false } => (
                "正在检查 HEX",
                "核对目标芯片和 Flash 布局，不执行擦写。".into(),
            ),
            Job::Esp { port, images } => {
                let image = if *images > 1 {
                    format!("{port}  ·  镜像 {} / {images}", self.image)
                } else {
                    port.clone()
                };
                match operation {
                    Connect => (
                        "正在连接设备",
                        format!("{port}  ·  握手并识别芯片和 Flash 容量"),
                    ),
                    Fill => ("正在准备镜像", format!("{port}  ·  处理固件数据")),
                    Erase => (
                        "正在整片擦除",
                        format!("{port}  ·  擦除整个 Flash，请保持连接。"),
                    ),
                    Program => {
                        let blocks = match self.update.total {
                            Some(_) if self.update.current == 0 => "等待芯片准备写入区域".into(),
                            Some(total) if total > 0 => {
                                format!("已传输 {} / {total} 块", self.update.current)
                            }
                            _ => "等待芯片响应".into(),
                        };
                        ("正在传输镜像", format!("{image}  ·  {blocks}"))
                    }
                    Verify => {
                        let hint = match stage_time.as_secs() {
                            0..8 => "传输完成，等待芯片写入剩余数据并返回 MD5。请保持 USB 连接。",
                            8..60 => {
                                "正在等待芯片返回 MD5。大镜像可能需要几十秒，请保持 USB 连接。"
                            }
                            _ => "仍在等待芯片返回 MD5。请保持 USB 连接，超时后会自动提示。",
                        };
                        ("正在写入并校验", format!("{image}  ·  {hint}"))
                    }
                    Finalize => (
                        "正在确认写入结果",
                        format!("{port}  ·  等待芯片结束烧写会话"),
                    ),
                    Reset => (
                        "正在复位设备",
                        format!("{port}  ·  已写入全部镜像，复位后 USB 端口可能变化。"),
                    ),
                }
            }
            Job::Probe | Job::Erase => {
                let detail = match operation {
                    Connect => "通过调试器连接目标芯片",
                    Fill => "检查固件与目标 Flash 布局",
                    Erase if matches!(self.job, Job::Erase) => "仅整片擦除，不下载固件",
                    Erase => "正在擦除目标扇区，请保持供电。",
                    Program => "正在向芯片写入固件，请保持连接。",
                    Verify => "正在比对 Flash 与固件数据，请保持连接。",
                    Finalize => "正在等待调试器确认",
                    Reset => "正在复位目标芯片并启动应用",
                };
                (operation.label(), detail.into())
            }
        }
    }
}

/// Only this view ticks while waiting for a blocking device command. The task
/// is cancelled when the completed job releases its view.
pub(super) struct Activity {
    state: ProgressState,
    _clock: Task<()>,
}

impl Activity {
    pub(super) fn new(job: Job, cx: &mut Context<Self>) -> Self {
        let state = ProgressState::new(job, Instant::now());
        let clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            state,
            _clock: clock,
        }
    }

    pub(super) fn update(&mut self, update: FlashProgressUpdate, cx: &mut Context<Self>) {
        self.state.update(update, Instant::now());
        cx.notify();
    }

    pub(super) fn failure_title(&self) -> &'static str {
        self.state.failure_title()
    }
}

fn clock(duration: Duration) -> String {
    let seconds = duration.as_secs();
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

fn timer(label: &'static str, duration: Duration, color: Hsla, cx: &App) -> Div {
    v_flex()
        .flex_shrink_0()
        .items_center()
        .w(px(94.))
        .gap_1()
        .child(
            div()
                .text_size(px(13.))
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            div()
                .text_color(color)
                .text_size(px(24.))
                .line_height(px(30.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(clock(duration)),
        )
}

impl Render for Activity {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let elapsed = now.duration_since(self.state.started);
        let stage_time = now.duration_since(self.state.stage_started);
        let (title, detail) = self.state.description(stage_time);
        let percent = self.state.percent();
        let theme = cx.theme();
        let waiting_for_md5 = matches!(self.state.job, Job::Esp { .. })
            && self.state.update.operation == FlashOperation::Verify;

        // A static, partly filled bar would suggest a specific value. When
        // Windows animations are off, the two clocks still update each second.
        let show_bar = percent.is_some() || !cx.reduce_motion();
        h_flex()
            .w_full()
            .items_center()
            .gap_3()
            .child(status_icon(
                if waiting_for_md5 {
                    IconName::ShieldCheck
                } else {
                    IconName::Activity
                },
                theme.primary,
            ))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(17.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .when_some(percent, |row, value| {
                                row.child(
                                    div()
                                        .text_color(theme.primary)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format!("{value}%")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(20.))
                            .text_color(theme.secondary_foreground)
                            .child(detail),
                    )
                    .when(show_bar, |column| {
                        column.child(
                            div().mt_1().child(
                                Progress::new("flash-progress")
                                    .accessibility_label(title)
                                    .small()
                                    .value(f32::from(percent.unwrap_or_default()))
                                    .loading(percent.is_none()),
                            ),
                        )
                    }),
            )
            .child(timer(
                if waiting_for_md5 {
                    "已等待"
                } else {
                    "本阶段"
                },
                stage_time,
                theme.primary,
                cx,
            ))
            .child(div().w(px(1.)).h(px(40.)).bg(theme.border))
            .child(timer("总用时", elapsed, theme.foreground, cx))
    }
}

pub(super) enum Feedback {
    Completed(Completion),
    Failed { title: &'static str, detail: String },
}

impl Feedback {
    pub(super) fn error(detail: String) -> Self {
        Self::Failed {
            title: "操作未完成",
            detail,
        }
    }
}

pub(super) struct Completion {
    pub title: &'static str,
    pub detail: String,
}

impl Completion {
    pub(super) fn flash(outcome: FlashOutcome, esp: bool) -> Self {
        let title = match (outcome.dry_run, esp) {
            (true, true) => "离线检查通过",
            (true, false) => "HEX 检查通过",
            (false, true) => "烧写完成",
            (false, false) => "下载完成",
        };
        let mut parts = Vec::new();
        if !outcome.dry_run || !esp {
            parts.push(if outcome.target.eq_ignore_ascii_case("esp32s31") {
                "ESP32-S31".to_string()
            } else {
                outcome.target.to_ascii_uppercase()
            });
        }
        if outcome.image_count > 1 {
            parts.push(format!("{} 个镜像", outcome.image_count));
        }
        parts.push(format_bytes(outcome.file_size));
        if outcome.dry_run {
            parts.push(
                if esp {
                    "未连接设备，未写入"
                } else {
                    "未写入"
                }
                .into(),
            );
        } else {
            if outcome.chip_erase {
                parts.push("已整片擦除".into());
            }
            parts.push(
                match (outcome.verified, esp) {
                    (true, true) => "MD5 校验通过",
                    (true, false) => "回读校验通过",
                    (false, _) => "未校验",
                }
                .into(),
            );
            parts.push(
                match (outcome.reset_after_flash, esp) {
                    (true, true) => "已发送复位",
                    (true, false) => "已复位运行",
                    (false, true) => "未复位，按 EN / RESET 运行",
                    (false, false) => "目标保持暂停",
                }
                .into(),
            );
        }
        parts.push(duration_label(outcome.elapsed));
        Self {
            title,
            detail: parts.join("  ·  "),
        }
    }
}

pub(super) fn duration_label(duration: Duration) -> String {
    if duration.as_secs() == 0 {
        format!("{} ms", duration.as_millis())
    } else {
        format!("{:.1} 秒", duration.as_secs_f32())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn transfer_uses_real_blocks_then_shows_elapsed_wait_per_image() {
        let start = Instant::now();
        let mut state = ProgressState::new(
            Job::Esp {
                port: "USB".into(),
                images: 2,
            },
            start,
        );
        let mut transfer = FlashProgressUpdate {
            operation: FlashOperation::Program,
            current: 0,
            total: Some(4),
        };
        state.update(transfer.clone(), start);
        transfer.current = 3;
        state.update(transfer.clone(), start + Duration::from_secs(4));
        assert_eq!(state.percent(), Some(75));
        assert_eq!(state.stage_started, start);
        assert_eq!(state.image, 1);
        let wait = start + Duration::from_secs(5);
        state.update(FlashProgressUpdate::waiting(FlashOperation::Verify), wait);
        let (_, initial) = state.description(Duration::ZERO);
        let (_, slow) = state.description(Duration::from_secs(8));
        assert!(initial.contains("传输完成") && initial.contains("MD5"));
        assert!(slow.contains("几十秒") && slow.contains("保持 USB 连接"));
        let now = wait + Duration::from_secs(64);
        let (title, detail) = state.description(now - state.stage_started);
        assert!(title.contains("校验"));
        assert!(detail.contains("1 / 2") && detail.contains("MD5") && detail.contains("保持"));
        assert_eq!(state.percent(), None);
        assert_eq!(clock(now - state.stage_started), "01:04");
        assert_eq!(clock(now - state.started), "01:09");
        state.update(FlashProgressUpdate::waiting(FlashOperation::Fill), now);
        transfer.current = 0;
        state.update(transfer, now);
        assert_eq!(state.image, 2);
        assert_eq!(state.stage_started, now);
    }

    #[::core::prelude::v1::test]
    fn reset_failure_keeps_the_completed_write_explicit() {
        let now = Instant::now();
        for job in [
            Job::Probe,
            Job::Esp {
                port: "COM1".into(),
                images: 1,
            },
        ] {
            let mut state = ProgressState::new(job, now);
            state.update(FlashProgressUpdate::waiting(FlashOperation::Verify), now);
            assert!(!state.failure_title().contains("已写入"));
            state.update(FlashProgressUpdate::waiting(FlashOperation::Reset), now);
            assert!(state.percent().is_none());
            assert_eq!(state.failure_title(), "固件已写入，复位失败");
        }
    }

    #[::core::prelude::v1::test]
    fn offline_progress_never_implies_a_write() {
        let now = Instant::now();
        let state = ProgressState::new(Job::Check { esp: true }, now);
        let (title, detail) = state.description(Duration::ZERO);
        assert!(title.contains("离线") && detail.contains("不连接"));
        assert!(state.percent().is_none());
    }

    #[::core::prelude::v1::test]
    fn completion_includes_confirmed_verification_and_reset_status() {
        let outcome = FlashOutcome {
            target: "esp32s31".into(),
            file: "merged.bin".into(),
            file_size: 16 * 1024 * 1024,
            image_count: 1,
            verified: true,
            chip_erase: false,
            reset_after_flash: true,
            elapsed: Duration::from_millis(59_264),
            dry_run: false,
        };
        let done = Completion::flash(outcome.clone(), true);
        assert_eq!(done.title, "烧写完成");
        for part in [
            "ESP32-S31",
            "16.00 MiB",
            "MD5 校验通过",
            "已发送复位",
            "59.3 秒",
        ] {
            assert!(done.detail.contains(part), "{}", done.detail);
        }
        let checked = Completion::flash(
            FlashOutcome {
                dry_run: true,
                verified: false,
                reset_after_flash: false,
                ..outcome
            },
            true,
        );
        assert_eq!(checked.title, "离线检查通过");
        assert!(checked.detail.contains("未连接设备，未写入"));
        assert!(!checked.detail.contains("MD5") && !checked.detail.contains("复位"));
    }
}
