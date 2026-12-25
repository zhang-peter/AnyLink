pub mod esp;
pub mod esp_manifest;

use std::collections::BTreeSet;
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use probe_rs::config::Registry;
use probe_rs::flashing::{
    DownloadOptions, FileDownloadError, FlashLoader, FlashProgress, ImageLoader, ImageReader,
    ProgressEvent, build_loader, erase_all,
};
use probe_rs::probe::cmsisdap::CmsisDapFactory;
use probe_rs::probe::list::Lister;
use probe_rs::probe::stlink::StLinkFactory;
use probe_rs::probe::{DebugProbeInfo, Probe};
use probe_rs::{Architecture, Core, CoreStatus, CoreType, MemoryInterface, Permissions, Session};
use serde::{Deserialize, Serialize};

/// A stable identifier for a debug probe. USB enumeration order is not stable,
/// so selections are persisted by VID/PID, serial number and interface number.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeKey {
    pub vendor_id: u16,
    pub product_id: u16,
    pub serial_number: Option<String>,
    pub interface: Option<u8>,
}

impl ProbeKey {
    fn from_info(info: &DebugProbeInfo) -> Self {
        Self {
            vendor_id: info.vendor_id,
            product_id: info.product_id,
            serial_number: info.serial_number.clone(),
            interface: info.interface,
        }
    }

