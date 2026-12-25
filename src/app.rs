mod log;
mod progress;
mod view;

use std::path::PathBuf;

use anylink::backend::{self, FlashEvent, FlashOutcome, FlashRequest, ProbeDescriptor, ProbeKey};
use anylink::config::{self, AppConfig};
use rfd::FileDialog;

use gpui_kit::component::{
    input::{InputEvent, InputState},
    searchable_list::SearchableVec,
    select::{SelectEvent, SelectState},
};
use gpui_kit::*;

use self::log::RunLog;
use self::progress::{Activity, Completion, Feedback, Job, duration_label};

enum UiEvent {
    Probes(Result<Vec<ProbeDescriptor>, String>),
    EspPorts(Result<Vec<backend::esp::EspPort>, String>),
    Targets(Vec<String>),
    ChipConnected(u64, Result<backend::ChipInfo, String>),
    Flash(FlashEvent),
    FlashFinished(Result<FlashOutcome, String>),
    EraseFinished(Result<backend::EraseOutcome, String>),
}

struct EspImageRow {
    id: u64,
    path: PathBuf,
    label: Option<String>,
    from_manifest: bool,
    offset: Entity<InputState>,
    _offset_subscription: Subscription,
}

impl EspImageRow {
    fn is_elf(&self) -> bool {
        self.path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("elf"))
    }
}

const ESP_OFFSET_PRESETS: &[(&str, &str)] = &[
    ("合并镜像", "0x0"),
    ("Bootloader 示例（ESP32-S31）", "0x2000"),
    ("分区表示例", "0x8000"),
    ("otadata 示例", "0xF000"),
    ("应用分区示例", "0x10000"),
    ("应用分区示例（ESP32-S31）", "0x20000"),
];

