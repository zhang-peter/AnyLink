use std::collections::VecDeque;

use chrono::Local;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    h_flex,
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{AnyLinkApp, view};

const LOG_LIMIT: usize = 250;

enum Level {
    Info,
    Success,
    Error,
}

struct Entry {
    time: String,
    message: String,
    level: Level,
}

pub(super) struct RunLog {
    entries: VecDeque<Entry>,
    scroll: ScrollHandle,
    pub open: bool,
}

impl RunLog {
    pub(super) fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            scroll: ScrollHandle::new(),
            open: true,
        }
    }

    pub(super) fn push(&mut self, message: String) {
        self.append(message, Level::Info);
    }

    pub(super) fn success(&mut self, message: String) {
        self.append(message, Level::Success);
    }

    pub(super) fn error(&mut self, message: String) {
        self.append(message, Level::Error);
        if !self.open {
            self.show_latest();
        }
    }

    fn append(&mut self, message: String, level: Level) {
        if self.entries.len() == LOG_LIMIT {
            self.entries.pop_front();
        }
        self.entries.push_back(Entry {
            time: Local::now().format("%H:%M:%S").to_string(),
            message,
            level,
        });
    }

    pub(super) fn extend(&mut self, messages: impl IntoIterator<Item = String>) {
        for message in messages {
            self.push(message);
        }
    }

    pub(super) fn follow_latest(&self) {
        self.scroll.scroll_to_bottom();
    }

    fn show_latest(&mut self) {
        self.open = true;
        self.follow_latest();
    }

    fn text(&self) -> String {
        self.entries
            .iter()
            .map(|line| format!("{}  {}", line.time, line.message))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn render(&self, cx: &mut Context<AnyLinkApp>) -> impl IntoElement {
        // Follow from the previous frame's position. Resizing and line wrapping
        // can move the bottom even when no new message has arrived.
        let following = self.scroll.max_offset().y + self.scroll.offset().y <= px(4.);
        if self.open && following {
            self.follow_latest();
        }
        let owner = cx.weak_entity();
        let header = h_flex()
            .flex_shrink_0()
            .items_center()
            .px_5()
            .h(px(52.))
            .gap_2()
            .child(view::heading(IconName::SquareTerminal, "运行日志", cx))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("{} 条", self.entries.len())),
            )
            .child(div().flex_1())
            .when(self.open && !following, |row| {
                row.child(
                    Button::new("latest-logs")
                        .small()
                        .ghost()
                        .icon(IconName::ArrowDownToLine)
                        .label("最新")
                        .tooltip("跳至最新日志并继续跟随")
                        .on_click(cx.listener(|this, _, _, cx| {
                            let scroll = &this.logs.scroll;
                            scroll.set_offset(point(px(0.), -scroll.max_offset().y));
                            cx.notify();
                        })),
                )
            })
            .child(
                Clipboard::new("copy-logs")
                    .small()
                    .label("复制")
                    .tooltip("复制全部日志")
                    .accessibility_label("复制全部日志")
                    .value_fn(move |_, cx| {
                        owner
                            .upgrade()
                            .map(|owner| owner.read(cx).logs.text().into())
                            .unwrap_or_default()
                    }),
            )
            .child(
                Button::new("toggle-logs")
                    .ghost()
                    .small()
                    .label(if self.open { "收起" } else { "展开" })
                    .icon(if self.open {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.logs.open {
                            this.logs.open = false;
                        } else {
                            this.logs.show_latest();
                        }
                        cx.notify();
                    })),
            );
        view::panel(cx)
            .when(self.open, |panel| panel.flex_1().min_h(px(132.)))
            .when(!self.open, |panel| panel.flex_shrink_0())
            .child(header)
            .when(self.open, |panel| {
                let lines = self.entries.iter().map(|entry| {
                    h_flex()
                        .items_start()
                        .gap_4()
                        .flex_shrink_0()
                        .child(
                            div()
                                .font_family(cx.theme().mono_font_family.clone())
                                .flex_shrink_0()
                                .text_color(rgb(0x96B2D5))
                                .child(entry.time.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(rgb(match entry.level {
                                    Level::Info => 0xDAE5F3,
                                    Level::Success => 0x69E3BB,
                                    Level::Error => 0xFFAAB1,
                                }))
                                .child(entry.message.clone()),
                        )
                });
                panel.child(
                    v_flex()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .bg(rgb(0x162338))
                        .py_2()
                        .child(
                            v_flex()
                                .id("log-view")
                                .size_full()
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .px_5()
                                .text_size(px(13.))
                                .line_height(px(22.))
                                .children(lines),
                        )
                        .vertical_scrollbar(&self.scroll),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn copied_log_keeps_latest_entries_in_display_order() {
        let mut log = RunLog::new();
        log.extend((0..=LOG_LIMIT).map(|i| format!("message {i}")));
        let text = log.text();
        assert_eq!(text.lines().count(), LOG_LIMIT);
        assert!(text.lines().next().unwrap().ends_with("message 1"));
        assert!(text.ends_with(&format!("message {LOG_LIMIT}")));
    }
}