    fn matches(&self, info: &DebugProbeInfo) -> bool {
        if self.vendor_id != info.vendor_id
            || self.product_id != info.product_id
            || self.interface != info.interface
        {
            return false;
        }

        match (&self.serial_number, &info.serial_number) {
            (Some(expected), Some(actual)) => expected.eq_ignore_ascii_case(actual),
            (None, None) => true,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeFamily {
    CmsisDap,
    StLink,
}

impl ProbeFamily {
    pub fn label(self) -> &'static str {
        match self {
            Self::CmsisDap => "DAP-Link / CMSIS-DAP",
            Self::StLink => "ST-Link",
        }
    }

    fn from_info(info: &DebugProbeInfo) -> Option<Self> {
        if info.is_probe_type::<CmsisDapFactory>() {
            Some(Self::CmsisDap)
        } else if info.is_probe_type::<StLinkFactory>() {
            Some(Self::StLink)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeDescriptor {
    pub key: ProbeKey,
    pub name: String,
    pub probe_type: String,
    pub family: ProbeFamily,
}

impl ProbeDescriptor {
    pub fn detail(&self) -> String {
        let serial = self.key.serial_number.as_deref().unwrap_or("无序列号");
        format!(
            "{:04X}:{:04X} · {} · {}",
            self.key.vendor_id, self.key.product_id, serial, self.probe_type
        )
    }

    pub fn family_label(&self) -> &'static str {
        self.family.label()
    }
}

#[derive(Clone, Debug)]
pub struct FlashRequest {
    pub probe: ProbeKey,
    pub target: String,
    pub hex_path: PathBuf,
    pub verify: bool,
    pub chip_erase: bool,
    pub reset_after_flash: bool,
}

#[derive(Clone, Debug)]
pub struct EraseRequest {
    pub probe: ProbeKey,
    pub target: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlashOperation {
    Connect,
    Fill,
    Erase,
    Program,
    Verify,
    Finalize,
    Reset,
}

impl FlashOperation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connect => "连接设备",
            Self::Fill => "准备 Flash 数据",
            Self::Erase => "擦除 Flash",
            Self::Program => "写入 Flash",
            Self::Verify => "校验 Flash",
            Self::Finalize => "确认写入结果",
            Self::Reset => "复位设备",
        }
    }
}

impl From<probe_rs::flashing::ProgressOperation> for FlashOperation {
    fn from(value: probe_rs::flashing::ProgressOperation) -> Self {
        match value {
            probe_rs::flashing::ProgressOperation::Fill => Self::Fill,
            probe_rs::flashing::ProgressOperation::Erase => Self::Erase,
            probe_rs::flashing::ProgressOperation::Program => Self::Program,
            probe_rs::flashing::ProgressOperation::Verify => Self::Verify,
        }
    }
}

#[derive(Clone, Debug)]
pub struct FlashProgressUpdate {
    pub operation: FlashOperation,
    pub current: u64,
    pub total: Option<u64>,
}

impl FlashProgressUpdate {
    pub fn waiting(operation: FlashOperation) -> Self {
        Self {
            operation,
            current: 0,
            total: None,
        }
    }

    /// A missing total means the device only reports completion. Keep it
    /// indeterminate and reserve 100% for the last acknowledged unit.
    pub fn display_percent(&self) -> Option<u8> {
        self.total
            .filter(|&total| total > 0)
            .map(|total| (u128::from(self.current.min(total)) * 100 / u128::from(total)) as u8)
    }

    pub fn percent(&self) -> f32 {
        match self.total {
            Some(total) if total > 0 => {
                ((self.current.min(total) as f64 / total as f64) * 100.0) as f32
            }
            _ => 0.0,
        }
    }
}

#[derive(Clone, Debug)]
pub enum FlashEvent {
    Log(String),
    Progress(FlashProgressUpdate),
}

// probe-rs announces the sizes for all flash algorithms up front. A particular
// operation can occur more than once, and a chip erase may have no known size.
#[derive(Default)]
struct ProbeProgress {
    planned: Vec<FlashProgressUpdate>,
    active: Option<FlashProgressUpdate>,
}

impl ProbeProgress {
    fn take_step(&mut self, operation: FlashOperation) -> FlashProgressUpdate {
        self.active
            .take()
            .filter(|step| step.operation == operation)
            .or_else(|| {
                let index = self
                    .planned
                    .iter()
                    .position(|step| step.operation == operation)?;
                Some(self.planned.remove(index))
            })
            .unwrap_or_else(|| FlashProgressUpdate::waiting(operation))
    }

    fn event(&mut self, event: ProgressEvent, dry_run: bool) -> Option<FlashEvent> {
        let update = match event {
            ProgressEvent::FlashLayoutReady { flash_layout } => {
                let sectors: usize = flash_layout
                    .iter()
                    .map(|layout| layout.sectors().len())
                    .sum();
                let pages: usize = flash_layout.iter().map(|layout| layout.pages().len()).sum();
                return Some(FlashEvent::Log(format!(
                    "固件布局已就绪：{sectors} 个扇区，{pages} 个页"
                )));
            }
            ProgressEvent::AddProgressBar { operation, total } => {
                self.planned.push(FlashProgressUpdate {
                    operation: operation.into(),
                    current: 0,
                    total,
                });
                return None;
            }
            ProgressEvent::Started(operation) => {
                self.active = None;
                self.take_step(operation.into())
            }
            ProgressEvent::Progress {
                operation, size, ..
            } => {
                let mut step = self.take_step(operation.into());
                step.current = step.current.saturating_add(size);
                step
            }
            ProgressEvent::Finished(operation) => {
                let mut step = self.take_step(operation.into());
                if let Some(total) = step.total {
                    step.current = total;
                }
                return Some(FlashEvent::Progress(step));
            }
            ProgressEvent::Failed(operation) => {
                return (!dry_run).then(|| {
                    FlashEvent::Log(format!(
                        "{}操作报告失败。",
                        FlashOperation::from(operation).label()
                    ))
                });
            }
            ProgressEvent::DiagnosticMessage { message } => {
                return Some(FlashEvent::Log(format!("Flash 算法：{message}")));
            }
        };
        self.active = Some(update.clone());
        Some(FlashEvent::Progress(update))
    }
}

#[derive(Clone, Debug)]
pub struct FlashOutcome {
    pub target: String,
    pub file: PathBuf,
    pub file_size: u64,
    pub image_count: usize,
    pub verified: bool,
    pub chip_erase: bool,
    pub reset_after_flash: bool,
    pub elapsed: Duration,
    pub dry_run: bool,
}

#[derive(Clone, Debug)]
pub struct EraseOutcome {
    pub target: String,
    pub elapsed: Duration,
}

#[derive(Clone, Debug)]
pub struct TargetInfo {
    pub target: String,
    pub architecture: String,
    pub cores: String,
}

/// A memory region as reported by the connected chip.
#[derive(Clone, Debug)]
pub struct ChipMemoryRegion {
    pub name: String,
    pub start: u64,
    pub end: u64,
}

impl ChipMemoryRegion {
    pub fn size(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }
}

/// One core of the connected chip and its current run state.
#[derive(Clone, Debug)]
pub struct ChipCore {
    pub name: String,
    pub core_type: String,
    pub status: String,
}

/// Read-only description of the chip behind the selected debug probe.
#[derive(Clone, Debug)]
pub struct ChipInfo {
    pub target: String,
    pub architecture: String,
    pub cores: Vec<ChipCore>,
    pub flash: Vec<ChipMemoryRegion>,
    pub ram: Vec<ChipMemoryRegion>,
    pub device_id: Option<u16>,
    pub revision_id: Option<u16>,
    pub unique_id: Option<String>,
    pub voltage: Option<f32>,
    pub probe_name: String,
    pub probe_serial: Option<String>,
    pub elapsed: Duration,
}

impl ChipInfo {
    pub fn flash_bytes(&self) -> u64 {
        self.flash.iter().map(ChipMemoryRegion::size).sum()
    }

    pub fn ram_bytes(&self) -> u64 {
        self.ram.iter().map(ChipMemoryRegion::size).sum()
    }

    pub fn flash_summary(&self) -> String {
        region_summary(&self.flash, self.flash_bytes())
    }

    pub fn ram_summary(&self) -> String {
        region_summary(&self.ram, self.ram_bytes())
    }

    pub fn core_summary(&self) -> String {
        self.cores
            .iter()
            .map(|core| format!("{} · {} · {}", core.name, core.core_type, core.status))
            .collect::<Vec<_>>()
            .join("；")
    }
}

fn region_summary(regions: &[ChipMemoryRegion], total: u64) -> String {
    let Some(first) = regions.first() else {
        return "未定义".to_string();
    };
    let start = regions
        .iter()
        .map(|region| region.start)
        .min()
        .unwrap_or(first.start);
    let end = regions
        .iter()
        .map(|region| region.end)
        .max()
        .unwrap_or(first.end);
    if regions.len() == 1 {
        format!("{} · {start:#010X}–{end:#010X}", format_bytes(total))
    } else {
        format!(
            "{}（{} 个区域）· {start:#010X}–{end:#010X}",
            format_bytes(total),
            regions.len()
        )
    }
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

#[derive(Clone, Debug)]
pub struct HexInspection {
    pub file_size: u64,
    pub data_records: usize,
    pub data_bytes: u64,
    pub start_address: Option<u64>,
    pub end_address: Option<u64>,
}

pub fn list_supported_probes() -> Result<Vec<ProbeDescriptor>, String> {
    let probes = list_raw_probes()?;
    Ok(probes
        .iter()
        .filter_map(|info| {
            let family = ProbeFamily::from_info(info)?;
            Some(ProbeDescriptor {
                key: ProbeKey::from_info(info),
                name: info.identifier.clone(),
                probe_type: info.probe_type(),
                family,
            })
        })
        .collect())
}

fn list_raw_probes() -> Result<Vec<DebugProbeInfo>, String> {
    std::panic::catch_unwind(|| Lister::new().list_all()).map_err(|_| {
        "枚举 USB 调试器时发生内部错误。请拔出并重新连接 DAP-Link 后重试。".to_string()
    })
}

fn open_selected_probe(key: &ProbeKey) -> Result<Probe, String> {
    let probes = list_raw_probes()?;
    let info = probes
        .into_iter()
        .filter(|info| ProbeFamily::from_info(info).is_some())
        .find(|info| key.matches(info))
        .ok_or_else(|| {
            "未找到之前选择的调试器。请确认设备已连接，并点击“刷新设备”。".to_string()
        })?;

    info.open().map_err(|error| {
        format!("无法打开调试器：{error}\n请关闭其他调试/下载工具，并重新插拔调试器。")
    })
}

fn resolve_target(target: &str) -> Result<String, String> {
    let target = target.trim();
    if target.is_empty() {
        return Err("请选择或输入目标芯片型号。".to_string());
    }

    let registry = Registry::from_builtin_families();
    let resolved = registry.get_target_by_name(target).map_err(|error| {
        format!(
            "无法识别目标芯片“{target}”：{error}\n请在芯片搜索框中输入完整型号，例如 STM32H743ZI。"
        )
    })?;
    Ok(resolved.name)
}

fn attach(probe: Probe, target: &str) -> Result<probe_rs::Session, String> {
    probe
        .attach(target, Permissions::default())
        .map_err(|error| {
            format!(
                "连接目标芯片“{target}”失败：{error}\n请检查 SWD 接线、目标板供电以及所选芯片型号。"
            )
        })
}

/// Attach to a target without flashing anything. This is used by the hardware
/// self-check and is safe with respect to the firmware currently on the chip.
pub fn identify_target(key: &ProbeKey, target: &str) -> Result<TargetInfo, String> {
    let info = read_chip_info(key, target)?;
    let cores = info.core_summary();
    Ok(TargetInfo {
        target: info.target,
        architecture: info.architecture,
        cores,
    })
}

/// Connect to the selected target read-only and collect chip information.
///
/// The debug session is released before returning, so a later download is not
/// blocked and the target firmware is left untouched.
pub fn read_chip_info(key: &ProbeKey, target: &str) -> Result<ChipInfo, String> {
    let started = Instant::now();
    let target_name = resolve_target(target)?;

    let mut probe = open_selected_probe(key)?;
    let probe_name = probe.get_name();
    let voltage = probe.get_target_voltage().ok().flatten();

    let mut session = attach(probe, &target_name)?;
    let attached_target = session.target().name.clone();
    let architecture = architecture_label(session.target().architecture());
    let core_types: Vec<(String, CoreType)> = session
        .target()
        .cores
        .iter()
        .map(|core| (core.name.clone(), core.core_type))
        .collect();
    let flash = nvm_regions(&session);
    let ram = ram_regions(&session);

    let mut cores = Vec::with_capacity(core_types.len());
    for (index, (name, core_type)) in core_types.into_iter().enumerate() {
        let status = session
            .core(index)
            .ok()
            .and_then(|mut core| core.status().ok())
            .map_or_else(
                || "未知".to_string(),
                |status| core_status_label(&status).to_string(),
            );
        cores.push(ChipCore {
            name,
            core_type: core_type_label(core_type).to_string(),
            status,
        });
    }

    let (device_id, revision_id, unique_id) = stm32_identity(&mut session, &attached_target);

    Ok(ChipInfo {
        target: attached_target,
        architecture,
        cores,
        flash,
        ram,
        device_id,
        revision_id,
        unique_id,
        voltage,
        probe_name,
        probe_serial: key.serial_number.clone(),
        elapsed: started.elapsed(),
    })
}

fn architecture_label(architecture: Architecture) -> String {
    match architecture {
        Architecture::Arm => "ARM".to_string(),
        Architecture::Riscv => "RISC-V".to_string(),
        Architecture::Xtensa => "Xtensa".to_string(),
    }
}

fn core_status_label(status: &CoreStatus) -> &'static str {
    match status {
        CoreStatus::Running => "运行中",
        CoreStatus::Halted(_) => "已暂停",
        CoreStatus::LockedUp => "锁定",
        CoreStatus::Sleeping => "休眠",
        CoreStatus::Unknown => "未知",
    }
}

fn core_type_label(core_type: CoreType) -> &'static str {
    match core_type {
        CoreType::Armv6m => "ARMv6-M",
        CoreType::Armv7a => "ARMv7-A",
        CoreType::Armv7r => "ARMv7-R",
        CoreType::Armv7m => "ARMv7-M",
        CoreType::Armv7em => "ARMv7E-M",
        CoreType::Armv8a => "ARMv8-A",
        CoreType::Armv8m => "ARMv8-M",
        CoreType::Riscv => "RISC-V 32",
        CoreType::Riscv64 => "RISC-V 64",
        CoreType::Xtensa => "Xtensa",
    }
}

fn nvm_regions(session: &Session) -> Vec<ChipMemoryRegion> {
    session
        .target()
        .memory_map
        .iter()
        .filter_map(|region| {
            let region = region.as_nvm_region()?;
            if region.is_alias {
                return None;
            }
            Some(ChipMemoryRegion {
                name: region.name.clone().unwrap_or_else(|| "Flash".to_string()),
                start: region.range.start,
                end: region.range.end,
            })
        })
        .collect()
}

fn ram_regions(session: &Session) -> Vec<ChipMemoryRegion> {
    session
        .target()
        .memory_map
        .iter()
        .filter_map(|region| {
            let region = region.as_ram_region()?;
            if region.is_alias {
                return None;
            }
            Some(ChipMemoryRegion {
                name: region.name.clone().unwrap_or_else(|| "RAM".to_string()),
                start: region.range.start,
                end: region.range.end,
            })
        })
        .collect()
}

/// Registers used to read the STM32 identity words. The addresses differ per
/// family, so only families with known, stable addresses are listed.
#[derive(Clone, Copy)]
struct Stm32RegisterMap {
    dbgmcu_idcode: u64,
    unique_id: u64,
}

fn stm32_register_map(target_name: &str) -> Option<Stm32RegisterMap> {
    let family = target_name.strip_prefix("STM32")?.get(..2)?;
    let (dbgmcu_idcode, unique_id) = match family {
        "F0" => (0x4001_5800, 0x1FFF_F7AC),
        "F1" => (0xE004_2000, 0x1FFF_F7E8),
        "F2" => (0xE004_2000, 0x1FFF_7A10),
        "F3" => (0xE004_2000, 0x1FFF_F7AC),
        "F4" => (0xE004_2000, 0x1FFF_7A10),
        "F7" => (0xE004_2000, 0x1FF0_F420),
        "G0" => (0x4001_5800, 0x1FFF_7590),
        "G4" => (0xE004_2000, 0x1FFF_7590),
        "H7" => {
            if target_name.starts_with("STM32H7S") || target_name.starts_with("STM32H7R") {
                return None;
            }
            (0x5C00_1000, 0x1FF1_E800)
        }
        "L0" => (0x4001_5800, 0x1FF8_0050),
        "L1" => (0xE004_2000, 0x1FF8_0050),
        "L4" => (0xE004_2000, 0x1FFF_7590),
        "WB" => (0xE004_2000, 0x1FFF_7590),
        "WL" => (0xE004_2000, 0x1FFF_7590),
        _ => return None,
    };
    Some(Stm32RegisterMap {
        dbgmcu_idcode,
        unique_id,
    })
}

/// Read the STM32 device/revision ID and 96-bit unique ID. Every read is
/// optional: an unsupported or secured part simply reports no extra identity.
fn stm32_identity(
    session: &mut Session,
    target_name: &str,
) -> (Option<u16>, Option<u16>, Option<String>) {
    let Some(registers) = stm32_register_map(target_name) else {
        return (None, None, None);
    };
    let Ok(mut core) = session.core(0) else {
        return (None, None, None);
    };

    let idcode = core.read_word_32(registers.dbgmcu_idcode).ok();
    let device_id = idcode.map(|code| (code & 0x0FFF) as u16);
    let revision_id = idcode.map(|code| ((code >> 16) & 0xFFFF) as u16);
    let unique_id = read_unique_id(&mut core, registers.unique_id);

    (device_id, revision_id, unique_id)
}

fn read_unique_id(core: &mut Core<'_>, base: u64) -> Option<String> {
    let mut words = [0_u32; 3];
    for (index, word) in words.iter_mut().enumerate() {
        *word = core.read_word_32(base + index as u64 * 4).ok()?;
    }
    Some(format!("{:08X}{:08X}{:08X}", words[0], words[1], words[2]))
}

pub fn all_target_names() -> Vec<String> {
    let registry = Registry::from_builtin_families();
    let mut names = BTreeSet::new();
    for family in registry.families() {
        for chip in &family.variants {
            for package in chip.package_variants() {
                names.insert(package.clone());
            }
        }
    }
    names.into_iter().collect()
}

/// Return up to `limit` useful target-name suggestions. Prefix matches rank
/// before substring matches, and the ordering inside each group is stable.
pub fn suggest_targets(catalog: &[String], query: &str, limit: usize) -> Vec<String> {
    let query = query.trim().to_ascii_lowercase();
    if query.is_empty() || limit == 0 {
        return Vec::new();
    }

    let mut prefix_matches = Vec::new();
    let mut contains_matches = Vec::new();
    for name in catalog {
        let lower = name.to_ascii_lowercase();
        if lower.starts_with(&query) {
            prefix_matches.push(name.clone());
        } else if lower.contains(&query) {
            contains_matches.push(name.clone());
        }
    }

    prefix_matches.extend(contains_matches);
    prefix_matches.truncate(limit);
    prefix_matches
}

pub fn validate_hex_path(path: &Path) -> Result<u64, String> {
    let extension = path.extension().and_then(|ext| ext.to_str());
    if !extension.is_some_and(|ext| ext.eq_ignore_ascii_case("hex")) {
        return Err("仅支持 Intel HEX 文件（扩展名 .hex）。".to_string());
    }

    let metadata = std::fs::metadata(path)
        .map_err(|error| format!("无法读取 HEX 文件“{}”：{error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("所选路径不是文件：{}", path.display()));
    }
    if metadata.len() == 0 {
        return Err("HEX 文件为空。".to_string());
    }

    Ok(metadata.len())
}

/// Flash an Intel HEX file. `emit` receives log lines and progress updates.
/// `dry_run` parses and lays out the image without erasing or programming.
/// Parse and validate an Intel HEX file without connecting to hardware.
///
/// This accepts the same tolerant line-ending/blank-line input as the download
/// path, so validation and flashing always agree about whether a file is valid.
pub fn inspect_hex_file(path: &Path) -> Result<HexInspection, String> {
    let file_size = validate_hex_path(path)?;
    let bytes = std::fs::read(path).map_err(|error| format!("无法读取 HEX 文件：{error}"))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|error| format!("HEX 文件不是有效的 UTF-8/ASCII 文本：{error}"))?;
    let normalized = normalize_hex_text(text);

    let mut base_address = 0_u64;
    let mut data_records = 0;
    let mut data_bytes = 0_u64;
    let mut start_address: Option<u64> = None;
    let mut end_address: Option<u64> = None;

    for (index, record) in ihex::Reader::new(&normalized).enumerate() {
        let record =
            record.map_err(|error| format!("Intel HEX 记录 #{} 解析失败：{error}", index + 1))?;
        match record {
            ihex::Record::Data { offset, value } => {
                let address = base_address + offset as u64;
                data_records += 1;
                data_bytes += value.len() as u64;
                start_address = Some(start_address.map_or(address, |current| current.min(address)));
                let end = address + value.len() as u64;
                end_address = Some(end_address.map_or(end, |current| current.max(end)));
            }
            ihex::Record::ExtendedSegmentAddress(address) => {
                base_address = (address as u64) * 16;
            }
            ihex::Record::ExtendedLinearAddress(address) => {
                base_address = (address as u64) << 16;
            }
            ihex::Record::EndOfFile
            | ihex::Record::StartSegmentAddress { .. }
            | ihex::Record::StartLinearAddress(_) => {}
        }
    }

    if data_records == 0 {
        return Err("HEX 文件中没有可下载的数据记录。".to_string());
    }

    Ok(HexInspection {
        file_size,
        data_records,
        data_bytes,
        start_address,
        end_address,
    })
}

#[derive(Clone, Copy)]
struct TolerantHexLoader;

impl ImageLoader for TolerantHexLoader {
    fn load(
        &self,
        flash_loader: &mut FlashLoader,
        _session: &mut Session,
        file: &mut dyn ImageReader,
    ) -> Result<(), FileDownloadError> {
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let text = std::str::from_utf8(&bytes).map_err(|error| {
            FileDownloadError::ImageFormatSpecific {
                format: "Intel HEX".to_string(),
                source: Box::new(error),
            }
        })?;
        let normalized = normalize_hex_text(text);
        let mut base_address = 0_u64;

        for record in ihex::Reader::new(&normalized) {
            match record? {
                ihex::Record::Data { offset, value } => {
                    flash_loader.add_data(base_address + offset as u64, &value)?;
                }
                ihex::Record::ExtendedSegmentAddress(address) => {
                    base_address = (address as u64) * 16;
                }
                ihex::Record::ExtendedLinearAddress(address) => {
                    base_address = (address as u64) << 16;
                }
                ihex::Record::EndOfFile
                | ihex::Record::StartSegmentAddress { .. }
                | ihex::Record::StartLinearAddress(_) => {}
            }
        }

        Ok(())
    }
}

fn normalize_hex_text(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut normalized = String::with_capacity(text.len());

    for line in text.replace('\r', "\n").lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        normalized.push_str(line);
        normalized.push('\n');
    }