pub struct AnyLinkApp {
    dry_run: bool,
    esp_usb: bool,
    esp_ports: Vec<backend::esp::EspPort>,
    esp_ports_loading: bool,
    esp_port_message: String,
    esp_port_select: Entity<SelectState<SearchableVec<SharedString>>>,
    esp_images: Vec<EspImageRow>,
    esp_offset_preset_select: Entity<SelectState<SearchableVec<SharedString>>>,
    esp_manifest_path: Option<PathBuf>,
    esp_elf_flash_mode: backend::esp::EspElfFlashMode,
    esp_elf_flash_frequency: backend::esp::EspElfFlashFrequency,
    esp_elf_flash_mode_select: Entity<SelectState<SearchableVec<SharedString>>>,
    esp_elf_flash_frequency_select: Entity<SelectState<SearchableVec<SharedString>>>,
    next_esp_image_id: u64,
    esp_reset_after_flash: bool,
    probes: Vec<ProbeDescriptor>,
    selected_probe: Option<ProbeKey>,
    probes_loading: bool,
    probe_message: String,
    target_catalog: Vec<String>,
    target_catalog_loading: bool,
    target_select: Entity<SelectState<SearchableVec<SharedString>>>,
    chip_request: u64,
    chip_connecting: bool,
    chip_info: Option<backend::ChipInfo>,
    chip_error: Option<String>,
    hex_path: Option<PathBuf>,
    choosing_file: bool,
    verify: bool,
    chip_erase: bool,
    reset_after_flash: bool,
    confirm_chip_erase: bool,
    activity: Option<Entity<Activity>>,
    logs: RunLog,
    result: Option<Feedback>,
    config: AppConfig,
    sender: async_channel::Sender<UiEvent>,
    receiver: async_channel::Receiver<UiEvent>,
    event_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl AnyLinkApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = config::load_config();
        let target_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(Vec::<SharedString>::new()),
                None,
                window,
                cx,
            )
            .searchable(true)
        });
        let esp_port_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(Vec::<SharedString>::new()),
                None,
                window,
                cx,
            )
            .searchable(true)
        });
        let preset_items = ESP_OFFSET_PRESETS
            .iter()
            .map(|(label, offset)| SharedString::from(format!("{label} · {offset}")))
            .collect::<Vec<_>>();
        let esp_offset_preset_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(preset_items), None, window, cx).searchable(true)
        });
        let flash_mode_items = backend::esp::EspElfFlashMode::ALL
            .iter()
            .map(|mode| SharedString::from(mode.label()))
            .collect::<Vec<_>>();
        let flash_mode_value = SharedString::from(config.esp.elf_flash_mode.label());
        let esp_elf_flash_mode_select = cx.new(|cx| {
            let mut select =
                SelectState::new(SearchableVec::new(flash_mode_items), None, window, cx)
                    .searchable(false);
            select.set_selected_value(&flash_mode_value, window, cx);
            select
        });
        let flash_frequency_items = backend::esp::EspElfFlashFrequency::ALL
            .iter()
            .map(|frequency| SharedString::from(frequency.label()))
            .collect::<Vec<_>>();
        let flash_frequency_value = SharedString::from(config.esp.elf_flash_frequency.label());
        let esp_elf_flash_frequency_select = cx.new(|cx| {
            let mut select =
                SelectState::new(SearchableVec::new(flash_frequency_items), None, window, cx)
                    .searchable(false);
            select.set_selected_value(&flash_frequency_value, window, cx);
            select
        });

        let mut initial_error = None;
        let (mut initial_images, initial_manifest) =
            if let Some(path) = config.esp.flasher_args.clone() {
                match backend::esp_manifest::parse_flasher_args(&path) {
                    Ok(parsed) => {
                        let images = manifest_image_configs(&parsed);
                        (images, Some(path))
                    }
                    Err(error) => {
                        let manual = config
                            .esp
                            .images
                            .iter()
                            .filter(|image| !image.from_manifest)
                            .cloned()
                            .collect::<Vec<_>>();
                        initial_error = Some(error);
                        (manual, None)
                    }
                }
            } else {
                (config.esp.images.clone(), None)
            };
        if initial_images.is_empty()
            && config.esp.flasher_args.is_none()
            && let Some(path) = config.esp.last_bin.clone()
        {
            initial_images.push(config::EspImageConfig {
                path,
                offset: config.esp.offset.clone(),
                label: None,
                from_manifest: false,
            });
        }
        let initial_file = if config.esp_usb {
            initial_images.first().map(|image| image.path.clone())
        } else {
            config.last_hex.clone()
        };
        let mut initial_logs = RunLog::new();
        initial_logs.push("AnyLink 已启动".to_string());
        if let Some(error) = initial_error.as_ref() {
            initial_logs.error(format!("恢复 flasher_args.json 失败：{error}"));
        }
        if config.esp_usb
            && let Some(manifest) = &initial_manifest
        {
            initial_logs.push(format!(
                "已恢复烧写清单：{}（{} 个镜像）",
                manifest.display(),
                initial_images.len()
            ));
        } else if config.esp_usb && initial_images.len() > 1 {
            initial_logs.push(format!(
                "已恢复 {} 个固件镜像及其地址",
                initial_images.len()
            ));
        } else if let Some(path) = initial_file {
            initial_logs.push(format!("已恢复上次固件：{}", path.display()));
        }

        let (sender, receiver) = async_channel::unbounded();
        let mut app = Self {
            dry_run: std::env::var_os("ANYLINK_DRY_RUN").is_some(),
            esp_usb: config.esp_usb,
            esp_ports: Vec::new(),
            esp_ports_loading: false,
            esp_port_message: "尚未检测 USB 串口".to_string(),
            esp_port_select,
            esp_images: Vec::new(),
            esp_offset_preset_select,
            esp_manifest_path: initial_manifest,
            esp_elf_flash_mode: config.esp.elf_flash_mode,
            esp_elf_flash_frequency: config.esp.elf_flash_frequency,
            esp_elf_flash_mode_select,
            esp_elf_flash_frequency_select,
            next_esp_image_id: 1,
            esp_reset_after_flash: config.esp.reset_after_flash,
            probes: Vec::new(),
            selected_probe: None,
            probes_loading: false,
            probe_message: "尚未检测调试器".to_string(),
            target_catalog: Vec::new(),
            target_catalog_loading: false,
            target_select,
            chip_request: 0,
            chip_connecting: false,
            chip_info: None,
            chip_error: None,
            hex_path: config.last_hex.clone(),
            choosing_file: false,
            verify: if config.esp_usb {
                config.esp.verify
            } else {
                config.verify
            },
            chip_erase: if config.esp_usb {
                config.esp.chip_erase
            } else {
                config.chip_erase
            },
            reset_after_flash: config.reset_after_flash,
            confirm_chip_erase: false,
            activity: None,
            logs: initial_logs,
            result: initial_error.map(Feedback::error),
            config,
            sender,
            receiver,
            event_task: None,
            _subscriptions: Vec::new(),
        };

        let subscription = cx.subscribe_in(
            &app.target_select,
            window,
            |this, _state, event, _window, cx| {
                let SelectEvent::Confirm(value) = event;
                this.config.last_target =
                    value.as_ref().map(ToString::to_string).unwrap_or_default();
                this.result = None;
                this.invalidate_chip_info();
                if let Err(error) = config::save_config(&this.config) {
                    this.logs.push(format!("保存配置失败：{error}"));
                }
                cx.notify();
            },
        );
        app._subscriptions.push(subscription);
        let subscription = cx.subscribe_in(
            &app.esp_port_select,
            window,
            |this, _state, event, _window, cx| {
                let SelectEvent::Confirm(value) = event;
                this.result = None;
                if value.is_none() && !this.esp_ports.is_empty() {
                    this.esp_port_message = format!(
                        "检测到 {} 个 USB 串口，请选择目标下载口。",
                        this.esp_ports.len()
                    );
                }
                this.config.esp.last_port = value.as_ref().map(ToString::to_string);
                this.config.esp.last_port_key =
                    this.config.esp.last_port.as_ref().and_then(|name| {
                        this.esp_ports
                            .iter()
                            .find(|port| port.port_name.eq_ignore_ascii_case(name))
                            .map(|port| port.key.clone())
                    });
                this.persist_current_settings(cx);
                cx.notify();
            },
        );
        app._subscriptions.push(subscription);
        let subscription = cx.subscribe_in(
            &app.esp_offset_preset_select,
            window,
            |this, _state, event, window, cx| {
                let SelectEvent::Confirm(value) = event;
                if let Some(value) = value
                    && let Some(offset) = value.rsplit(" · ").next()
                    && backend::esp::parse_offset(offset).is_ok()
                {
                    this.apply_esp_offset_preset(offset, window, cx);
                }
            },
        );
        app._subscriptions.push(subscription);
        let subscription = cx.subscribe_in(
            &app.esp_elf_flash_mode_select,
            window,
            |this, _state, event, _window, cx| {
                let SelectEvent::Confirm(value) = event;
                if let Some(value) = value.as_ref()
                    && let selected = value.to_string()
                    && let Some(mode) = backend::esp::EspElfFlashMode::ALL
                        .into_iter()
                        .find(|mode| mode.label() == selected.as_str())
                {
                    this.result = None;
                    this.esp_elf_flash_mode = mode;
                    this.config.esp.elf_flash_mode = mode;
                    this.persist_current_settings(cx);
                    cx.notify();
                }
            },
        );
        app._subscriptions.push(subscription);
        let subscription = cx.subscribe_in(
            &app.esp_elf_flash_frequency_select,
            window,
            |this, _state, event, _window, cx| {
                let SelectEvent::Confirm(value) = event;
                if let Some(value) = value.as_ref()
                    && let selected = value.to_string()
                    && let Some(frequency) = backend::esp::EspElfFlashFrequency::ALL
                        .into_iter()
                        .find(|frequency| frequency.label() == selected.as_str())
                {
                    this.result = None;
                    this.esp_elf_flash_frequency = frequency;
                    this.config.esp.elf_flash_frequency = frequency;
                    this.persist_current_settings(cx);
                    cx.notify();
                }
            },
        );
        app._subscriptions.push(subscription);
        for spec in initial_images {
            app.add_esp_image_row(window, cx, spec);
        }
        app
    }

    fn add_esp_image_row(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        spec: config::EspImageConfig,
    ) {
        let id = self.next_esp_image_id;
        self.next_esp_image_id = self.next_esp_image_id.wrapping_add(1);
        let offset = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("如 0x20000")
                .default_value(spec.offset)
        });
        let subscription =
            cx.subscribe_in(&offset, window, move |this, _state, event, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.result = None;
                    // persist_current_settings only remembers a valid single manual address.
                    this.persist_current_settings(cx);
                    cx.notify();
                }
            });
        self.esp_images.push(EspImageRow {
            id,
            path: spec.path,
            label: spec.label,
            from_manifest: spec.from_manifest,
            offset,
            _offset_subscription: subscription,
        });
    }

    fn replace_esp_image_rows(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        manifest_path: Option<PathBuf>,
        specs: Vec<config::EspImageConfig>,
    ) {
        self.esp_images.clear();
        self.esp_manifest_path = manifest_path;
        for spec in specs {
            self.add_esp_image_row(window, cx, spec);
        }
        self.persist_current_settings(cx);
    }

    fn apply_esp_offset_preset(
        &mut self,
        offset: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let [row] = self.esp_images.as_slice() else {
            return;
        };
        if self.busy() || row.from_manifest {
            return;
        }
        row.offset.update(cx, |input, cx| {
            input.set_value(offset.to_string(), window, cx);
        });
        // The preset is an action. The editable address is the source of truth.
        self.esp_offset_preset_select.update(cx, |select, cx| {
            select.set_selected_index(None, window, cx);
        });
        self.result = None;
        self.persist_current_settings(cx);
        cx.notify();
    }

    fn remove_esp_image_row(&mut self, id: u64, cx: &mut Context<Self>) {
        self.result = None;
        self.esp_images.retain(|row| row.id != id);
        if self.esp_manifest_path.is_some() {
            for row in &mut self.esp_images {
                row.from_manifest = false;
            }
        }
        self.esp_manifest_path = None;
        self.persist_current_settings(cx);
        cx.notify();
    }

    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_event_loop(window, cx);
        if self.esp_usb {
            self.refresh_esp_ports(cx);
        } else {
            self.refresh_probes(cx);
            self.load_target_catalog(cx);
        }
        cx.notify();
    }

    fn busy(&self) -> bool {
        self.activity.is_some()
    }

    fn begin_job(&mut self, job: Job, cx: &mut Context<Self>) {
        self.confirm_chip_erase = false;
        self.result = None;
        self.logs.follow_latest();
        self.activity = Some(cx.new(|cx| Activity::new(job, cx)));
    }

    fn finish_job(&mut self, result: Result<Completion, String>, cx: &mut Context<Self>) {
        let activity = self.activity.take();
        self.result = Some(match result {
            Ok(done) => {
                self.logs
                    .success(format!("{}：{}", done.title, done.detail));
                Feedback::Completed(done)
            }
            Err(detail) => {
                let title = activity
                    .map(|activity| activity.read(cx).failure_title())
                    .unwrap_or("操作未完成");
                self.logs.error(detail.clone());
                Feedback::Failed { title, detail }
            }
        });
        cx.notify();
    }

    fn show_error(&mut self, detail: String) {
        self.logs.error(detail.clone());
        self.result = Some(Feedback::error(detail));
    }

    fn start_event_loop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = self.receiver.clone();
        self.event_task = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = receiver.recv().await {
                if this
                    .update_in(cx, |this, window, cx| this.handle_event(window, event, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn handle_event(&mut self, window: &mut Window, event: UiEvent, cx: &mut Context<Self>) {
        match event {
            UiEvent::EspPorts(result) => {
                self.esp_ports_loading = false;
                let wanted_key = self.config.esp.last_port_key.clone();
                let mut recommended = None;
                match result {
                    Ok(ports) => {
                        recommended = backend::esp::recommended_port(&ports, wanted_key.as_ref());
                        let ready_count = ports
                            .iter()
                            .filter(|port| port.state == backend::esp::EspPortState::DownloadReady)
                            .count();
                        self.esp_port_message = if ports.is_empty() {
                            "未检测到 USB 串口，请检查 USB 数据线和驱动后刷新".to_string()
                        } else if let Some(name) = recommended.as_ref() {
                            let port = ports
                                .iter()
                                .find(|port| &port.port_name == name)
                                .expect("recommended port comes from scanned ports");
                            if port.state == backend::esp::EspPortState::DownloadReady {
                                format!(
                                    "检测到 {} 个 USB 串口（{ready_count} 个下载握手通过）；已自动预选 {name}",
                                    ports.len()
                                )
                            } else if wanted_key.as_ref().is_some_and(|key| port.key.matches(key)) {
                                format!(
                                    "检测到 {} 个 USB 串口；已恢复上次选择 {name}（请确认仍处于下载模式）",
                                    ports.len()
                                )
                            } else {
                                format!(
                                    "检测到 {} 个 USB 串口；已按唯一的 ESP32-S31 USB-OTG 下载口预选 {name}（尚未握手成功，请确认进入下载模式）",
                                    ports.len()
                                )
                            }
                        } else if ready_count > 1 {
                            format!("检测到 {ready_count} 个下载口，未自动猜测；请手动确认目标端口")
                        } else {
                            format!(
                                "检测到 {} 个 USB 串口，但未握手到唯一下载口；请确认板卡已进入下载模式并刷新",
                                ports.len()
                            )
                        };
                        self.esp_ports = ports;
                    }
                    Err(error) => {
                        self.esp_ports.clear();
                        self.esp_port_message = error;
                    }
                }
                let items = self
                    .esp_ports
                    .iter()
                    .map(|port| SharedString::from(port.port_name.clone()))
                    .collect::<Vec<_>>();
                self.esp_port_select.update(cx, |select, cx| {
                    select.set_items(SearchableVec::new(items), window, cx);
                    if let Some(name) = recommended {
                        select.set_selected_value(&SharedString::from(name), window, cx);
                    } else {
                        select.set_selected_index(None, window, cx);
                    }
                });
                self.logs.push(self.esp_port_message.clone());
                cx.notify();
            }
            UiEvent::Probes(result) => {
                self.probes_loading = false;
                match result {
                    Ok(probes) => {
                        self.probe_message = if probes.is_empty() {
                            "未检测到 DAP-Link / ST-Link，请连接设备后刷新".to_string()
                        } else {
                            format!("检测到 {} 个 DAP-Link / ST-Link", probes.len())
                        };
                        self.logs
                            .push(format!("刷新调试器：{}", self.probe_message));

                        let previous = self
                            .selected_probe
                            .clone()
                            .or_else(|| self.config.last_probe.clone());
                        self.selected_probe = previous
                            .and_then(|key| {
                                probes
                                    .iter()
                                    .find(|probe| probe.key == key)
                                    .map(|probe| probe.key.clone())
                            })
                            .or_else(|| probes.first().map(|probe| probe.key.clone()));
                        self.probes = probes;
                    }
                    Err(error) => {
                        self.probes.clear();
                        self.selected_probe = None;
                        self.probe_message = error.clone();
                        self.logs.push(error);
                    }
                }
                self.persist_current_settings(cx);
                self.invalidate_chip_info();
                cx.notify();
            }
            UiEvent::Targets(targets) => {
                self.target_catalog_loading = false;
                self.target_catalog = targets;
                self.logs.push(format!(
                    "已加载 {} 个 probe-rs 目标芯片",
                    self.target_catalog.len()
                ));

                let items: Vec<SharedString> = self
                    .target_catalog
                    .iter()
                    .cloned()
                    .map(SharedString::from)
                    .collect();
                let wanted = self.config.last_target.clone();
                self.target_select.update(cx, |select, cx| {
                    select.set_items(SearchableVec::new(items), window, cx);
                    if !wanted.is_empty() {
                        let wanted = SharedString::from(wanted);
                        select.set_selected_value(&wanted, window, cx);
                    }
                });
                cx.notify();
            }
            UiEvent::ChipConnected(request, result) => {
                if request != self.chip_request {
                    return;
                }
                self.chip_connecting = false;
                match result {
                    Ok(info) => {
                        self.logs.push(format!(
                            "已连接芯片：{} · {} · Flash {}",
                            info.target,
                            info.architecture,
                            info.flash_summary()
                        ));
                        self.chip_info = Some(info);
                        self.chip_error = None;
                    }
                    Err(error) => {
                        self.logs.error(error.clone());
                        self.chip_error = Some(error);
                        self.chip_info = None;
                    }
                }
                cx.notify();
            }
            UiEvent::Flash(event) => match event {
                FlashEvent::Log(message) => {
                    self.logs.push(message);
                    cx.notify();
                }
                FlashEvent::Progress(progress) => {
                    if let Some(activity) = &self.activity {
                        activity.update(cx, |activity, cx| activity.update(progress, cx));
                    }
                }
            },
            UiEvent::FlashFinished(result) => {
                if self.esp_usb
                    && result
                        .as_ref()
                        .is_ok_and(|outcome| outcome.reset_after_flash)
                    && self
                        .selected_esp_port(cx)
                        .is_some_and(|port| port.is_s31_usb_otg())
                {
                    // The native download port disappears on reset. Invalidate
                    // the old handshake without touching the saved identity or
                    // probing the new application interfaces.
                    self.esp_ports.clear();
                    self.esp_port_select.update(cx, |select, cx| {
                        select.set_items(SearchableVec::new(Vec::new()), window, cx);
                    });
                    self.esp_port_message =
                        "已请求复位。再次烧写前，请进入下载模式并刷新端口。".into();
                }
                self.finish_job(
                    result.map(|outcome| Completion::flash(outcome, self.esp_usb)),
                    cx,
                );
            }
            UiEvent::EraseFinished(result) => {
                self.finish_job(
                    result.map(|outcome| Completion {
                        title: "整片擦除完成",
                        detail: format!(
                            "{}  ·  未写入固件  ·  {}",
                            outcome.target,
                            duration_label(outcome.elapsed)
                        ),
                    }),
                    cx,
                );
            }
        }
    }

    fn refresh_probes(&mut self, cx: &mut Context<Self>) {
        if self.probes_loading || self.busy() || self.chip_connecting {
            return;
        }
        self.confirm_chip_erase = false;
        self.probes_loading = true;
        self.probe_message = "正在扫描 USB 调试器……".to_string();
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let result = backend::list_supported_probes();
            let _ = sender.send_blocking(UiEvent::Probes(result));
        });
        cx.notify();
    }

    fn refresh_esp_ports(&mut self, cx: &mut Context<Self>) {
        if self.dry_run {
            self.esp_port_message =
                "ESP DRY RUN：仅离线检查，不枚举/打开串口，无需连接开发板".to_string();
            cx.notify();
            return;
        }
        if self.esp_ports_loading || self.busy() || self.chip_connecting {
            return;
        }
        self.esp_ports_loading = true;
        self.esp_port_message = "正在枚举 USB 串口并探测原生下载握手……".to_string();
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let result = backend::esp::detect_ports();
            let _ = sender.send_blocking(UiEvent::EspPorts(result));
        });
        cx.notify();
    }

    fn switch_mode(&mut self, esp_usb: bool, cx: &mut Context<Self>) {
        if self.busy()
            || self.chip_connecting
            || self.choosing_file
            || self.probes_loading
            || self.esp_ports_loading
            || self.esp_usb == esp_usb
        {
            return;
        }
        self.persist_current_settings(cx);
        self.esp_usb = esp_usb;
        self.verify = if esp_usb {
            self.config.esp.verify
        } else {
            self.config.verify
        };
        self.chip_erase = if esp_usb {
            self.config.esp.chip_erase
        } else {
            self.config.chip_erase
        };
        self.invalidate_chip_info();
        self.confirm_chip_erase = false;
        self.result = None;
        self.persist_current_settings(cx);
        if esp_usb {
            self.refresh_esp_ports(cx);
        } else {
            self.refresh_probes(cx);
            self.load_target_catalog(cx);
        }
        cx.notify();
    }

    fn load_target_catalog(&mut self, cx: &mut Context<Self>) {
        if self.target_catalog_loading || !self.target_catalog.is_empty() {
            return;
        }
        self.target_catalog_loading = true;
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let targets = backend::all_target_names();
            let _ = sender.send_blocking(UiEvent::Targets(targets));
        });
        cx.notify();
    }

    fn invalidate_chip_info(&mut self) {
        self.confirm_chip_erase = false;
        self.chip_request = self.chip_request.wrapping_add(1);
        self.chip_connecting = false;
        self.chip_info = None;
        self.chip_error = None;
    }

    fn can_connect_chip(&self, cx: &Context<Self>) -> bool {
        !self.busy()
            && !self.esp_usb
            && !self.probes_loading
            && !self.chip_connecting
            && self.selected_probe.is_some()
            && !self.target_value(cx).is_empty()
    }

    fn connect_chip(&mut self, cx: &mut Context<Self>) {
        if !self.can_connect_chip(cx) {
            return;
        }
        let Some(probe) = self.selected_probe.clone() else {
            return;
        };
        let target = self.target_value(cx);

        self.chip_request = self.chip_request.wrapping_add(1);
        let request = self.chip_request;
        self.chip_connecting = true;
        self.confirm_chip_erase = false;
        self.result = None;
        self.chip_info = None;
        self.chip_error = None;
        self.logs
            .push(format!("正在连接芯片：{target}（只读，不擦写 Flash）"));

        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let result = backend::read_chip_info(&probe, &target);
            let _ = sender.send_blocking(UiEvent::ChipConnected(request, result));
        });
        cx.notify();
    }

    fn disconnect_chip(&mut self, cx: &mut Context<Self>) {
        self.invalidate_chip_info();
        self.logs.push("已清除芯片信息。".to_string());
        cx.notify();
    }

    fn choose_probe(&mut self, key: ProbeKey, cx: &mut Context<Self>) {
        if self.busy() || self.chip_connecting || self.probes_loading {
            return;
        }
        self.result = None;
        self.selected_probe = Some(key);
        self.invalidate_chip_info();
        self.persist_current_settings(cx);
        cx.notify();
    }

    fn choose_hex_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.esp_usb {
            self.choose_esp_firmware(window, cx);
            return;
        }
        if self.busy() || self.choosing_file {
            return;
        }

        self.choosing_file = true;
        let mut dialog = FileDialog::new()
            .add_filter("Intel HEX 固件", &["hex"])
            .set_title("选择 Intel HEX 固件")
            .set_parent(window);

        let (file, last_dir) = (&self.hex_path, &self.config.last_hex_dir);
        let directory = file
            .as_ref()
            .and_then(|path| path.parent())
            .filter(|directory| directory.is_dir())
            .or_else(|| last_dir.as_deref().filter(|directory| directory.is_dir()));
        if let Some(directory) = directory {
            dialog = dialog.set_directory(directory);
        }

        let task = cx.background_spawn(async move { dialog.pick_file() });
        cx.spawn(async move |this, cx| {
            let selected = task.await;
            _ = this.update(cx, |this, cx| {
                this.choosing_file = false;
                if let Some(path) = selected {
                    this.set_hex_file(path, cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn set_hex_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        match backend::validate_hex_path(&path) {
            Ok(size) => {
                self.hex_path = Some(path.clone());
                self.result = None;
                self.logs.push(format!(
                    "已选择 HEX：{}（{}）",
                    path.display(),
                    backend::format_bytes(size)
                ));
                self.persist_current_settings(cx);
            }
            Err(error) => self.show_error(error),
        }
        cx.notify();
    }

    fn choose_esp_firmware(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.choosing_file {
            return;
        }
        self.choosing_file = true;
        let mut dialog = FileDialog::new()
            .add_filter("ESP 固件（BIN / ELF）", &["bin", "elf"])
            .add_filter("ESP-IDF flasher_args.json", &["json"])
            .set_title("选择 ESP 固件或 flasher_args.json")
            .set_parent(window);
        let directory = self
            .esp_images
            .first()
            .and_then(|row| row.path.parent())
            .filter(|directory| directory.is_dir())
            .or_else(|| {
                self.config
                    .esp
                    .last_bin_dir
                    .as_deref()
                    .filter(|directory| directory.is_dir())
            })
            .map(PathBuf::from);
        if let Some(directory) = directory {
            dialog = dialog.set_directory(directory);
        }
        let task = cx.background_spawn(async move { dialog.pick_file() });
        cx.spawn_in(window, async move |this, cx| {
            let selected = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.choosing_file = false;
                if let Some(path) = selected {
                    this.set_esp_file(path, window, cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_esp_additional_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.choosing_file {
            return;
        }
        self.choosing_file = true;
        let mut dialog = FileDialog::new()
            .add_filter("ESP BIN 固件（可多选）", &["bin"])
            .set_title("添加一个或多个 ESP BIN 镜像")
            .set_parent(window);
        let directory = self
            .esp_images
            .first()
            .and_then(|row| row.path.parent())
            .filter(|directory| directory.is_dir())
            .or_else(|| {
                self.config
                    .esp
                    .last_bin_dir
                    .as_deref()
                    .filter(|directory| directory.is_dir())
            })
            .map(PathBuf::from);
        if let Some(directory) = directory {
            dialog = dialog.set_directory(directory);
        }
        let task = cx.background_spawn(async move { dialog.pick_files() });
        cx.spawn_in(window, async move |this, cx| {
            let selected = task.await.unwrap_or_default();
            _ = this.update_in(cx, |this, window, cx| {
                this.choosing_file = false;
                if selected.is_empty() {
                    cx.notify();
                    return;
                }
                let was_single_selection = selected.len() == 1;
                let (valid_paths, errors) = validate_selected_bins(selected);
                for error in errors {
                    this.show_error(error);
                }
                if valid_paths.is_empty() {
                    cx.notify();
                    return;
                }

                let was_empty = this.esp_images.is_empty();
                let preserved_offset = if was_empty && was_single_selection {
                    this.remembered_esp_offset()
                } else {
                    String::new()
                };
                if this.esp_manifest_path.is_some() {
                    for row in &mut this.esp_images {
                        row.from_manifest = false;
                    }
                }
                this.esp_manifest_path = None;
                let added = valid_paths.len();
                for (index, path) in valid_paths.into_iter().enumerate() {
                    this.add_esp_image_row(
                        window,
                        cx,
                        config::EspImageConfig {
                            path,
                            offset: if index == 0 {
                                preserved_offset.clone()
                            } else {
                                String::new()
                            },
                            label: None,
                            from_manifest: false,
                        },
                    );
                }
                this.result = None;
                this.logs.push(format!(
                    "已添加 {added} 个 ESP BIN 镜像；请逐项填写并核对 4 KiB 对齐地址"
                ));
                this.persist_current_settings(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn set_esp_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
        {
            match backend::esp_manifest::parse_flasher_args(&path) {
                Ok(parsed) => {
                    let count = parsed.images.len();
                    let specs = manifest_image_configs(&parsed);
                    self.replace_esp_image_rows(window, cx, Some(path.clone()), specs);
                    self.result = None;
                    self.logs.push(format!(
                        "已载入 flasher_args.json：{}（{count} 个镜像）",
                        path.display()
                    ));
                    self.logs.extend(parsed.notes);
                }
                Err(error) => self.show_error(error),
            }
            cx.notify();
            return;
        }

        match backend::esp::validate_image_path(&path) {
            Ok(size) => {
                let preserved_offset =
                    if self.esp_images.len() == 1 && !self.esp_images[0].from_manifest {
                        let current = self.esp_images[0].offset.read(cx).value().to_string();
                        if current.trim().is_empty() {
                            self.remembered_esp_offset()
                        } else {
                            current
                        }
                    } else if self.esp_images.is_empty() {
                        self.remembered_esp_offset()
                    } else {
                        String::new()
                    };
                let kind = path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .map(str::to_ascii_uppercase)
                    .unwrap_or_default();
                self.replace_esp_image_rows(
                    window,
                    cx,
                    None,
                    vec![config::EspImageConfig {
                        path: path.clone(),
                        offset: preserved_offset,
                        label: None,
                        from_manifest: false,
                    }],
                );
                self.result = None;
                self.logs.push(format!(
                    "已选择 {kind}：{}（{}）",
                    path.display(),
                    backend::format_bytes(size)
                ));
            }
            Err(error) => self.show_error(error),
        }
        cx.notify();
    }

    fn reload_esp_manifest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.esp_manifest_path.clone() else {
            return;
        };
        match backend::esp_manifest::parse_flasher_args(&path) {
            Ok(parsed) => {
                let count = parsed.images.len();
                let notes = parsed.notes.clone();
                let specs = manifest_image_configs(&parsed);
                self.replace_esp_image_rows(window, cx, Some(path.clone()), specs);
                self.result = None;
                self.logs.push(format!(
                    "已重新载入 flasher_args.json：{}（{count} 个镜像）",
                    path.display()
                ));
                self.logs.extend(notes);
            }
            Err(error) => self.show_error(format!("重新解析 flasher_args.json 失败：{error}")),
        }
        cx.notify();
    }

    fn remembered_esp_offset(&self) -> String {
        self.config
            .esp
            .last_valid_offset
            .map(|offset| format!("{offset:#X}"))
            .or_else(|| {
                let offset = self.config.esp.offset.trim();
                (!offset.is_empty()).then(|| self.config.esp.offset.clone())
            })
            .unwrap_or_default()
    }

    fn esp_image_configs(&self, cx: &Context<Self>) -> Vec<config::EspImageConfig> {
        self.esp_images
            .iter()
            .map(|row| config::EspImageConfig {
                path: row.path.clone(),
                offset: row.offset.read(cx).value().to_string(),
                label: row.label.clone(),
                from_manifest: row.from_manifest,
            })
            .collect()
    }

    fn persist_current_settings(&mut self, cx: &mut Context<Self>) {
        let target = self.target_value(cx);
        if !target.is_empty() {
            self.config.last_target = target;
        }
        if !self.esp_usb && self.selected_probe.is_some() {
            self.config.last_probe = self.selected_probe.clone();
        }
        self.config.last_hex = self.hex_path.clone();
        if let Some(parent) = self.hex_path.as_ref().and_then(|path| path.parent()) {
            self.config.last_hex_dir = Some(parent.to_path_buf());
        }
        if self.esp_usb {
            self.config.esp.verify = self.verify;
            self.config.esp.chip_erase = self.chip_erase;
        } else {
            self.config.verify = self.verify;
            self.config.chip_erase = self.chip_erase;
        }
        self.config.reset_after_flash = self.reset_after_flash;
        self.config.esp_usb = self.esp_usb;
        let images = self.esp_image_configs(cx);
        if let Some(first) = images.first() {
            self.config.esp.last_bin = Some(first.path.clone());
            if let Some(parent) = first.path.parent() {
                self.config.esp.last_bin_dir = Some(parent.to_path_buf());
            }
            if images.len() == 1 && !first.from_manifest {
                self.config.esp.offset = first.offset.clone();
                if let Ok(offset) = backend::esp::parse_offset(&first.offset) {
                    self.config.esp.last_valid_offset = Some(offset);
                }
            }
        } else {
            self.config.esp.last_bin = None;
        }
        self.config.esp.images = images;
        self.config.esp.flasher_args = self.esp_manifest_path.clone();
        if let Some(selected) = self.esp_port_value(cx)
            && let Some(port) = self
                .esp_ports
                .iter()
                .find(|port| port.port_name.eq_ignore_ascii_case(&selected))
        {
            self.config.esp.last_port = Some(port.port_name.clone());
            self.config.esp.last_port_key = Some(port.key.clone());
        }
        self.config.esp.reset_after_flash = self.esp_reset_after_flash;
        self.config.esp.elf_flash_mode = self.esp_elf_flash_mode;
        self.config.esp.elf_flash_frequency = self.esp_elf_flash_frequency;
        if let Err(error) = config::save_config(&self.config) {
            self.logs.push(format!("保存配置失败：{error}"));
        }
    }

    fn target_value(&self, cx: &Context<Self>) -> String {
        self.target_select
            .read(cx)
            .selected_value()
            .map(|value| value.to_string())
            .unwrap_or_default()
    }

    fn hex_is_ready(&self) -> bool {
        self.hex_path
            .as_ref()
            .is_some_and(|path| path.is_file() && backend::validate_hex_path(path).is_ok())
    }

    fn esp_image_inputs_ready(&self, cx: &Context<Self>) -> bool {
        if self.esp_images.is_empty() {
            return false;
        }
        let mut offsets = std::collections::BTreeSet::new();
        self.esp_images.iter().all(|row| {
            backend::esp::validate_image_path(&row.path).is_ok()
                && backend::esp::parse_offset(&row.offset.read(cx).value())
                    .is_ok_and(|offset| offsets.insert(offset))
        })
    }

    fn selected_esp_port(&self, cx: &Context<Self>) -> Option<&backend::esp::EspPort> {
        let selected = self.esp_port_select.read(cx).selected_value()?;
        self.esp_ports
            .iter()
            .find(|port| port.port_name == selected.as_str())
    }

    fn can_download(&self, cx: &Context<Self>) -> bool {
        !self.busy()
            && !self.chip_connecting
            && !self.choosing_file
            && if self.esp_usb {
                !self.esp_ports_loading
                    && (self.dry_run
                        || self
                            .selected_esp_port(cx)
                            .is_some_and(|port| !port.is_runtime_only()))
                    && (self.esp_manifest_path.is_some() || self.esp_image_inputs_ready(cx))
            } else {
                !self.probes_loading
                    && self.selected_probe.is_some()
                    && !self.target_value(cx).is_empty()
                    && self.hex_is_ready()
            }
    }

    fn can_erase_chip(&self, cx: &Context<Self>) -> bool {
        !self.busy()
            && ensure_real_erase_allowed(self.dry_run).is_ok()
            && !self.esp_usb
            && !self.probes_loading
            && !self.chip_connecting
            && self.selected_probe.is_some()
            && !self.target_value(cx).is_empty()
    }

    fn start_chip_erase(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = ensure_real_erase_allowed(self.dry_run) {
            self.confirm_chip_erase = false;
            self.show_error(error);
            cx.notify();
            return;
        }
        if !self.can_erase_chip(cx) {
            self.show_error("请先选择调试器和目标芯片。".to_string());
            cx.notify();
            return;
        }

        let Some(probe) = self.selected_probe.clone() else {
            return;
        };
        let request = backend::EraseRequest {
            probe,
            target: self.target_value(cx),
        };

        self.begin_job(Job::Erase, cx);
        self.logs.push(format!(
            "开始仅整片擦除：{}（不会下载固件）",
            request.target
        ));

        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let mut emit = |event| {
                let _ = sender.send_blocking(UiEvent::Flash(event));
            };
            let result = backend::erase_chip(&request, &mut emit);
            let _ = sender.send_blocking(UiEvent::EraseFinished(result));
        });
        cx.notify();
    }

    fn start_flash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.esp_usb {
            self.start_esp_flash(window, cx);
            return;
        }
        if !self.can_download(cx) {
            self.show_error("请先选择调试器、有效的目标芯片和 HEX 文件。".to_string());
            cx.notify();
            return;
        }

        let Some(probe) = self.selected_probe.clone() else {
            return;
        };
        let Some(hex_path) = self.hex_path.clone() else {
            return;
        };

        let request = FlashRequest {
            probe,
            target: self.target_value(cx),
            hex_path,
            verify: self.verify,
            chip_erase: self.chip_erase,
            reset_after_flash: self.reset_after_flash,
        };
        self.begin_job(
            if self.dry_run {
                Job::Check { esp: false }
            } else {
                Job::Probe
            },
            cx,
        );
        self.logs.push(format!(
            "{}：{} → {}",
            if self.dry_run {
                "开始检查"
            } else {
                "开始下载"
            },
            request.hex_path.display(),
            request.target
        ));
        self.persist_current_settings(cx);

        let dry_run = self.dry_run;
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let mut emit = |event| {
                let _ = sender.send_blocking(UiEvent::Flash(event));
            };
            let result = backend::flash_hex(&request, dry_run, &mut emit);
            let _ = sender.send_blocking(UiEvent::FlashFinished(result));
        });
        cx.notify();
    }

    fn esp_port_value(&self, cx: &Context<Self>) -> Option<String> {
        self.selected_esp_port(cx)
            .map(|port| port.port_name.clone())
    }

    fn start_esp_flash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(manifest_path) = self.esp_manifest_path.clone() {
            match backend::esp_manifest::parse_flasher_args(&manifest_path) {
                Ok(parsed) => {
                    let expected = manifest_image_configs(&parsed);
                    if self.esp_image_configs(cx) != expected {
                        let count = expected.len();
                        self.replace_esp_image_rows(window, cx, Some(manifest_path), expected);
                        let message = format!(
                            "flasher_args.json 已发生变化，已刷新为 {count} 个镜像；请核对后再次开始。"
                        );
                        self.show_error(message);
                        cx.notify();
                        return;
                    }
                }
                Err(error) => {
                    self.show_error(format!("重新解析 flasher_args.json 失败：{error}"));
                    cx.notify();
                    return;
                }
            }
        }

        if !self.can_download(cx) {
            self.show_error(if self.dry_run {
                "请选择有效的 BIN / ELF 镜像，并填写互不重复的 4 KiB 对齐地址；离线检查无需串口。"
            } else {
                "请选择可烧写的 USB 下载口、有效的 BIN / ELF 镜像和互不重复的 4 KiB 对齐地址。"
            }
            .to_string());
            cx.notify();
            return;
        }
        let Some(port) = esp_flash_port(self.dry_run, self.esp_port_value(cx)) else {
            return;
        };
        let manifest = self.esp_manifest_path.clone();
        let (images, image_count) = if manifest.is_some() {
            (Vec::new(), self.esp_images.len())
        } else {
            let images = self
                .esp_images
                .iter()
                .map(|row| {
                    backend::esp::parse_offset(&row.offset.read(cx).value()).map(|offset| {
                        backend::esp::EspImage {
                            path: row.path.clone(),
                            offset,
                        }
                    })
                })
                .collect::<Result<Vec<_>, _>>();
            let Ok(images) = images else {
                return;
            };
            let count = images.len();
            (images, count)
        };
        let request = backend::esp::EspFlashRequest {
            port,
            images,
            manifest,
            baud: 115_200,
            elf_flash_mode: self.esp_elf_flash_mode,
            elf_flash_frequency: self.esp_elf_flash_frequency,
            verify: self.verify,
            chip_erase: self.chip_erase,
            reset_after_flash: self.esp_reset_after_flash,
        };
        let job = if self.dry_run {
            Job::Check { esp: true }
        } else {
            Job::Esp {
                port: request.port.clone(),
                images: image_count,
            }
        };
        self.begin_job(job, cx);
        self.logs.push(if self.dry_run {
            format!("开始 ESP 离线检查：{image_count} 个镜像（不连接、不擦写、不复位）")
        } else {
            format!(
                "开始 USB 烧写：{image_count} 个镜像 → {}（板子须已进入下载模式）",
                request.port
            )
        });
        if let Some(manifest) = &request.manifest {
            self.logs
                .push(format!("  flasher_args.json：{}", manifest.display()));
        } else {
            for image in &request.images {
                self.logs
                    .push(format!("  {} @ {:#X}", image.path.display(), image.offset));
            }
            if self.esp_images.iter().any(EspImageRow::is_elf) {
                self.logs.push(format!(
                    "  ELF 镜像头参数：Flash 模式 {} · 频率 {}（BIN 不受影响）",
                    self.esp_elf_flash_mode.label(),
                    self.esp_elf_flash_frequency.label()
                ));
            }
        }
        self.persist_current_settings(cx);

        let dry_run = self.dry_run;
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let mut emit = |event| {
                let _ = sender.send_blocking(UiEvent::Flash(event));
            };
            let result = backend::esp::flash_images(&request, dry_run, &mut emit);
            let _ = sender.send_blocking(UiEvent::FlashFinished(result));
        });
        cx.notify();
    }
}

fn manifest_image_configs(
    parsed: &backend::esp_manifest::ParsedFlasherArgs,
) -> Vec<config::EspImageConfig> {
    parsed
        .images
        .iter()
        .map(|image| config::EspImageConfig {
            path: image.path.clone(),
            offset: format!("{:#X}", image.offset),
            label: image.label.clone(),
            from_manifest: true,
        })
        .collect()
}

fn validate_selected_bins(selected: Vec<PathBuf>) -> (Vec<PathBuf>, Vec<String>) {
    let mut valid = Vec::with_capacity(selected.len());
    let mut errors = Vec::new();
    for path in selected {
        match backend::esp::validate_bin_path(&path) {
            Ok(_) => valid.push(path),
            Err(error) => errors.push(error),
        }
    }
    (valid, errors)
}

fn esp_flash_port(dry_run: bool, selected: Option<String>) -> Option<String> {
    // This sentinel reaches only the backend's offline branch, never persistence.
    if dry_run {
        Some("OFFLINE".to_string())
    } else {
        selected
    }
}

fn ensure_real_erase_allowed(dry_run: bool) -> Result<(), String> {
    if dry_run {
        Err("DRY RUN 模式禁止执行真实整片擦除。".to_string())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::{
        ensure_real_erase_allowed, esp_flash_port, manifest_image_configs, validate_selected_bins,
    };
    use anylink::backend::esp_manifest::{ManifestImage, ParsedFlasherArgs};

    #[::core::prelude::v1::test]
    fn esp_offline_check_does_not_require_a_hardware_port() {
        assert_eq!(esp_flash_port(true, None).as_deref(), Some("OFFLINE"));
        assert_eq!(
            esp_flash_port(true, Some("COM7".into())).as_deref(),
            Some("OFFLINE")
        );
    }

    #[::core::prelude::v1::test]
    fn esp_real_flash_requires_an_explicit_selection() {
        assert!(esp_flash_port(false, None).is_none());
        assert_eq!(
            esp_flash_port(false, Some("COM7".into())).as_deref(),
            Some("COM7")
        );
    }

    #[::core::prelude::v1::test]
    fn dry_run_rejects_real_erase_before_hardware_access() {
        assert!(
            ensure_real_erase_allowed(true)
                .unwrap_err()
                .contains("DRY RUN")
        );
        assert!(ensure_real_erase_allowed(false).is_ok());
    }

    #[::core::prelude::v1::test]
    fn manifest_configs_are_canonical_and_comparable_before_flashing() {
        let parsed = ParsedFlasherArgs {
            manifest: PathBuf::from("flasher_args.json"),
            images: vec![
                ManifestImage {
                    path: PathBuf::from("bootloader.bin"),
                    offset: 0x2000,
                    label: Some("bootloader".to_string()),
                    size: 16,
                },
                ManifestImage {
                    path: PathBuf::from("app.bin"),
                    offset: 0x20000,
                    label: Some("app".to_string()),
                    size: 32,
                },
            ],
            notes: Vec::new(),
        };

        let configs = manifest_image_configs(&parsed);
        assert_eq!(configs[0].offset, "0x2000");
        assert_eq!(configs[1].offset, "0x20000");
        assert!(configs.iter().all(|config| config.from_manifest));

        let mut changed = configs.clone();
        changed[1].path = PathBuf::from("new-app.bin");
        assert_ne!(configs, changed);
    }

    #[::core::prelude::v1::test]
    fn invalid_bin_selection_keeps_only_valid_images_for_atomic_replacement() {
        let directory =
            std::env::temp_dir().join(format!("anylink-app-selection-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let valid = directory.join("valid.bin");
        let empty = directory.join("empty.bin");
        fs::write(&valid, [1_u8; 8]).unwrap();
        fs::write(&empty, []).unwrap();

        let (validated, errors) = validate_selected_bins(vec![valid.clone(), empty]);
        assert_eq!(validated, vec![valid]);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("empty.bin"));

        let (validated, errors) = validate_selected_bins(vec![directory.join("missing.bin")]);
        assert!(validated.is_empty());
        assert_eq!(errors.len(), 1);

        let _ = fs::remove_dir_all(directory);
    }
}
