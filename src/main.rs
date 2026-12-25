#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod app;

use std::borrow::Cow;

use anylink::{APP_NAME, APP_VERSION};
use app::AnyLinkApp;
use gpui_kit::assets::{Assets as GpuiAssets, icon_assets};
use gpui_kit::component::{Theme, ThemeMode, scroll::ScrollbarMode};
use gpui_kit::*;

const LOGO_PATH: &str = "branding/logo.svg";

icon_assets!(
    DeviceIcons,
    [
        Activity,
        ArrowDownToLine,
        Cable,
        CircuitBoard,
        Files,
        LockKeyhole,
        ShieldCheck,
        SlidersHorizontal,
        Usb
    ]
);

#[derive(Clone, Copy)]
struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == LOGO_PATH {
            return Ok(Some(Cow::Borrowed(
                include_bytes!("../assets/logo.svg").as_slice(),
            )));
        }
        if let Some(svg) = DeviceIcons.load(path)? {
            return Ok(Some(svg));
        }
        GpuiAssets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut items = GpuiAssets.list(path)?;
        items.extend(DeviceIcons.list(path)?);
        if LOGO_PATH.starts_with(path) {
            items.push(LOGO_PATH.into());
        }
        Ok(items)
    }
}

fn main() {
    application().with_assets(AppAssets).run(|cx| {
        init(cx);
        Theme::change(ThemeMode::Light, None, cx);
        let fonts = cx.text_system().all_font_names();
        Theme::update(cx, |theme| {
            if let Some(family) = ["Microsoft YaHei UI", "Noto Sans SC", "Microsoft YaHei"]
                .into_iter()
                .find(|name| fonts.iter().any(|installed| installed == name))
            {
                theme.font_family = family.into();
            }
            theme.radius = px(7.0);
            theme.radius_lg = px(12.0);
            theme.colors.background = rgb(0xFFFFFF).into();
            theme.colors.foreground = rgb(0x19263D).into();
            theme.colors.secondary = rgb(0xF3F6FA).into();
            theme.colors.secondary_foreground = rgb(0x334155).into();
            theme.colors.secondary_hover = rgb(0xEDF3FA).into();
            theme.colors.secondary_active = rgb(0xE3ECF7).into();
            theme.colors.muted = rgb(0xF7F9FC).into();
            theme.colors.muted_foreground = rgb(0x5F7088).into();
            theme.colors.border = rgb(0xDDE4ED).into();
            theme.colors.input = rgb(0xC9D4E2).into();
            theme.colors.switch = rgb(0xB0BDCE).into();
            theme.colors.switch_thumb = rgb(0xFFFFFF).into();
            theme.colors.success = rgb(0x078465).into();
            theme.colors.danger = rgb(0xC33740).into();
            theme.colors.warning = rgb(0xA75A0C).into();
            theme.colors.primary = rgb(0x2563EB).into();
            theme.colors.primary_hover = rgb(0x1D4ED8).into();
            theme.colors.primary_active = rgb(0x1E40AF).into();
            theme.colors.primary_foreground = rgb(0xFFFFFF).into();
            theme.colors.button_primary = rgb(0x2563EB).into();
            theme.colors.button_primary_hover = rgb(0x1D4ED8).into();
            theme.colors.button_primary_active = rgb(0x1E40AF).into();
            theme.colors.button_primary_foreground = rgb(0xFFFFFF).into();
            theme.colors.button_secondary = rgb(0xEEF3FA).into();
            theme.colors.button_secondary_hover = rgb(0xE2EAF5).into();
            theme.colors.button_secondary_active = rgb(0xD6E1F0).into();
            theme.colors.accent = rgb(0xEFF6FF).into();
            theme.colors.accent_foreground = rgb(0x1D4ED8).into();
            theme.colors.ring = rgb(0x60A5FA).into();
            theme.colors.selection = rgb(0xBFDBFE).into();
            theme.colors.progress_bar = rgb(0x2563EB).into();
        });
        Theme::set_scrollbar_mode(ScrollbarMode::Hover, cx);

        let window_options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(
                None,
                size(px(1040.0), px(760.0)),
                cx,
            )),
            titlebar: Some(TitlebarOptions {
                title: Some(format!("{APP_NAME} v{APP_VERSION}").into()),
                ..Default::default()
            }),
            window_min_size: Some(size(px(860.0), px(620.0))),
            ..Default::default()
        };

        open_window(window_options, cx, |window, cx| {
            let view = cx.new(|cx| AnyLinkApp::new(window, cx));
            view.update(cx, |this, cx| this.start(window, cx));
            view
        })
        .expect("Failed to open AnyLink window");
    });
}