    normalized
}

pub fn flash_hex(
    request: &FlashRequest,
    dry_run: bool,
    emit: &mut impl FnMut(FlashEvent),
) -> Result<FlashOutcome, String> {
    let started = Instant::now();
    let inspection = inspect_hex_file(&request.hex_path)?;
    let file_size = inspection.file_size;
    let target = resolve_target(&request.target)?;

    emit(FlashEvent::Log(format!(
        "HEX 文件：{}（{} 字节）",
        request.hex_path.display(),
        file_size
    )));
    let address_range = match (inspection.start_address, inspection.end_address) {
        (Some(start), Some(end)) => format!("{start:#010X}–{end:#010X}"),
        _ => "未知".to_string(),
    };
    emit(FlashEvent::Log(format!(
        "HEX 校验通过：{} 条数据记录，{} 字节，地址 {}",
        inspection.data_records, inspection.data_bytes, address_range
    )));
    emit(FlashEvent::Log(format!("目标芯片：{target}")));

    emit(FlashEvent::Progress(FlashProgressUpdate::waiting(
        FlashOperation::Connect,
    )));
    let probe = open_selected_probe(&request.probe)?;
    emit(FlashEvent::Log(format!(
        "已打开调试器（{:04X}:{:04X}）",
        request.probe.vendor_id, request.probe.product_id
    )));

    let mut session = attach(probe, &target)?;
    let attached_target = session.target().name.clone();
    emit(FlashEvent::Log(format!(
        "已连接目标：{attached_target} / {:?}",
        session.architecture()
    )));

    let loader = build_loader(&mut session, &request.hex_path, TolerantHexLoader, None)
        .map_err(|error| format!("解析 HEX 失败：{error}"))?;
    let nvm_ranges: Vec<Range<u64>> = session
        .target()
        .memory_map
        .iter()
        .filter_map(|region| region.as_nvm_region())
        .map(|region| region.range.clone())
        .collect();
    let flash_bytes = overlapping_bytes(
        loader.data().map(|(address, data)| (address, data.len())),
        &nvm_ranges,
    );
    if flash_bytes == 0 {
        return Err(
            "HEX 中没有数据落在目标 Flash 区域，已停止操作。\n请检查 HEX 是否包含正确的扩展线性地址记录，例如 STM32 常见的 :020000040800F2。"
                .to_string(),
        );
    }
    emit(FlashEvent::Log(format!(
        "HEX 中有 {flash_bytes} 字节位于目标 Flash"
    )));

    emit(FlashEvent::Log(if request.chip_erase {
        "擦除模式：整片擦除（将删除目标芯片全部 Flash）".to_string()
    } else {
        "擦除模式：仅擦除固件覆盖的必要 Flash 扇区".to_string()
    }));
    emit(FlashEvent::Log(if dry_run {
        "开始 DRY RUN：只解析固件并检查 Flash 布局，不擦除、不写入。".to_string()
    } else {
        "开始下载固件。".to_string()
    }));

    let download_result = {
        let mut progress = ProbeProgress::default();
        let mut options = DownloadOptions::default();
        options.verify = request.verify && !dry_run;
        options.do_chip_erase = request.chip_erase;
        options.keep_unwritten_bytes = false;
        options.dry_run = dry_run;

        options.progress = FlashProgress::new(|event| {
            if let Some(event) = progress.event(event, dry_run) {
                emit(event);
            }
        });

        loader.commit(&mut session, options)
    };

    download_result.map_err(|error| {
        format!(
            "下载失败：{error}\n请检查 HEX 文件是否完整、芯片型号是否正确、下载地址是否在 Flash 范围内。"
        )
    })?;

    let verified = request.verify && !dry_run;
    let mut reset_after_flash = false;
    let write_status = if verified {
        "固件写入并校验完成"
    } else {
        "固件写入完成（未启用校验）"
    };

    if request.reset_after_flash && !dry_run {
        emit(FlashEvent::Progress(FlashProgressUpdate::waiting(
            FlashOperation::Reset,
        )));
        emit(FlashEvent::Log(
            "下载完成，正在复位目标并开始运行……".to_string(),
        ));
        let mut core = session
            .core(0)
            .map_err(|error| format!("{write_status}，但无法访问目标核心：{error}"))?;
        core.reset().map_err(|error| {
            format!("{write_status}，但复位运行失败：{error}\n目标可能仍处于暂停状态。")
        })?;
        reset_after_flash = true;
    }

    emit(FlashEvent::Log(if dry_run {
        "DRY RUN 完成，未修改目标 Flash。".to_string()
    } else if reset_after_flash {
        format!("{write_status}，目标已复位运行。")
    } else {
        format!("{write_status}，目标保持暂停。")
    }));

    Ok(FlashOutcome {
        target: attached_target,
        file: request.hex_path.clone(),
        file_size,
        image_count: 1,
        verified,
        chip_erase: request.chip_erase,
        reset_after_flash,
        elapsed: started.elapsed(),
        dry_run,
    })
}

pub fn erase_chip(
    request: &EraseRequest,
    emit: &mut impl FnMut(FlashEvent),
) -> Result<EraseOutcome, String> {
    let started = Instant::now();
    let target = resolve_target(&request.target)?;
    emit(FlashEvent::Log(format!("目标芯片：{target}")));

    let probe = open_selected_probe(&request.probe)?;
    emit(FlashEvent::Log(format!(
        "已打开调试器（{:04X}:{:04X}）",
        request.probe.vendor_id, request.probe.product_id
    )));

    let mut session = attach(probe, &target)?;
    let attached_target = session.target().name.clone();
    emit(FlashEvent::Log(format!(
        "已连接目标：{attached_target} / {:?}",
        session.architecture()
    )));
    emit(FlashEvent::Log(
        "开始整片擦除，仅擦除、不下载固件……".to_string(),
    ));
    emit(FlashEvent::Progress(FlashProgressUpdate::waiting(
        FlashOperation::Erase,
    )));

    let erase_result = {
        let mut stages = ProbeProgress::default();
        let mut progress = FlashProgress::new(|event| {
            if let Some(event) = stages.event(event, false) {
                emit(event);
            }
        });
        erase_all(&mut session, &mut progress, false)
    };
    erase_result
        .map_err(|error| format!("整片擦除失败：{error}\n请检查目标供电、调试接线及芯片型号。"))?;

    emit(FlashEvent::Log("整片擦除完成。".to_string()));
    Ok(EraseOutcome {
        target: attached_target,
        elapsed: started.elapsed(),
    })
}

fn overlapping_bytes(chunks: impl Iterator<Item = (u64, usize)>, nvm_ranges: &[Range<u64>]) -> u64 {
    chunks
        .map(|(address, length)| {
            let end = address.saturating_add(length as u64);
            nvm_ranges
                .iter()
                .map(|range| {
                    let start = address.max(range.start);
                    let end = end.min(range.end);
                    end.saturating_sub(start)
                })
                .sum::<u64>()
        })
        .sum()
}

impl fmt::Display for FlashOperation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_progress_uses_the_announced_size_of_each_started_step() {
        use probe_rs::flashing::ProgressOperation::{Erase, Program, Verify};

        let mut steps = ProbeProgress::default();
        let plan = [
            (Erase, None),
            (Program, Some(8192)),
            (Verify, Some(8192)),
            (Program, Some(512)),
            (Verify, Some(512)),
        ];
        for (operation, total) in plan {
            assert!(
                steps
                    .event(ProgressEvent::AddProgressBar { operation, total }, false)
                    .is_none()
            );
        }

        let mut next = |event| match steps.event(event, false) {
            Some(FlashEvent::Progress(update)) => update,
            other => panic!("expected a progress update, got {other:?}"),
        };
        for (operation, total) in plan {
            let start = next(ProgressEvent::Started(operation));
            assert_eq!(start.operation, operation.into());
            assert_eq!(start.current, 0);
            assert_eq!(start.total, total);
            for current in [128, 256] {
                let update = next(ProgressEvent::Progress {
                    operation,
                    size: 128,
                    time: Duration::ZERO,
                });
                assert_eq!(update.current, current);
                assert_eq!(update.total, total);
            }
            let end = next(ProgressEvent::Finished(operation));
            assert_eq!(end.display_percent(), total.map(|_| 100));
        }
    }

    #[test]
    fn suggestions_prefer_prefix_and_respect_limit() {
        let catalog = vec![
            "STM32F103C8".to_string(),
            "STM32H743ZI".to_string(),
            "NUCLEO-STM32H743ZI".to_string(),
            "STM32H743VI".to_string(),
        ];

        assert_eq!(
            suggest_targets(&catalog, "STM32H743", 2),
            vec!["STM32H743ZI".to_string(), "STM32H743VI".to_string()]
        );
        assert_eq!(
            suggest_targets(&catalog, "h743zi", 10),
            vec!["STM32H743ZI".to_string(), "NUCLEO-STM32H743ZI".to_string()]
        );
    }

    #[test]
    fn suggestions_are_empty_without_a_query() {
        let catalog = vec!["STM32H743ZI".to_string()];
        assert!(suggest_targets(&catalog, "", 10).is_empty());
        assert!(suggest_targets(&catalog, "   ", 10).is_empty());
    }

    #[test]
    fn rejects_non_hex_and_missing_files() {
        let non_hex = Path::new("firmware.bin");
        assert!(validate_hex_path(non_hex).unwrap_err().contains(".hex"));

        let missing = Path::new("definitely-missing-firmware.hex");
        assert!(validate_hex_path(missing).unwrap_err().contains("无法读取"));
    }

    #[test]
    fn normalizes_double_cr_blank_lines_and_bom() {
        let input =
            "\u{feff}:020000040800F2\r\r\n\r\n  :0400000000000224D6  \r\r\n\r\n:00000001FF\r\r\n";
        let normalized = normalize_hex_text(input);
        assert_eq!(
            normalized,
            ":020000040800F2\n:0400000000000224D6\n:00000001FF\n"
        );

        let records: Vec<ihex::Record> = ihex::Reader::new(&normalized)
            .collect::<Result<_, _>>()
            .expect("normalized records parse");
        assert_eq!(records.len(), 3);
    }

    #[test]
    fn recognizes_cmsis_dap_and_stlink_probe_families() {
        let cmsis = DebugProbeInfo::new(
            "DAPLink CMSIS-DAP",
            0x0D28,
            0x0204,
            Some("dap-serial".to_string()),
            &CmsisDapFactory,
            Some(3),
            false,
        );
        let stlink = DebugProbeInfo::new(
            "ST-Link V3",
            0x0483,
            0x374E,
            Some("stlink-serial".to_string()),
            &StLinkFactory,
            None,
            false,
        );

        assert_eq!(ProbeFamily::from_info(&cmsis), Some(ProbeFamily::CmsisDap));
        assert_eq!(ProbeFamily::from_info(&stlink), Some(ProbeFamily::StLink));
    }

    #[test]
    fn counts_only_bytes_inside_nvm_regions() {
        let nvm = vec![0x0800_0000..0x0810_0000, 0x0810_0000..0x0820_0000];
        let chunks = vec![
            (0x0000_0000, 16),
            (0x0800_0000, 8),
            (0x080F_FFFC, 8),
            (0x081F_FFFF, 1),
            (0x0820_0000, 16),
        ];
        assert_eq!(overlapping_bytes(chunks.into_iter(), &nvm), 17);
    }

    #[test]
    fn zero_overlap_means_the_hex_is_not_flashable() {
        let nvm = vec![0x0800_0000..0x0810_0000, 0x0810_0000..0x0820_0000];
        let chunks = vec![(0x0000_0000, 258)];
        assert_eq!(overlapping_bytes(chunks.into_iter(), &nvm), 0);
    }

    #[test]
    fn progress_percent_is_clamped() {
        let update = FlashProgressUpdate {
            operation: FlashOperation::Program,
            current: 150,
            total: Some(100),
        };
        assert_eq!(update.percent(), 100.0);
        assert_eq!(update.display_percent(), Some(100));

        let unknown_total = FlashProgressUpdate {
            operation: FlashOperation::Program,
            current: 50,
            total: None,
        };
        assert_eq!(unknown_total.percent(), 0.0);
        assert_eq!(unknown_total.display_percent(), None);
    }

    #[test]
    fn display_percentage_requires_a_known_total_and_a_real_last_unit() {
        let mut update = FlashProgressUpdate::waiting(FlashOperation::Verify);
        assert_eq!(update.display_percent(), None);
        update.total = Some(0);
        assert_eq!(update.display_percent(), None);
        update.total = Some(1000);
        update.current = 999;
        assert_eq!(update.display_percent(), Some(99));
        update.current = 1000;
        assert_eq!(update.display_percent(), Some(100));
    }

    #[test]
    fn stm32_register_map_covers_known_families_only() {
        let h7 = stm32_register_map("STM32H743ZI").expect("H7 register map");
        assert_eq!(h7.dbgmcu_idcode, 0x5C00_1000);
        assert_eq!(h7.unique_id, 0x1FF1_E800);

        let g4 = stm32_register_map("STM32G491RE").expect("G4 register map");
        assert_eq!(g4.dbgmcu_idcode, 0xE004_2000);
        assert_eq!(g4.unique_id, 0x1FFF_7590);

        assert!(stm32_register_map("STM32H7S7").is_none());
        assert!(stm32_register_map("nRF52840_xxAA").is_none());
    }

    #[test]
    fn region_summary_reports_capacity_and_range() {
        let single = vec![ChipMemoryRegion {
            name: "FLASH".to_string(),
            start: 0x0800_0000,
            end: 0x0810_0000,
        }];
        assert_eq!(
            region_summary(&single, 0x10_0000),
            "1.00 MiB · 0x08000000–0x08100000"
        );

        let split = vec![
            ChipMemoryRegion {
                name: "BANK1".to_string(),
                start: 0x0800_0000,
                end: 0x0810_0000,
            },
            ChipMemoryRegion {
                name: "BANK2".to_string(),
                start: 0x0810_0000,
                end: 0x0820_0000,
            },
        ];
        assert_eq!(
            region_summary(&split, 0x20_0000),
            "2.00 MiB（2 个区域）· 0x08000000–0x08200000"
        );

        assert_eq!(region_summary(&[], 0), "未定义");
    }
}
