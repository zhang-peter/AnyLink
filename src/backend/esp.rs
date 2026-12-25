//! ESP USB serial flashing. The board must already be in download mode.
//!
//! No automatic DTR/RTS boot-entry sequence is sent. Opening/closing a native
//! serial port can still change modem lines in the OS/driver (notably on Linux).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use espflash::command::{Command, CommandResponseValue, CommandType};
use espflash::connection::{Connection, ResetAfterOperation, ResetBeforeOperation};
use espflash::flasher::{FlashData, FlashFrequency, FlashMode, FlashSettings, FlashSize, Flasher};
use espflash::image_format::idf::{IdfBootloaderFormat, check_idf_bootloader};
use espflash::image_format::{Metadata, Segment};
use espflash::target::{Chip, ProgressCallbacks, XtalFrequency};
use object::{Object, ObjectSection, ObjectSymbol};
use serde::{Deserialize, Serialize};
use serialport::{SerialPortType, UsbPortInfo};

use super::{FlashEvent, FlashOperation, FlashOutcome, FlashProgressUpdate};

const SECTOR_SIZE: u64 = 4096;
const CONNECT_BAUD: u32 = 115_200;
const ADDRESS_SPACE: u64 = 1_u64 << 32;
const ESPRESSIF_VENDOR_ID: u16 = 0x303A;
const ESP32S31_USB_OTG_DOWNLOAD_PID: u16 = 0x0020;
const ESP32S31_RUNTIME_PID: u16 = 0x4004;
const IDF_APP_DESCRIPTOR_SIZE: usize = 0x100;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum EspElfFlashMode {
    #[default]
    Dio,
    Dout,
    Qio,
    Qout,
}

impl EspElfFlashMode {
    pub const ALL: [Self; 4] = [Self::Dio, Self::Dout, Self::Qio, Self::Qout];

    pub fn label(self) -> &'static str {
        match self {
            Self::Dio => "DIO",
            Self::Dout => "DOUT",
            Self::Qio => "QIO",
            Self::Qout => "QOUT",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "dio" => Ok(Self::Dio),
            "dout" => Ok(Self::Dout),
            "qio" => Ok(Self::Qio),
            "qout" => Ok(Self::Qout),
            _ => Err(format!(
                "无效的 ELF Flash 模式“{value}”；支持 dio、dout、qio、qout。"
            )),
        }
    }

    fn to_espflash(self) -> FlashMode {
        match self {
            Self::Dio => FlashMode::Dio,
            Self::Dout => FlashMode::Dout,
            Self::Qio => FlashMode::Qio,
            Self::Qout => FlashMode::Qout,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum EspElfFlashFrequency {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "12m")]
    Mhz12,
    #[serde(rename = "15m")]
    Mhz15,
    #[serde(rename = "16m")]
    Mhz16,
    #[serde(rename = "20m")]
    Mhz20,
    #[serde(rename = "24m")]
    Mhz24,
    #[serde(rename = "26m")]
    Mhz26,
    #[serde(rename = "30m")]
    Mhz30,
    #[serde(rename = "40m")]
    Mhz40,
    #[serde(rename = "48m")]
    Mhz48,
    #[serde(rename = "60m")]
    Mhz60,
    #[serde(rename = "80m")]
    Mhz80,
}

impl EspElfFlashFrequency {
    pub const ALL: [Self; 12] = [
        Self::Auto,
        Self::Mhz12,
        Self::Mhz15,
        Self::Mhz16,
        Self::Mhz20,
        Self::Mhz24,
        Self::Mhz26,
        Self::Mhz30,
        Self::Mhz40,
        Self::Mhz48,
        Self::Mhz60,
        Self::Mhz80,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动（芯片默认）",
            Self::Mhz12 => "12 MHz",
            Self::Mhz15 => "15 MHz",
            Self::Mhz16 => "16 MHz",
            Self::Mhz20 => "20 MHz",
            Self::Mhz24 => "24 MHz",
            Self::Mhz26 => "26 MHz",
            Self::Mhz30 => "30 MHz",
            Self::Mhz40 => "40 MHz",
            Self::Mhz48 => "48 MHz",
            Self::Mhz60 => "60 MHz",
            Self::Mhz80 => "80 MHz",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        let normalized: String = value
            .trim()
            .chars()
            .filter(|character| !character.is_ascii_whitespace())
            .map(|character| character.to_ascii_lowercase())
            .collect();
        match normalized.as_str() {
            "auto" => Ok(Self::Auto),
            "12m" | "12mhz" => Ok(Self::Mhz12),
            "15m" | "15mhz" => Ok(Self::Mhz15),
            "16m" | "16mhz" => Ok(Self::Mhz16),
            "20m" | "20mhz" => Ok(Self::Mhz20),
            "24m" | "24mhz" => Ok(Self::Mhz24),
            "26m" | "26mhz" => Ok(Self::Mhz26),
            "30m" | "30mhz" => Ok(Self::Mhz30),
            "40m" | "40mhz" => Ok(Self::Mhz40),
            "48m" | "48mhz" => Ok(Self::Mhz48),
            "60m" | "60mhz" => Ok(Self::Mhz60),
            "80m" | "80mhz" => Ok(Self::Mhz80),
            _ => Err(format!(
                "无效的 ELF Flash 频率“{value}”；支持 auto、12m、15m、16m、20m、24m、26m、30m、40m、48m、60m、80m。"
            )),
        }
    }

    fn resolve(self, chip: Chip) -> FlashFrequency {
        match self {
            Self::Auto => chip.default_flash_frequency(),
            Self::Mhz12 => FlashFrequency::_12Mhz,
            Self::Mhz15 => FlashFrequency::_15Mhz,
            Self::Mhz16 => FlashFrequency::_16Mhz,
            Self::Mhz20 => FlashFrequency::_20Mhz,
            Self::Mhz24 => FlashFrequency::_24Mhz,
            Self::Mhz26 => FlashFrequency::_26Mhz,
            Self::Mhz30 => FlashFrequency::_30Mhz,
            Self::Mhz40 => FlashFrequency::_40Mhz,
            Self::Mhz48 => FlashFrequency::_48Mhz,
            Self::Mhz60 => FlashFrequency::_60Mhz,
            Self::Mhz80 => FlashFrequency::_80Mhz,
        }
    }

    pub fn resolved_label(self, chip: Chip) -> String {
        match self {
            Self::Auto => format!("自动（{} 默认）", chip.default_flash_frequency()),
            _ => self.label().to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EspPortKey {
    pub vid: u16,
    pub pid: u16,
    pub serial_number: Option<String>,
    pub interface: Option<u8>,
}

impl EspPortKey {
    fn from_usb_info(info: &UsbPortInfo) -> Self {
        Self {
            vid: info.vid,
            pid: info.pid,
            serial_number: info.serial_number.clone(),
            interface: info.interface,
        }
    }

    pub fn matches(&self, other: &Self) -> bool {
        self.vid == other.vid
            && self.pid == other.pid
            && self.interface == other.interface
            && match (&self.serial_number, &other.serial_number) {
                (Some(left), Some(right))
                    if !left.trim().is_empty() && !right.trim().is_empty() =>
                {
                    left.eq_ignore_ascii_case(right)
                }
                _ => false,
            }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EspPortState {
    DownloadReady,
    NotInDownloadMode,
    RuntimeOnly,
    NotProbed,
    Unavailable(String),
}

impl EspPortState {
    pub fn summary(&self) -> &'static str {
        match self {
            Self::DownloadReady => "下载握手通过，已自动优先",
            Self::NotInDownloadMode => "未响应下载握手，可能仍在运行固件",
            Self::RuntimeOnly => "ESP32-S31 运行态接口，非下载口",
            Self::NotProbed => "USB 转串口桥，未自动探测，请手动确认",
            Self::Unavailable(_) => "无法打开串口或握手失败",
        }
    }

    fn priority(&self) -> u8 {
        match self {
            Self::DownloadReady => 0,
            Self::NotProbed => 1,
            Self::Unavailable(_) => 2,
            Self::NotInDownloadMode => 3,
            Self::RuntimeOnly => 4,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EspPort {
    pub port_name: String,
    pub description: String,
    pub key: EspPortKey,
    pub state: EspPortState,
}

impl EspPort {
    pub fn is_s31_usb_otg(&self) -> bool {
        is_s31_otg_port(self.key.vid, self.key.pid)
    }

    pub fn status_detail(&self) -> String {
        match &self.state {
            EspPortState::Unavailable(reason) => format!("{}：{reason}", self.state.summary()),
            _ => self.state.summary().to_string(),
        }
    }

    pub fn is_runtime_only(&self) -> bool {
        self.state == EspPortState::RuntimeOnly
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EspImage {
    pub path: PathBuf,
    pub offset: u32,
}

#[derive(Clone, Debug)]
pub struct EspFlashRequest {
    pub port: String,
    pub images: Vec<EspImage>,
    pub manifest: Option<PathBuf>,
    pub baud: u32,
    pub elf_flash_mode: EspElfFlashMode,
    pub elf_flash_frequency: EspElfFlashFrequency,
    pub verify: bool,
    pub chip_erase: bool,
    pub reset_after_flash: bool,
}

/// Enumerate all USB serial ports, without restricting the USB vendor ID.
pub fn list_ports() -> Result<Vec<EspPort>, String> {
    Ok(usb_ports()?
        .into_iter()
        .map(|(port_name, info)| make_port(port_name, &info))
        .collect())
}

fn make_port(port_name: String, info: &UsbPortInfo) -> EspPort {
    let mut details = Vec::new();
    if let Some(product) = info
        .product
        .clone()
        .filter(|value| !value.trim().is_empty())
    {
        details.push(product);
    }
    if let Some(manufacturer) = info
        .manufacturer
        .clone()
        .filter(|value| !value.trim().is_empty())
    {
        details.push(manufacturer);
    }
    details.push(format!("USB {:04X}:{:04X}", info.vid, info.pid));
    if let Some(serial) = info
        .serial_number
        .clone()
        .filter(|value| !value.trim().is_empty())
    {
        details.push(format!("SN {serial}"));
    }
    let state = passive_port_state(info.vid, info.pid);
    EspPort {
        port_name,
        description: details.join(" · "),
        key: EspPortKey::from_usb_info(info),
        state,
    }
}

fn passive_port_state(vid: u16, pid: u16) -> EspPortState {
    if vid == ESPRESSIF_VENDOR_ID && pid == ESP32S31_RUNTIME_PID {
        EspPortState::RuntimeOnly
    } else {
        EspPortState::NotProbed
    }
}

fn should_probe_download(vid: u16, pid: u16) -> bool {
    vid == ESPRESSIF_VENDOR_ID && pid != ESP32S31_RUNTIME_PID
}

fn is_s31_otg_port(vid: u16, pid: u16) -> bool {
    vid == ESPRESSIF_VENDOR_ID && pid == ESP32S31_USB_OTG_DOWNLOAD_PID
}

/// Enumerate ports and perform a single bounded SYNC handshake on native
/// Espressif candidates. USB-UART bridges are never opened automatically.
pub fn detect_ports() -> Result<Vec<EspPort>, String> {
    let raw = usb_ports()?;
    let mut ports = Vec::with_capacity(raw.len());
    for (port_name, info) in raw {
        let mut port = make_port(port_name, &info);
        if should_probe_download(info.vid, info.pid) {
            port.state = match probe_download_mode(&port.port_name, &info) {
                Ok(true) => EspPortState::DownloadReady,
                Ok(false) => EspPortState::NotInDownloadMode,
                Err(error) => EspPortState::Unavailable(error),
            };
        }
        ports.push(port);
    }
    ports.sort_by(|left, right| {
        left.state
            .priority()
            .cmp(&right.state.priority())
            .then_with(|| {
                left.port_name
                    .to_ascii_lowercase()
                    .cmp(&right.port_name.to_ascii_lowercase())
            })
            .then_with(|| left.port_name.cmp(&right.port_name))
    });
    Ok(ports)
}

fn probe_download_mode(port_name: &str, usb_info: &UsbPortInfo) -> Result<bool, String> {
    let serial = serialport::new(port_name, CONNECT_BAUD)
        .timeout(Duration::from_millis(450))
        .flow_control(serialport::FlowControl::None)
        .preserve_dtr_on_open()
        .open_native()
        .map_err(|error| format!("无法打开：{error}"))?;
    let mut connection = Connection::new(
        serial,
        usb_info.clone(),
        ResetAfterOperation::NoResetNoStub,
        ResetBeforeOperation::NoReset,
        CONNECT_BAUD,
    );
    let response = connection
        .with_timeout(Duration::from_millis(450), |connection| {
            connection.write_command(Command::Sync)?;
            connection.flush()?;
            connection.read_response_for_command(CommandType::Sync)
        })
        .map_err(|error| error_chain(&error))?;
    Ok(matches!(
        response,
        Some(response)
            if response.return_op == CommandType::Sync as u8 && response.status == 0
    ))
}

/// Choose a safe preselection without guessing among multiple target devices.
pub fn recommended_port(ports: &[EspPort], last_key: Option<&EspPortKey>) -> Option<String> {
    if let Some(last_key) = last_key {
        let matching: Vec<_> = ports
            .iter()
            .filter(|port| !port.is_runtime_only() && port.key.matches(last_key))
            .collect();
        if matching.len() == 1 {
            return Some(matching[0].port_name.clone());
        }
    }

    let ready: Vec<_> = ports
        .iter()
        .filter(|port| port.state == EspPortState::DownloadReady)
        .collect();
    if ready.len() == 1 {
        return Some(ready[0].port_name.clone());
    }
    if !ready.is_empty() {
        return None;
    }
    let otg_download: Vec<_> = ports
        .iter()
        .filter(|port| !port.is_runtime_only() && port.is_s31_usb_otg())
        .collect();
    (otg_download.len() == 1).then(|| otg_download[0].port_name.clone())
}

fn usb_ports() -> Result<Vec<(String, UsbPortInfo)>, String> {
    let ports = serialport::available_ports().map_err(|error| {
        format!(
            "枚举 USB 串口失败：{error}\n请检查 USB 串口驱动、设备连接和访问权限；Linux 用户需有串口设备权限。"
        )
    })?;
    Ok(sorted_usb_ports(ports))
}

fn sorted_usb_ports(ports: Vec<serialport::SerialPortInfo>) -> Vec<(String, UsbPortInfo)> {
    let mut ports: Vec<_> = ports
        .into_iter()
        .filter_map(|port| match port.port_type {
            SerialPortType::UsbPort(info) => Some((port.port_name, info)),
            _ => None,
        })
        .collect();
    ports.sort_by(|left, right| {
        left.0
            .to_ascii_lowercase()
            .cmp(&right.0.to_ascii_lowercase())
            .then_with(|| left.0.cmp(&right.0))
    });
    ports.dedup_by(|left, right| left.0 == right.0);
    ports
}

/// Parse a decimal or 0x/0X hexadecimal, 4 KiB-aligned flash offset.
pub fn parse_offset(value: &str) -> Result<u32, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("请输入 BIN 烧写偏移地址（十进制或 0x 十六进制）。".to_string());
    }
    let (digits, radix) = match value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        Some(digits) => (digits, 16),
        None => (value, 10),
    };
    if digits.is_empty()
        || !digits.bytes().all(|byte| {
            if radix == 16 {
                byte.is_ascii_hexdigit()
            } else {
                byte.is_ascii_digit()
            }
        })
    {
        return Err(format!("无效的烧写偏移地址：{value}"));
    }
    let offset = u32::from_str_radix(digits, radix)
        .map_err(|_| format!("烧写偏移地址超过 32 位寻址范围：{value}"))?;
    validate_offset(offset)?;
    Ok(offset)
}

fn validate_offset(offset: u32) -> Result<(), String> {
    if !u64::from(offset).is_multiple_of(SECTOR_SIZE) {
        return Err(format!(
            "烧写偏移地址 {offset:#X} 必须按 4 KiB（0x1000）对齐。"
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EspFirmwareKind {
    Bin,
    Elf,
}

impl EspFirmwareKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Bin => "BIN",
            Self::Elf => "ELF",
        }
    }
}

fn firmware_kind(path: &Path) -> Result<EspFirmwareKind, String> {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("bin") => Ok(EspFirmwareKind::Bin),
        Some("elf") => Ok(EspFirmwareKind::Elf),
        _ => Err(format!(
            "仅支持 ESP 固件文件（扩展名 .bin 或 .elf）：{}",
            path.display()
        )),
    }
}

fn validate_nonempty_file(path: &Path, label: &str) -> Result<u64, String> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| format!("无法读取 {label} 文件“{}”：{error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("所选路径不是文件：{}", path.display()));
    }
    if metadata.len() == 0 {
        return Err(format!("{label} 文件为空：{}", path.display()));
    }
    Ok(metadata.len())
}

/// Validate a nonempty regular .bin file.
pub fn validate_bin_path(path: &Path) -> Result<u64, String> {
    if firmware_kind(path)? != EspFirmwareKind::Bin {
        return Err("仅支持二进制固件文件（扩展名 .bin）。".to_string());
    }
    validate_nonempty_file(path, "BIN")
}

/// Validate a nonempty regular .bin or ESP-IDF .elf file.
pub fn validate_image_path(path: &Path) -> Result<u64, String> {
    let kind = firmware_kind(path)?;
    validate_nonempty_file(path, kind.label())
}

#[derive(Debug)]
struct FlashLayout {
    end: u64,
    erase_size: u64,
}

// Include espflash's four-byte padding and sector rounding, not just file size.
fn validate_layout(offset: u32, length: u64, capacity: Option<u64>) -> Result<FlashLayout, String> {
    validate_offset(offset)?;
    if length == 0 {
        return Err("固件镜像为空。".to_string());
    }
    let padded = length
        .checked_add(3)
        .map(|length| length & !3)
        .ok_or_else(|| "镜像长度超过 32 位寻址范围。".to_string())?;
    let erase_size = padded
        .checked_add(SECTOR_SIZE - 1)
        .map(|length| length / SECTOR_SIZE * SECTOR_SIZE)
        .ok_or_else(|| "镜像擦除范围超过 32 位寻址范围。".to_string())?;
    let end = u64::from(offset)
        .checked_add(length)
        .ok_or_else(|| "偏移地址与镜像长度相加溢出。".to_string())?;
    let erase_end = u64::from(offset)
        .checked_add(erase_size)
        .ok_or_else(|| "烧写扇区范围溢出。".to_string())?;
    if padded > u64::from(u32::MAX)
        || erase_size > u64::from(u32::MAX)
        || end > ADDRESS_SPACE
        || erase_end > ADDRESS_SPACE
    {
        return Err("偏移地址 + 镜像长度（含填充/扇区对齐）超过 32 位寻址范围。".to_string());
    }
    if let Some(capacity) = capacity
        && erase_end > capacity
    {
        return Err(format!(
            "镜像烧写范围 {offset:#X}–{end:#X}（扇区结束 {erase_end:#X}）超过目标 Flash 容量 {capacity:#X}，未执行擦写。"
        ));
    }
    Ok(FlashLayout { end, erase_size })
}

#[derive(Debug)]
struct SourceImage {
    path: PathBuf,
    offset: u32,
    kind: EspFirmwareKind,
    bytes: Vec<u8>,
}

#[derive(Debug)]
struct PlannedImage {
    path: PathBuf,
    offset: u32,
    kind: EspFirmwareKind,
    data: Vec<u8>,
    layout: FlashLayout,
}

fn chip_from_name(name: &str) -> Result<Chip, String> {
    let normalized: String = name
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect();
    let chip = match normalized.as_str() {
        "esp32" => Chip::Esp32,
        "esp32c2" => Chip::Esp32c2,
        "esp32c3" => Chip::Esp32c3,
        "esp32c5" => Chip::Esp32c5,
        "esp32c6" => Chip::Esp32c6,
        "esp32c61" => Chip::Esp32c61,
        "esp32h2" => Chip::Esp32h2,
        "esp32h4" => Chip::Esp32h4,
        "esp32p4" => Chip::Esp32p4,
        "esp32s2" => Chip::Esp32s2,
        "esp32s3" => Chip::Esp32s3,
        "esp32s31" => Chip::Esp32s31,
        _ => {
            return Err(format!(
                "ELF 元数据中的芯片名“{name}”不受 espflash 4.7.0 支持。"
            ));
        }
    };
    Ok(chip)
}

fn target_marker_names(text: &str) -> Vec<String> {
    const TARGET_PREFIX: &[u8] = b"IDF_TARGET_ESP32";
    const MAX_SUFFIX_LEN: usize = 16;

    let is_identifier_byte = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let bytes = text.as_bytes();
    let mut markers = Vec::<String>::new();
    for start in 0..bytes.len().saturating_sub(TARGET_PREFIX.len() - 1) {
        let Some(candidate) = bytes.get(start..start + TARGET_PREFIX.len()) else {
            break;
        };
        if candidate != TARGET_PREFIX
            || start
                .checked_sub(1)
                .and_then(|previous| bytes.get(previous))
                .is_some_and(|byte| is_identifier_byte(*byte))
        {
            continue;
        }
        let suffix_start = start + TARGET_PREFIX.len();
        let suffix = bytes[suffix_start..]
            .iter()
            .take(MAX_SUFFIX_LEN)
            .take_while(|byte| is_identifier_byte(**byte))
            .copied()
            .collect::<Vec<_>>();
        let Ok(suffix) = std::str::from_utf8(&suffix) else {
            continue;
        };
        let name = format!("esp32{}", suffix.to_ascii_lowercase());
        if chip_from_name(&name).is_err() || markers.iter().any(|marker| marker == &name) {
            continue;
        }
        markers.push(name);
    }
    markers
}

fn resolve_target_markers(mut markers: Vec<String>) -> Result<Option<Chip>, String> {
    markers.sort();
    markers.dedup();
    if markers.is_empty() {
        return Ok(None);
    }
    if markers.len() > 1 {
        return Err(format!(
            "ELF 符号表发现了多个不同的 IDF_TARGET 芯片标记（{}），无法安全推断目标芯片。",
            markers.join("、")
        ));
    }
    chip_from_name(&markers[0]).map(Some)
}

fn chip_from_target_symbols(elf_data: &[u8]) -> Result<Option<Chip>, String> {
    let file = object::File::parse(elf_data)
        .map_err(|error| format!("ELF 解析失败，无法读取符号表：{error}"))?;
    let mut markers = Vec::<String>::new();
    for symbol in file.symbols() {
        let Ok(name) = symbol.name() else {
            continue;
        };
        for marker in target_marker_names(name) {
            if !markers.contains(&marker) {
                markers.push(marker);
            }
        }
    }
    resolve_target_markers(markers)
}

fn metadata_chip(elf_data: &[u8]) -> Result<Option<Chip>, String> {
    let metadata = Metadata::from_bytes(Some(elf_data));
    let metadata_chip = metadata.chip_name().map(chip_from_name).transpose()?;
    let symbol_chip = chip_from_target_symbols(elf_data)?;
    match (metadata_chip, symbol_chip) {
        (Some(metadata_chip), Some(symbol_chip)) if metadata_chip != symbol_chip => Err(format!(
            "ELF 元数据芯片 {metadata_chip} 与符号表 IDF_TARGET 标记 {symbol_chip} 不一致，无法安全推断目标芯片。"
        )),
        (Some(chip), _) | (_, Some(chip)) => Ok(Some(chip)),
        (None, None) => Ok(None),
    }
}

fn validate_idf_app_descriptor(elf_data: &[u8], chip: Option<Chip>) -> Result<(), String> {
    let file = object::File::parse(elf_data)
        .map_err(|error| format!("ELF 解析失败，无法检查应用描述符：{error}"))?;
    let Some(section) = file.section_by_name(".flash.appdesc") else {
        return Ok(());
    };
    let address = section.address();
    if address == 0 || address > u64::from(u32::MAX) {
        return Err(format!(
            "ELF 的 .flash.appdesc 地址 {address:#X} 无效；未执行擦写。"
        ));
    }
    let data = section
        .data()
        .map_err(|error| format!("无法读取 ELF 的 .flash.appdesc 内容：{error}"))?;
    if section.size() < IDF_APP_DESCRIPTOR_SIZE as u64 || data.len() < IDF_APP_DESCRIPTOR_SIZE {
        return Err(format!(
            "ELF 的 .flash.appdesc 只有 {} 字节，至少需要 {IDF_APP_DESCRIPTOR_SIZE} 字节；未执行擦写。",
            data.len()
        ));
    }
    if let Some(chip) = chip
        && !chip.addr_is_flash(address as u32)
    {
        return Err(format!(
            "ELF 的 .flash.appdesc 地址 {address:#X} 不在目标芯片 {chip} 的 Flash 窗口内；未执行擦写。"
        ));
    }
    Ok(())
}

fn build_elf_app_image(
    elf_data: &[u8],
    chip: Chip,
    xtal_frequency: XtalFrequency,
    flash_size: FlashSize,
    flash_mode: FlashMode,
    flash_frequency: FlashFrequency,
) -> Result<Vec<u8>, String> {
    let min_chip_rev = Metadata::from_bytes(Some(elf_data))
        .min_chip_revision()
        .unwrap_or(0);
    let flash_data = FlashData::new(
        FlashSettings::new(Some(flash_mode), Some(flash_size), Some(flash_frequency)),
        min_chip_rev,
        None,
        chip,
        xtal_frequency,
    );
    let format = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        IdfBootloaderFormat::new(elf_data, &flash_data, None, None, None, None)
    }))
    .map_err(|_| {
        "将 ELF 转换为 ESP-IDF 应用镜像时发生内部异常；ELF 可能畸形或不受支持，未执行擦写。"
            .to_string()
    })?
    .map_err(|error| {
        format!(
            "将 ELF 转换为 ESP-IDF 应用镜像失败：{}",
            error_chain(&error)
        )
    })?;
    let mut segments: Vec<_> = format.ota_segments().collect();
    if segments.len() != 1 {
        return Err(format!(
            "ELF 转换得到 {} 个应用段，预期 1 个；未执行擦写。",
            segments.len()
        ));
    }
    let segment = segments.remove(0);
    Ok(segment.data.into_owned())
}

fn validate_planned_layouts(planned: &[PlannedImage]) -> Result<(), String> {
    for pair in planned.windows(2) {
        let previous = &pair[0];
        let current = &pair[1];
        let previous_erase_end =
            u64::from(previous.offset).saturating_add(previous.layout.erase_size);
        if u64::from(current.offset) < previous_erase_end {
            return Err(format!(
                "镜像扇区范围重叠：{} @ {:#X}（扇区结束 {previous_erase_end:#X}）与 {} @ {:#X} 不能同时烧写；未执行擦写。",
                previous.path.display(),
                previous.offset,
                current.path.display(),
                current.offset
            ));
        }
    }
    Ok(())
}

fn preflight_sources(request: &EspFlashRequest) -> Result<Vec<SourceImage>, String> {
    let parsed_images;
    let images: &[EspImage] = if request.images.is_empty() {
        let Some(manifest) = request.manifest.as_deref() else {
            return Err("请至少选择一个 BIN、ELF 或 flasher_args.json 固件镜像。".to_string());
        };
        let parsed = super::esp_manifest::parse_flasher_args(manifest)?;
        parsed_images = parsed
            .images
            .into_iter()
            .map(|image| EspImage {
                path: image.path,
                offset: image.offset,
            })
            .collect::<Vec<_>>();
        &parsed_images
    } else {
        &request.images
    };
    if images.is_empty() {
        return Err("请至少选择一个 BIN 或 ELF 固件镜像。".to_string());
    }
    let mut offsets = std::collections::BTreeMap::<u32, &Path>::new();
    let mut bin_ranges = Vec::<(u32, u64, &Path)>::new();
    let mut sources = Vec::with_capacity(images.len());
    for image in images {
        validate_offset(image.offset)?;
        if let Some(previous) = offsets.insert(image.offset, &image.path) {
            return Err(format!(
                "多个镜像使用了相同烧写地址 {:#X}：{} 与 {}；未执行擦写。",
                image.offset,
                previous.display(),
                image.path.display()
            ));
        }
        validate_image_path(&image.path)?;
        let bytes = std::fs::read(&image.path)
            .map_err(|error| format!("无法读取固件“{}”：{error}", image.path.display()))?;
        let kind = firmware_kind(&image.path)?;
        if bytes.is_empty() {
            return Err(format!("固件文件为空：{}", image.path.display()));
        }
        if kind == EspFirmwareKind::Bin {
            let layout = validate_layout(image.offset, bytes.len() as u64, None)?;
            bin_ranges.push((image.offset, layout.erase_size, &image.path));
        } else {
            check_idf_bootloader(&bytes).map_err(|error| {
                format!(
                    "ELF 校验失败（{}）：{error}\n仅支持 32 位 ESP-IDF 应用 ELF。",
                    image.path.display()
                )
            })?;
            validate_idf_app_descriptor(&bytes, None)
                .map_err(|error| format!("ELF 校验失败（{}）：{error}", image.path.display()))?;
        }
        sources.push(SourceImage {
            path: image.path.clone(),
            offset: image.offset,
            kind,
            bytes,
        });
    }
    bin_ranges.sort_by_key(|(offset, _, _)| *offset);
    for pair in bin_ranges.windows(2) {
        let (previous_offset, previous_erase_size, previous_path) = pair[0];
        let (current_offset, _, current_path) = pair[1];
        let previous_erase_end = u64::from(previous_offset).saturating_add(previous_erase_size);
        if u64::from(current_offset) < previous_erase_end {
            return Err(format!(
                "镜像扇区范围重叠：{} @ {previous_offset:#X}（扇区结束 {previous_erase_end:#X}）与 {} @ {current_offset:#X} 不能同时烧写；未执行擦写。",
                previous_path.display(),
                current_path.display()
            ));
        }
    }
    Ok(sources)
}

fn plan_images(
    sources: Vec<SourceImage>,
    chip: Option<Chip>,
    xtal_frequency: Option<XtalFrequency>,
    flash_size: FlashSize,
    capacity: Option<u64>,
    elf_flash_mode: EspElfFlashMode,
    elf_flash_frequency: EspElfFlashFrequency,
) -> Result<(Vec<PlannedImage>, Vec<String>), String> {
    let mut planned = Vec::with_capacity(sources.len());
    let mut warnings = Vec::new();
    for source in sources {
        let data = match source.kind {
            EspFirmwareKind::Bin => source.bytes,
            EspFirmwareKind::Elf => {
                let metadata_chip = metadata_chip(&source.bytes)?;
                let target_chip = match chip {
                    Some(actual_chip) => {
                        match metadata_chip {
                            Some(metadata_chip) if metadata_chip != actual_chip => {
                                return Err(format!(
                                    "ELF 目标芯片 {metadata_chip} 与已连接芯片 {actual_chip} 不一致：{}；未执行擦写。",
                                    source.path.display()
                                ));
                            }
                            Some(_) => {}
                            None => warnings.push(format!(
                                "警告：{} 缺少 build_info.CHIP_NAME 和符号表 IDF_TARGET 标记，无法独立核对芯片；将按已连接芯片 {actual_chip} 转换，请确认 ELF 与目标板匹配。",
                                source.path.display()
                            )),
                        }
                        actual_chip
                    }
                    None => metadata_chip.ok_or_else(|| {
                        format!(
                            "离线校验 ELF 需要 build_info.CHIP_NAME 元数据，或符号表中唯一的 IDF_TARGET_ESP32… 芯片标记：{}；请改用 BIN，或连接目标板后实际烧写。",
                            source.path.display()
                        )
                    })?,
                };
                validate_idf_app_descriptor(&source.bytes, Some(target_chip))?;
                let flash_mode = elf_flash_mode.to_espflash();
                let flash_frequency = elf_flash_frequency.resolve(target_chip);
                warnings.push(format!(
                    "ELF 镜像 {} 使用镜像头 Flash 模式 {}、频率 {}；如与构建配置不同请调整 ELF Flash 参数（BIN 不受影响）。",
                    source.path.display(),
                    elf_flash_mode.label(),
                    elf_flash_frequency.resolved_label(target_chip)
                ));
                build_elf_app_image(
                    &source.bytes,
                    target_chip,
                    xtal_frequency.unwrap_or_else(|| target_chip.default_xtal_frequency()),
                    flash_size,
                    flash_mode,
                    flash_frequency,
                )?
            }
        };
        let layout = validate_layout(source.offset, data.len() as u64, capacity)?;
        planned.push(PlannedImage {
            path: source.path,
            offset: source.offset,
            kind: source.kind,
            data,
            layout,
        });
    }
    planned.sort_by_key(|image| image.offset);
    validate_planned_layouts(&planned)?;
    Ok((planned, warnings))
}

/// Flash one or more explicitly selected images. A dry run is strictly offline.
pub fn flash_images(
    request: &EspFlashRequest,
    dry_run: bool,
    emit: &mut impl FnMut(FlashEvent),
) -> Result<FlashOutcome, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        flash_bin_with_connector(request, dry_run, emit, connect_device)
    }))
    .unwrap_or_else(|_| {
        Err(
            "ESP 烧写任务发生内部异常并已中止；未确认最终写入/校验状态，请检查设备状态后再重试。"
                .to_string(),
        )
    })
}

/// Backwards-compatible entry point for callers that now pass a one-item image list.
pub fn flash_bin(
    request: &EspFlashRequest,
    dry_run: bool,
    emit: &mut impl FnMut(FlashEvent),
) -> Result<FlashOutcome, String> {
    flash_images(request, dry_run, emit)
}

// Keeping connection behind this boundary permits zero-hardware safety tests.
fn flash_bin_with_connector<D: FlashDevice>(
    request: &EspFlashRequest,
    dry_run: bool,
    emit: &mut impl FnMut(FlashEvent),
    connect: impl FnOnce(&EspFlashRequest) -> Result<D, String>,
) -> Result<FlashOutcome, String> {
    let started = Instant::now();
    if request.port.trim().is_empty() || request.port.contains('\0') {
        return Err("请明确选择 USB 串口，不会自动选择第一个设备。".to_string());
    }
    if request.baud == 0 {
        return Err("串口波特率必须大于 0。".to_string());
    }
    let sources = preflight_sources(request)?;
    let image_count = sources.len();

    if dry_run {
        let (planned, warnings) = plan_images(
            sources,
            None,
            None,
            FlashSize::_16Mb,
            None,
            request.elf_flash_mode,
            request.elf_flash_frequency,
        )?;
        for warning in warnings {
            emit(FlashEvent::Log(warning));
        }
        let file_size: u64 = planned.iter().map(|image| image.data.len() as u64).sum();
        for (index, image) in planned.iter().enumerate() {
            emit(FlashEvent::Log(format!(
                "镜像 {}/{}：{}（{} 字节，{}），地址 {:#X}–{:#X}",
                index + 1,
                planned.len(),
                image.path.display(),
                image.data.len(),
                image.kind.label(),
                image.offset,
                image.layout.end
            )));
        }
        emit(FlashEvent::Log(
            "DRY RUN 完成：仅离线校验文件、ELF 转换与请求参数；未枚举/打开串口，未连接、擦除、写入、校验芯片或复位。目标 Flash 容量只能在实际连接后确认。"
                .to_string(),
        ));
        return Ok(FlashOutcome {
            target: "ESP（离线，未连接）".to_string(),
            file: planned[0].path.clone(),
            file_size,
            image_count: planned.len(),
            verified: false,
            chip_erase: false,
            reset_after_flash: false,
            elapsed: started.elapsed(),
            dry_run: true,
        });
    }

    emit_progress(emit, FlashOperation::Connect, 0, None);
    emit(FlashEvent::Log(format!(
        "连接下载口 {}，共 {image_count} 个镜像。连接时不自动复位。",
        request.port.trim()
    )));
    let mut device = connect(request)?;
    let link = device.link();
    if let EspLink::S31UsbOtg { reused_stub } = link {
        let stub = if reused_stub {
            "复用已运行的 RAM stub"
        } else {
            "已按 0x800 字节分块加载 RAM stub"
        };
        emit(FlashEvent::Log(format!(
            "ESP32-S31 USB-OTG 下载口（303A:0020）：{stub}。固定执行写后 MD5 校验，等待最后一个压缩块写入完成。"
        )));
    }
    // SDM silently disables verification and uses the ROM reset path upstream.
    // Reject it even for verify=false, before capacity probing or any erase/write.
    if device.secure_download_mode() {
        return Err(
            "目标处于 Secure Download Mode；此模式无法可靠探测容量/校验且可能自动复位，首版不支持，未执行擦写。"
                .to_string(),
        );
    }
    let flash_size = device.flash_size()?;
    let capacity = u64::from(flash_size.size());
    let chip = device.chip();
    let xtal_frequency = device.xtal_frequency();
    let (planned, warnings) = plan_images(
        sources,
        Some(chip),
        Some(xtal_frequency),
        flash_size,
        Some(capacity),
        request.elf_flash_mode,
        request.elf_flash_frequency,
    )?;
    for warning in warnings {
        emit(FlashEvent::Log(warning));
    }
    let file_size: u64 = planned.iter().map(|image| image.data.len() as u64).sum();
    let target = chip.to_string();
    emit(FlashEvent::Log(format!(
        "已连接 {target}，Flash 容量 {capacity} 字节；{} 个镜像的地址、容量与扇区范围校验通过。",
        planned.len()
    )));
    for (index, image) in planned.iter().enumerate() {
        emit(FlashEvent::Log(format!(
            "镜像 {}/{}：{}（{} 字节，{}），地址 {:#X}–{:#X}，扇区结束 {:#X}",
            index + 1,
            planned.len(),
            image.path.display(),
            image.data.len(),
            image.kind.label(),
            image.offset,
            image.layout.end,
            u64::from(image.offset) + image.layout.erase_size
        )));
    }
    if request.chip_erase {
        emit(FlashEvent::Log(
            "整片擦除：将删除目标全部 Flash。".to_string(),
        ));
        emit_progress(emit, FlashOperation::Erase, 0, None);
        device.erase_flash()?;
        emit_progress(emit, FlashOperation::Erase, capacity, Some(capacity));
    } else {
        let erase_size: u64 = planned.iter().map(|image| image.layout.erase_size).sum();
        emit(FlashEvent::Log(format!(
            "仅擦除固件覆盖的必要扇区（合计 {erase_size} 字节）；擦除由 espflash 写入命令执行。"
        )));
    }
    emit_progress(emit, FlashOperation::Fill, 0, None);
    let segments: Vec<(u32, &[u8])> = planned
        .iter()
        .map(|image| (image.offset, image.data.as_slice()))
        .collect();
    let protocol_verification = link.verification_required(request.verify);
    let verified = {
        let mut progress = EventProgress {
            emit,
            total: 0,
            verification_started: None,
            segment_count: segments.len(),
            completed_segments: 0,
            verified_segments: 0,
        };
        device.write_images(&segments, &mut progress)?;
        protocol_verification
            && progress.completed_segments == progress.segment_count
            && progress.verified_segments == progress.segment_count
    };
    if protocol_verification && !verified {
        return Err(
            "固件可能已经写入，但未收到真实 Flash 校验完成回调；未执行最后复位。".to_string(),
        );
    }
    let status = if verified {
        "固件写入并校验完成"
    } else {
        "固件写入完成（未启用校验）"
    };
    if request.reset_after_flash {
        let method = link.reset_method();
        let label = match method {
            ResetMethod::Serial => "串口复位",
            ResetMethod::RtcWatchdog => "ESP32-S31 RTC 看门狗复位",
        };
        emit_progress(emit, FlashOperation::Reset, 0, None);
        emit(FlashEvent::Log(format!("{status}，正在执行 {label}……")));
        device.reset(method).map_err(|error| {
            format!("{status}，但 {label}失败：{error}\n请松开 BOOT，按一下 EN / RESET 运行固件。")
        })?;
    }
    emit(FlashEvent::Log(if request.reset_after_flash {
        format!("{status}，已执行请求的下载后复位。")
    } else {
        format!(
            "{status}，未请求下载后复位；要运行固件，请手动按 EN / RESET。驱动关闭串口仍可能改变控制线电平。"
        )
    }));
    Ok(FlashOutcome {
        target,
        file: planned[0].path.clone(),
        file_size,
        image_count: planned.len(),
        verified,
        chip_erase: request.chip_erase,
        reset_after_flash: request.reset_after_flash,
        elapsed: started.elapsed(),
        dry_run: false,
    })
}

fn emit_progress(
    emit: &mut impl FnMut(FlashEvent),
    operation: FlashOperation,
    current: u64,
    total: Option<u64>,
) {
    emit(FlashEvent::Progress(FlashProgressUpdate {
        operation,
        current,
        total,
    }));
}

struct EventProgress<'a, E> {
    emit: &'a mut E,
    total: usize,
    verification_started: Option<Instant>,
    segment_count: usize,
    completed_segments: usize,
    verified_segments: usize,
}

impl<E: FnMut(FlashEvent)> ProgressCallbacks for EventProgress<'_, E> {
    fn init(&mut self, addr: u32, total: usize) {
        self.total = total;
        self.verification_started = None;
        (self.emit)(FlashEvent::Log(format!(
            "传输镜像 {}/{}，地址 {addr:#X}，共 {total} 个传输块。",
            self.completed_segments + 1,
            self.segment_count
        )));
        emit_progress(self.emit, FlashOperation::Program, 0, Some(total as u64));
    }

    fn update(&mut self, current: usize) {
        // espflash reports cumulative block counts, NOT byte deltas.
        emit_progress(
            self.emit,
            FlashOperation::Program,
            current as u64,
            Some(self.total as u64),
        );
    }

    fn verifying(&mut self) {
        // The stub can acknowledge the last compressed block before writing it.
        // FlashMd5 waits for that write and returns a single digest, with no
        // intermediate byte counts.
        self.verification_started = Some(Instant::now());
        (self.emit)(FlashEvent::Log(
            "镜像传输完成，等待芯片完成写入并返回 Flash MD5。".to_string(),
        ));
        emit_progress(self.emit, FlashOperation::Verify, 0, None);
    }

    fn finish(&mut self, skipped: bool) {
        // Upstream calls finish only after its checksum comparison succeeds.
        self.completed_segments += 1;
        if let Some(started) = self.verification_started.take()
            && !skipped
        {
            self.verified_segments += 1;
            (self.emit)(FlashEvent::Log(format!(
                "镜像 {}/{} MD5 校验通过，等待写入和校验用时 {:.1} 秒。",
                self.completed_segments,
                self.segment_count,
                started.elapsed().as_secs_f32()
            )));
        }
        // espflash still has to close the transfer after the last segment.
        let next = if self.completed_segments == self.segment_count {
            FlashOperation::Finalize
        } else {
            FlashOperation::Fill
        };
        emit_progress(self.emit, next, 0, None);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EspLink {
    Serial,
    // Only selected after checking both the USB identity and the detected chip.
    S31UsbOtg { reused_stub: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResetMethod {
    Serial,
    RtcWatchdog,
}

impl EspLink {
    fn verification_required(self, requested: bool) -> bool {
        // MD5 also waits for the S31 stub's final compressed block to finish
        // before espflash starts its fixed 10-second FlashDeflEnd timeout.
        requested || matches!(self, Self::S31UsbOtg { .. })
    }

    fn reset_method(self) -> ResetMethod {
        match self {
            Self::Serial => ResetMethod::Serial,
            Self::S31UsbOtg { .. } => ResetMethod::RtcWatchdog,
        }
    }
}

trait FlashDevice {
    fn link(&self) -> EspLink;
    fn chip(&self) -> Chip;
    fn xtal_frequency(&mut self) -> XtalFrequency;
    fn secure_download_mode(&self) -> bool;
    fn flash_size(&mut self) -> Result<FlashSize, String>;
    fn erase_flash(&mut self) -> Result<(), String>;
    fn write_images(
        &mut self,
        segments: &[(u32, &[u8])],
        progress: &mut dyn ProgressCallbacks,
    ) -> Result<(), String>;
    fn reset(&mut self, method: ResetMethod) -> Result<(), String>;
}

struct ConnectedEsp {
    flasher: Flasher,
    link: EspLink,
}

// Do not use NoReset: despite its name it soft-resets a stub back to ROM.
// espflash 4.7.0's stub finish sends FlashDeflEnd { reboot: false }, then
// reset_after(NoResetNoStub) is a no-op. No ROM fallback is allowed above.
fn connection_policy() -> (ResetAfterOperation, ResetBeforeOperation) {
    (
        ResetAfterOperation::NoResetNoStub,
        ResetBeforeOperation::NoReset,
    )
}

fn connect_device(request: &EspFlashRequest) -> Result<ConnectedEsp, String> {
    let selected = request.port.trim();
    let (port_name, usb_info) = usb_ports()?
        .into_iter()
        .find(|(name, _)| {
            if cfg!(windows) { name.eq_ignore_ascii_case(selected) } else { name == selected }
        })
        .ok_or_else(|| format!(
            "未找到所选 USB 串口“{selected}”；不会改选其他设备。请检查连接、串口驱动/权限并刷新设备。"
        ))?;
    let serial = serialport::new(&port_name, CONNECT_BAUD)
        .timeout(Duration::from_secs(3))
        .flow_control(serialport::FlowControl::None)
        .preserve_dtr_on_open()
        .open_native()
        .map_err(|error| format!(
            "无法打开 USB 串口“{port_name}”：{error}\n串口可能被占用或权限不足；请关闭串口监视器/其他烧写工具并检查设备权限。"
        ))?;
    let (after, before) = connection_policy();
    let is_s31_usb_otg = is_s31_otg_port(usb_info.vid, usb_info.pid);
    if is_s31_usb_otg && request.baud != CONNECT_BAUD {
        return Err(format!(
            "ESP32-S31 USB-OTG 下载口当前仅支持 {} baud，请求为 {} baud；未执行擦写。",
            CONNECT_BAUD, request.baud
        ));
    }
    let port_info = usb_info.clone();
    // ESP32-S31 USB-OTG ROM (303A:0020) rejects RAM-stub uploads larger than
    // 0x800 bytes; espflash 4.7.0 always uses 0x1800 for stub RAM writes and
    // also mis-parses this ROM's security-info status bytes in non-stub mode.
    // Sync and detect manually, upload the stub with 0x800-byte blocks when
    // needed, then let espflash drive the stub for erase/write/verify.
    let mut connection = Connection::new(
        serial,
        usb_info,
        after,
        if is_s31_usb_otg {
            ResetBeforeOperation::NoResetNoSync
        } else {
            before
        },
        CONNECT_BAUD,
    );
    let (link, chip) = if is_s31_usb_otg {
        let sync = connection
            .command(Command::Sync)
            .map_err(|error| format!("同步 ESP32-S31 ROM 失败：{}", error_chain(&error)))?;
        connection
            .flush()
            .map_err(|error| format!("清空 ESP32-S31 ROM 响应失败：{}", error_chain(&error)))?;
        // On the S31 USB-OTG port the flasher stub answers SYNC with a
        // zero-valued packet; the ROM answers with 0x20120707.
        let stub_running = matches!(sync, CommandResponseValue::ValueU32(0));
        let chip = connection
            .detect_chip(true)
            .map_err(|error| format!("识别 ESP32-S31 失败：{}", error_chain(&error)))?;
        if chip != Chip::Esp32s31 {
            return Err(format!(
                "303A:0020 下载口识别到芯片 {chip} 而不是 ESP32-S31；为避免加载错误的 RAM stub，未执行擦写。"
            ));
        }
        if !stub_running {
            upload_s31_stub(&mut connection)
                .map_err(|error| format!("加载 ESP32-S31 RAM stub 失败：{error}\n未执行擦写。"))?;
            let mut serial = connection.into_serial();
            wait_for_stub_handshake(&mut serial)?;
            connection = Connection::new(
                serial,
                port_info,
                after,
                ResetBeforeOperation::NoResetNoSync,
                CONNECT_BAUD,
            );
        }
        (
            EspLink::S31UsbOtg {
                reused_stub: stub_running,
            },
            Some(chip),
        )
    } else {
        (EspLink::Serial, None)
    };
    let mut flasher = Flasher::connect(
        connection,
        true,
        link.verification_required(request.verify),
        false,
        chip,
        Some(request.baud),
    )
    .map_err(|error| {
        format!(
            "连接 ESP 失败：{}\n本程序不会用 DTR/RTS 自动进入下载模式；请按住 BOOT 并复位/重新上电，确认所选 USB 串口正确，再重试。",
            error_chain(&error)
        )
    })?;
    // connect() changes only baud rates above 115200; handle lower requests too.
    if request.baud < CONNECT_BAUD && !flasher.secure_download_mode() {
        flasher
            .change_baud(request.baud)
            .map_err(|error| format!("设置波特率 {} 失败：{error}", request.baud))?;
    }
    Ok(ConnectedEsp { flasher, link })
}

fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut messages = vec![error.to_string()];
    let mut source = error.source();
    while let Some(cause) = source {
        messages.push(cause.to_string());
        source = cause.source();
    }
    messages.join("：")
}

const ESP32S31_STUB_TOML: &str = include_str!("esp32s31_stub.toml");
const ESP32S31_USB_OTG_RAM_BLOCK_SIZE: usize = 0x800;

fn stub_field(key: &str) -> Result<&'static str, String> {
    ESP32S31_STUB_TOML
        .lines()
        .filter_map(|line| line.split_once('='))
        .find_map(|(name, value)| (name.trim() == key).then_some(value.trim()))
        .ok_or_else(|| format!("内置 ESP32-S31 stub 缺少字段 {key}"))
}

fn stub_u32(key: &str) -> Result<u32, String> {
    stub_field(key)?
        .replace('_', "")
        .parse::<u32>()
        .map_err(|error| format!("内置 ESP32-S31 stub 字段 {key} 无效：{error}"))
}

fn stub_bytes(key: &str) -> Result<Vec<u8>, String> {
    let quoted = stub_field(key)?;
    let encoded = quoted
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .ok_or_else(|| format!("内置 ESP32-S31 stub 字段 {key} 不是有效字符串"))?;
    decode_base64(encoded)
}

fn decode_base64(encoded: &str) -> Result<Vec<u8>, String> {
    let mut output = Vec::with_capacity(encoded.len() * 3 / 4);
    let mut accumulator = 0_u32;
    let mut bits = 0_u8;
    for byte in encoded.bytes() {
        if byte == b'=' {
            break;
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(format!("内置 stub 含无效 base64 字符 {byte:#04X}")),
        };
        accumulator = (accumulator << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((accumulator >> bits) as u8);
        }
    }
    Ok(output)
}

fn s31_stub_segments() -> Result<Vec<(u32, Vec<u8>)>, String> {
    Ok(vec![
        (stub_u32("text_start")?, stub_bytes("text")?),
        (stub_u32("data_start")?, stub_bytes("data")?),
    ])
}

fn upload_s31_stub(connection: &mut Connection) -> Result<(), String> {
    let entry = stub_u32("entry")?;
    for (offset, data) in s31_stub_segments()? {
        let blocks = data.len().div_ceil(ESP32S31_USB_OTG_RAM_BLOCK_SIZE);
        connection
            .command(Command::MemBegin {
                size: data.len() as u32,
                blocks: blocks as u32,
                block_size: ESP32S31_USB_OTG_RAM_BLOCK_SIZE as u32,
                offset,
                supports_encryption: false,
            })
            .map_err(|error| format!("MemBegin 失败（{offset:#X}）：{}", error_chain(&error)))?;
        for (sequence, block) in data.chunks(ESP32S31_USB_OTG_RAM_BLOCK_SIZE).enumerate() {
            connection
                .command(Command::MemData {
                    data: block,
                    pad_to: 4,
                    pad_byte: 0,
                    sequence: sequence as u32,
                })
                .map_err(|error| {
                    format!(
                        "MemData 失败（{offset:#X} 第 {} 块）：{}",
                        sequence + 1,
                        error_chain(&error)
                    )
                })?;
        }
    }
    // The ROM may run the stub before or after acknowledging MemEnd; read the
    // raw "OHAI" handshake ourselves instead of requiring a framed response.
    connection
        .write_command(Command::MemEnd {
            no_entry: false,
            entry,
        })
        .map_err(|error| format!("MemEnd 发送失败：{}", error_chain(&error)))
}

fn wait_for_stub_handshake(serial: &mut impl Read) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen = Vec::new();
    let mut buffer = [0_u8; 64];
    while Instant::now() < deadline {
        match serial.read(&mut buffer) {
            Ok(0) => {}
            Ok(count) => {
                seen.extend_from_slice(&buffer[..count]);
                if seen.windows(4).any(|window| window == b"OHAI") {
                    return Ok(());
                }
                if seen.len() > 4096 {
                    let discard = seen.len() - 64;
                    seen.drain(..discard);
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(format!("读取 stub 握手失败：{error}")),
        }
    }
    Err(format!(
        "等待 RAM stub 握手 OHAI 超时（共收到 {} 字节）",
        seen.len()
    ))
}

impl FlashDevice for ConnectedEsp {
    fn link(&self) -> EspLink {
        self.link
    }
    fn chip(&self) -> Chip {
        self.flasher.chip()
    }
    fn xtal_frequency(&mut self) -> XtalFrequency {
        let chip = self.flasher.chip();
        chip.xtal_frequency(self.flasher.connection())
            .unwrap_or_else(|_| chip.default_xtal_frequency())
    }
    fn secure_download_mode(&self) -> bool {
        self.flasher.secure_download_mode()
    }
    fn flash_size(&mut self) -> Result<FlashSize, String> {
        let jedec = read_flash_jedec(&mut self.flasher)?;
        let size = flash_size_from_jedec(jedec)?;
        self.flasher.set_flash_size(size);
        Ok(size)
    }
    fn erase_flash(&mut self) -> Result<(), String> {
        self.flasher
            .erase_flash()
            .map_err(|error| format!("整片擦除失败：{}", error_chain(&error)))
    }
    fn write_images(
        &mut self,
        segments: &[(u32, &[u8])],
        progress: &mut dyn ProgressCallbacks,
    ) -> Result<(), String> {
        let padded: Vec<Vec<u8>> = segments
            .iter()
            .map(|(_, data)| {
                let mut padded = data.to_vec();
                while !padded.len().is_multiple_of(4) {
                    padded.push(0xFF);
                }
                padded
            })
            .collect();
        let espflash_segments: Vec<Segment<'_>> = segments
            .iter()
            .zip(&padded)
            .map(|((offset, _), data)| Segment::new(*offset, data))
            .collect();
        self.flasher
            .write_bins_to_flash(&espflash_segments, progress)
            .map_err(|error| {
                format!(
                    "ESP 写入/校验失败：{}\n未执行最后复位，目标可能仍在下载模式；请检查供电、串口和固件地址。",
                    error_chain(&error)
                )
            })
    }
    fn reset(&mut self, method: ResetMethod) -> Result<(), String> {
        let chip = self.flasher.chip();
        let connection = self.flasher.connection();
        match method {
            ResetMethod::Serial => connection.reset(),
            // write_bins_to_flash already closed the transfer with FlashDeflEnd.
            // A second END gets C6 00 (not in flash mode) from the S31 stub.
            // Use the chip's RTC WDT directly, as esptool does on S31 USB-OTG.
            ResetMethod::RtcWatchdog => chip.rtc_wdt_reset(connection),
        }
        .map_err(|error| error_chain(&error))
    }
}

fn flash_size_from_jedec(jedec: u32) -> Result<FlashSize, String> {
    let manufacturer = jedec as u8;
    if manufacturer == 0 || manufacturer == 0xFF {
        return Err(format!("无效的 Flash JEDEC ID {jedec:#08X}，未执行擦写。"));
    }
    FlashSize::from_detected((jedec >> 16) as u8).map_err(|error| {
        format!(
            "无法可靠识别 Flash 容量（JEDEC {jedec:#08X}）：{error}；不采用默认 4 MiB，未执行擦写。"
        )
    })
}

// Flasher::flash_detect() silently falls back to 4 MiB for unknown capacity IDs.
// Use its public SPI-register API to read JEDEC 0x9F strictly, then restore all
// registers modified here. This probes SPI only; it never erases flash/reset.
fn read_flash_jedec(flasher: &mut Flasher) -> Result<u32, String> {
    let registers = flasher.chip().spi_registers();
    let connection = flasher.connection();
    let mut addresses = vec![
        registers.usr(),
        registers.usr1(),
        registers.usr2(),
        registers.w0(),
    ];
    if let Some(address) = registers.miso_length() {
        addresses.push(address);
    }
    let mut saved = Vec::new();
    for address in addresses {
        let value = connection
            .read_reg(address)
            .map_err(|error| format!("读取 SPI 配置失败：{error}；未执行擦写。"))?;
        saved.push((address, value));
    }
    let result = (|| -> Result<u32, String> {
        connection
            .write_reg(registers.usr(), (1 << 31) | (1 << 28), None)
            .map_err(|error| error.to_string())?;
        connection
            .write_reg(registers.usr2(), (7 << 28) | 0x9F, None)
            .map_err(|error| error.to_string())?;
        let (address, value) = registers
            .miso_length()
            .map_or((registers.usr1(), 23 << 8), |address| (address, 23));
        connection
            .write_reg(address, value, None)
            .map_err(|error| error.to_string())?;
        connection
            .write_reg(registers.w0(), 0, None)
            .map_err(|error| error.to_string())?;
        connection
            .write_reg(registers.cmd(), 1 << 18, None)
            .map_err(|error| error.to_string())?;
        for _ in 0..11 {
            std::thread::sleep(Duration::from_millis(1));
            if connection
                .read_reg(registers.cmd())
                .map_err(|error| error.to_string())?
                & (1 << 18)
                == 0
            {
                return connection
                    .read_reg(registers.w0())
                    .map_err(|error| error.to_string());
            }
        }
        Err("SPI JEDEC 容量探测超时".to_string())
    })();
    let mut restore_errors = Vec::new();
    for (address, value) in saved.into_iter().rev() {
        if let Err(error) = connection.write_reg(address, value, None) {
            restore_errors.push(error.to_string());
        }
    }
    if !restore_errors.is_empty() {
        return Err(format!(
            "恢复 SPI 配置失败：{}；未执行擦写。",
            restore_errors.join("；")
        ));
    }
    result.map_err(|error| format!("读取 Flash JEDEC ID 失败：{error}；未执行擦写。"))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::Write;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    fn write_u16(bytes: &mut [u8], offset: usize, value: u16) {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    #[derive(Default)]
    struct TestSection {
        name: u32,
        kind: u32,
        flags: u32,
        address: u32,
        offset: u32,
        size: u32,
        link: u32,
        info: u32,
        alignment: u32,
        entry_size: u32,
    }

    fn write_section_header(elf: &mut [u8], shoff: usize, index: usize, section: &TestSection) {
        const SHENT_SIZE: usize = 40;
        let base = shoff + index * SHENT_SIZE;
        write_u32(elf, base, section.name);
        write_u32(elf, base + 4, section.kind);
        write_u32(elf, base + 8, section.flags);
        write_u32(elf, base + 12, section.address);
        write_u32(elf, base + 16, section.offset);
        write_u32(elf, base + 20, section.size);
        write_u32(elf, base + 24, section.link);
        write_u32(elf, base + 28, section.info);
        write_u32(elf, base + 32, section.alignment);
        write_u32(elf, base + 36, section.entry_size);
    }

    fn minimal_idf_elf(target_marker: Option<&[u8]>, appdesc_size: usize) -> Vec<u8> {
        const APPDESC_ADDRESS: u32 = 0x4023_0020;
        const APPDESC_OFFSET: usize = 0x100;
        const SYMTAB_SIZE: usize = 32;
        const SHSTR: &[u8] = b"\0.flash.appdesc\0.symtab\0.strtab\0.shstrtab\0";
        const SHENT_SIZE: usize = 40;
        const SECTION_COUNT: usize = 5;

        let align4 = |value: usize| value.div_ceil(4) * 4;
        let marker = target_marker.unwrap_or_default();
        let symtab_offset = align4(APPDESC_OFFSET + appdesc_size);
        let strtab_offset = symtab_offset + SYMTAB_SIZE;
        let strtab_size = 1 + marker.len() + 1;
        let shstr_offset = align4(strtab_offset + strtab_size);
        let shoff = align4(shstr_offset + SHSTR.len());
        let mut elf = vec![0_u8; shoff + SECTION_COUNT * SHENT_SIZE];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 1; // ELFCLASS32
        elf[5] = 1; // ELFDATA2LSB
        elf[6] = 1; // EV_CURRENT

        write_u16(&mut elf, 16, 2); // ET_EXEC
        write_u16(&mut elf, 18, 243); // EM_RISCV
        write_u32(&mut elf, 20, 1);
        write_u32(&mut elf, 24, 0x4000_0020);
        write_u32(&mut elf, 32, shoff as u32);
        write_u16(&mut elf, 40, 52);
        write_u16(&mut elf, 46, SHENT_SIZE as u16);
        write_u16(&mut elf, 48, SECTION_COUNT as u16);
        write_u16(&mut elf, 50, 4);

        write_u32(&mut elf, APPDESC_OFFSET, 0xABCD_5432);
        if !marker.is_empty() {
            elf[strtab_offset + 1..strtab_offset + 1 + marker.len()].copy_from_slice(marker);
            write_u32(&mut elf, symtab_offset + 16, 1);
            elf[symtab_offset + 28] = 0x10; // STB_GLOBAL | STT_NOTYPE
        }
        write_u16(&mut elf, symtab_offset + 30, 0xFFF1); // SHN_ABS

        elf[shstr_offset..shstr_offset + SHSTR.len()].copy_from_slice(SHSTR);
        write_section_header(
            &mut elf,
            shoff,
            1,
            &TestSection {
                name: 1,
                kind: 1,  // SHT_PROGBITS
                flags: 2, // SHF_ALLOC
                address: APPDESC_ADDRESS,
                offset: APPDESC_OFFSET as u32,
                size: appdesc_size as u32,
                alignment: 4,
                ..Default::default()
            },
        );
        write_section_header(
            &mut elf,
            shoff,
            2,
            &TestSection {
                name: 16,
                kind: 2, // SHT_SYMTAB
                offset: symtab_offset as u32,
                size: SYMTAB_SIZE as u32,
                link: 3,
                info: 1,
                alignment: 4,
                entry_size: 16,
                ..Default::default()
            },
        );
        write_section_header(
            &mut elf,
            shoff,
            3,
            &TestSection {
                name: 24,
                kind: 3, // SHT_STRTAB
                offset: strtab_offset as u32,
                size: strtab_size as u32,
                alignment: 1,
                ..Default::default()
            },
        );
        write_section_header(
            &mut elf,
            shoff,
            4,
            &TestSection {
                name: 32,
                kind: 3, // SHT_STRTAB
                offset: shstr_offset as u32,
                size: SHSTR.len() as u32,
                alignment: 1,
                ..Default::default()
            },
        );
        elf
    }

    struct TestBin(PathBuf);
    impl TestBin {
        fn new(extension: &str, bytes: &[u8]) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "anylink-esp-{}-{}.{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
                extension
            ));
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap();
            file.write_all(bytes).unwrap();
            Self(path)
        }
        fn request(&self) -> EspFlashRequest {
            EspFlashRequest {
                port: "not-a-real-port".to_string(),
                images: vec![EspImage {
                    path: self.0.clone(),
                    offset: 0,
                }],
                manifest: None,
                baud: CONNECT_BAUD,
                elf_flash_mode: EspElfFlashMode::Dio,
                elf_flash_frequency: EspElfFlashFrequency::Auto,
                verify: true,
                chip_erase: false,
                reset_after_flash: false,
            }
        }
    }
    impl Drop for TestBin {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    struct FakeDevice {
        calls: Rc<RefCell<Vec<&'static str>>>,
        capacity: u64,
        secure: bool,
        verify: bool,
        link: EspLink,
        fail_reset: bool,
        finish: bool,
        fail_write: bool,
        fail_on_write: Option<usize>,
        write_count: usize,
    }
    impl FakeDevice {
        fn new(calls: Rc<RefCell<Vec<&'static str>>>) -> Self {
            Self {
                calls,
                capacity: 4 * 1024 * 1024,
                secure: false,
                verify: true,
                link: EspLink::Serial,
                fail_reset: false,
                finish: true,
                fail_write: false,
                fail_on_write: None,
                write_count: 0,
            }
        }
    }
    impl FlashDevice for FakeDevice {
        fn link(&self) -> EspLink {
            self.link
        }
        fn chip(&self) -> Chip {
            match self.link {
                EspLink::Serial => Chip::Esp32,
                EspLink::S31UsbOtg { .. } => Chip::Esp32s31,
            }
        }
        fn xtal_frequency(&mut self) -> XtalFrequency {
            XtalFrequency::_40Mhz
        }
        fn secure_download_mode(&self) -> bool {
            self.secure
        }
        fn flash_size(&mut self) -> Result<FlashSize, String> {
            self.calls.borrow_mut().push("capacity");
            Ok(if self.capacity <= 4 * 1024 * 1024 {
                FlashSize::_4Mb
            } else {
                FlashSize::_16Mb
            })
        }
        fn erase_flash(&mut self) -> Result<(), String> {
            self.calls.borrow_mut().push("erase");
            Ok(())
        }
        fn write_images(
            &mut self,
            segments: &[(u32, &[u8])],
            progress: &mut dyn ProgressCallbacks,
        ) -> Result<(), String> {
            for (offset, _) in segments {
                self.write_count += 1;
                self.calls.borrow_mut().push("write");
                if self.fail_on_write == Some(self.write_count) {
                    return Err("指定镜像写入失败".to_string());
                }
                progress.init(*offset, 2);
                progress.update(1);
                progress.update(2);
                if self.verify {
                    progress.verifying();
                }
                if self.fail_write {
                    return Err("校验失败".to_string());
                }
                if self.finish {
                    progress.finish(false);
                }
            }
            Ok(())
        }
        fn reset(&mut self, method: ResetMethod) -> Result<(), String> {
            self.calls.borrow_mut().push(match method {
                ResetMethod::Serial => "reset",
                ResetMethod::RtcWatchdog => "watchdog",
            });
            if self.fail_reset {
                return Err("寄存器写入失败".to_string());
            }
            Ok(())
        }
    }

    #[test]
    fn offset_accepts_trim_hex_and_decimal() {
        for (text, expected) in [
            (" 0x1000 ", 4096),
            ("0X2000", 8192),
            ("4096", 4096),
            ("0", 0),
            ("0xFFFFF000", 0xFFFFF000),
        ] {
            assert_eq!(parse_offset(text).unwrap(), expected);
        }
    }

    #[test]
    fn offset_rejects_empty_invalid_overflow_and_unaligned() {
        for text in [
            "",
            "  ",
            "0x",
            "0X",
            "-4096",
            "+4096",
            "0xGG",
            "1_000",
            "0x100000000",
            "4294967296",
            "4097",
        ] {
            assert!(parse_offset(text).is_err(), "{text}");
        }
    }

    #[test]
    fn bin_validation_checks_extension_nonempty_and_missing_file() {
        let good = TestBin::new("BiN", &[1, 2, 3]);
        assert_eq!(validate_bin_path(&good.0).unwrap(), 3);
        let wrong = TestBin::new("hex", &[1]);
        assert!(validate_bin_path(&wrong.0).unwrap_err().contains(".bin"));
        let empty = TestBin::new("bin", &[]);
        assert!(validate_bin_path(&empty.0).unwrap_err().contains("为空"));
        assert!(validate_bin_path(&good.0.with_extension("missing.bin")).is_err());
    }

    #[test]
    fn layout_checks_capacity_padding_and_32_bit_bounds() {
        assert!(validate_layout(0x1000, 0x1000, Some(0x2000)).is_ok());
        assert!(validate_layout(0x1000, 0x1001, Some(0x2000)).is_err());
        assert!(validate_layout(0, 1, Some(1)).is_err());
        assert!(validate_layout(0xFFFFF000, 0x1000, None).is_ok());
        assert!(validate_layout(0xFFFFF000, 0x1001, None).is_err());
        assert!(validate_layout(0, u64::MAX, None).is_err());
        assert!(validate_layout(0, u64::from(u32::MAX), None).is_err());
        assert!(validate_layout(1, 1, None).is_err());
    }

    #[test]
    fn unknown_jedec_capacity_is_not_assumed_to_be_four_mib() {
        assert_eq!(
            flash_size_from_jedec(0x1640EF).unwrap().size(),
            4 * 1024 * 1024
        );
        for id in [0, 0xFFFFFF, 0xFF40EF, 0xFF40C8] {
            assert!(flash_size_from_jedec(id).is_err());
        }
    }

    #[test]
    fn s31_stub_resource_decodes_and_fits_usb_otg_block_limit() {
        assert_eq!(stub_u32("entry").unwrap(), 788_538_252);
        let segments = s31_stub_segments().unwrap();
        assert_eq!(segments[0].0, 788_533_248);
        assert_eq!(segments[0].1.len(), 7512);
        assert_eq!(segments[1].0, 788_647_352);
        assert_eq!(segments[1].1.len(), 204);
        assert_eq!(ESP32S31_USB_OTG_RAM_BLOCK_SIZE, 0x800);
        for (_, data) in &segments {
            assert!(
                data.chunks(ESP32S31_USB_OTG_RAM_BLOCK_SIZE)
                    .all(|block| block.len() <= 0x800)
            );
            assert_eq!(
                data.len().div_ceil(ESP32S31_USB_OTG_RAM_BLOCK_SIZE),
                data.chunks(0x800).count()
            );
        }
        assert!(stub_bytes("not-a-field").is_err());
        assert_eq!(decode_base64("T2hhaQ==").unwrap(), b"Ohai");
    }

    #[test]
    fn policy_never_automatically_resets_before_or_after_write() {
        let (after, before) = connection_policy();
        assert_eq!(before, ResetBeforeOperation::NoReset);
        assert_eq!(after, ResetAfterOperation::NoResetNoStub);
    }

    #[test]
    fn dry_run_never_calls_connector_even_with_all_destructive_flags() {
        let bin = TestBin::new("bin", &[1, 2, 3]);
        let mut request = bin.request();
        request.chip_erase = true;
        request.reset_after_flash = true;
        let mut logs = Vec::new();
        let outcome = flash_bin_with_connector(
            &request,
            true,
            &mut |event| logs.push(event),
            |_| -> Result<FakeDevice, String> {
                panic!("dry run must not enumerate, open or connect serial hardware")
            },
        )
        .unwrap();
        assert!(outcome.dry_run);
        assert!(!outcome.verified && !outcome.chip_erase && !outcome.reset_after_flash);
        assert_eq!(outcome.file_size, 3);
        assert!(logs.iter().all(|event| matches!(event, FlashEvent::Log(_))));
    }

    #[test]
    fn invalid_requests_fail_offline_before_connecting() {
        let bin = TestBin::new("bin", &[1]);
        for (port, baud, offset) in [
            ("", CONNECT_BAUD, 0),
            ("COM1", 0, 0),
            ("COM1", CONNECT_BAUD, 1),
            ("COM\0", CONNECT_BAUD, 0),
        ] {
            let mut request = bin.request();
            request.port = port.to_string();
            request.baud = baud;
            request.images[0].offset = offset;
            for dry_run in [false, true] {
                assert!(
                    flash_bin_with_connector(
                        &request,
                        dry_run,
                        &mut |_| {},
                        |_| -> Result<FakeDevice, String> {
                            panic!("invalid request must not connect")
                        }
                    )
                    .is_err()
                );
            }
        }
    }

    #[test]
    fn capacity_is_checked_before_whole_chip_erase() {
        let bin = TestBin::new("bin", &[1]);
        let mut request = bin.request();
        request.images[0].offset = 0x400000;
        request.chip_erase = true;
        let calls = Rc::new(RefCell::new(Vec::new()));
        let device = FakeDevice::new(calls.clone());
        assert!(
            flash_bin_with_connector(&request, false, &mut |_| {}, |_| Ok(device))
                .unwrap_err()
                .contains("容量")
        );
        assert_eq!(*calls.borrow(), vec!["capacity"]);
    }

    #[test]
    fn secure_download_is_rejected_before_capacity_erase_or_write() {
        let bin = TestBin::new("bin", &[1]);
        let mut request = bin.request();
        request.chip_erase = true;
        request.reset_after_flash = true;
        for verify in [false, true] {
            request.verify = verify;
            let calls = Rc::new(RefCell::new(Vec::new()));
            let mut device = FakeDevice::new(calls.clone());
            device.secure = true;
            assert!(
                flash_bin_with_connector(&request, false, &mut |_| {}, |_| Ok(device))
                    .unwrap_err()
                    .contains("Secure Download Mode")
            );
            assert!(calls.borrow().is_empty());
        }
    }

    #[test]
    fn normal_flash_verifies_and_only_resets_when_requested() {
        let bin = TestBin::new("bin", &[1, 2, 3]);
        for reset in [false, true] {
            let mut request = bin.request();
            request.reset_after_flash = reset;
            let calls = Rc::new(RefCell::new(Vec::new()));
            let device = FakeDevice::new(calls.clone());
            let mut events = Vec::new();
            let outcome =
                flash_bin_with_connector(&request, false, &mut |event| events.push(event), |_| {
                    Ok(device)
                })
                .unwrap();
            assert!(outcome.verified);
            assert_eq!(outcome.reset_after_flash, reset);
            assert_eq!(
                *calls.borrow(),
                if reset {
                    vec!["capacity", "write", "reset"]
                } else {
                    vec!["capacity", "write"]
                }
            );
            let counts: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    FlashEvent::Progress(update) if update.operation == FlashOperation::Program => {
                        Some(update.current)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(counts, vec![0, 1, 2]);
            let waits: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    FlashEvent::Progress(update) if update.display_percent().is_none() => {
                        Some(update.operation)
                    }
                    _ => None,
                })
                .collect();
            let mut expected = vec![
                FlashOperation::Connect,
                FlashOperation::Fill,
                FlashOperation::Verify,
                FlashOperation::Finalize,
            ];
            if reset {
                expected.push(FlashOperation::Reset);
            }
            assert_eq!(waits, expected);
            assert!(
                events
                    .iter()
                    .all(|event| !matches!(event, FlashEvent::Log(log) if log.contains("暂停")))
            );
        }
    }

    #[test]
    fn explicit_chip_erase_occurs_after_capacity_and_before_write() {
        let bin = TestBin::new("bin", &[1]);
        let mut request = bin.request();
        request.chip_erase = true;
        let calls = Rc::new(RefCell::new(Vec::new()));
        let device = FakeDevice::new(calls.clone());
        let outcome =
            flash_bin_with_connector(&request, false, &mut |_| {}, |_| Ok(device)).unwrap();
        assert!(outcome.chip_erase);
        assert_eq!(*calls.borrow(), vec!["capacity", "erase", "write"]);
    }

    #[test]
    fn disabled_verification_is_reported_accurately() {
        let bin = TestBin::new("bin", &[1]);
        let mut request = bin.request();
        request.verify = false;
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut device = FakeDevice::new(calls);
        device.verify = false;
        let outcome =
            flash_bin_with_connector(&request, false, &mut |_| {}, |_| Ok(device)).unwrap();
        assert!(!outcome.verified);
    }

    #[test]
    fn s31_otg_always_verifies_and_only_uses_the_watchdog_when_requested() {
        let bin = TestBin::new("bin", &[1, 2, 3, 4]);
        let mut request = bin.request();
        for (reused_stub, verify, reset) in [
            (false, false, true),
            (true, false, true),
            (false, true, true),
            (true, true, true),
            (false, false, false),
            (true, true, false),
        ] {
            request.verify = verify;
            request.reset_after_flash = reset;
            let calls = Rc::new(RefCell::new(Vec::new()));
            let mut device = FakeDevice::new(calls.clone());
            device.link = EspLink::S31UsbOtg { reused_stub };
            let outcome =
                flash_bin_with_connector(&request, false, &mut |_| {}, |_| Ok(device)).unwrap();
            assert!(outcome.verified);
            assert_eq!(outcome.reset_after_flash, reset);
            assert_eq!(
                *calls.borrow(),
                if reset {
                    vec!["capacity", "write", "watchdog"]
                } else {
                    vec!["capacity", "write"]
                }
            );
        }
    }

    #[test]
    fn s31_watchdog_error_preserves_verified_status_without_retrying_reset() {
        let bin = TestBin::new("bin", &[1]);
        let mut request = bin.request();
        request.verify = false;
        request.reset_after_flash = true;
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut device = FakeDevice::new(calls.clone());
        device.link = EspLink::S31UsbOtg { reused_stub: false };
        device.fail_reset = true;
        let error =
            flash_bin_with_connector(&request, false, &mut |_| {}, |_| Ok(device)).unwrap_err();
        assert!(error.contains("固件写入并校验完成"));
        assert!(error.contains("看门狗复位失败：寄存器写入失败"));
        assert!(error.contains("EN / RESET"));
        assert_eq!(*calls.borrow(), vec!["capacity", "write", "watchdog"]);
    }

    #[test]
    fn forced_protocol_verification_without_finish_does_not_reset() {
        let bin = TestBin::new("bin", &[1]);
        let mut request = bin.request();
        request.verify = false;
        request.reset_after_flash = true;
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut device = FakeDevice::new(calls.clone());
        device.link = EspLink::S31UsbOtg { reused_stub: true };
        device.finish = false;
        let mut stages = Vec::new();
        let error = flash_bin_with_connector(
            &request,
            false,
            &mut |event| {
                if let FlashEvent::Progress(update) = event {
                    stages.push((update.operation, update.display_percent()));
                }
            },
            |_| Ok(device),
        )
        .unwrap_err();
        assert_eq!(stages.last(), Some(&(FlashOperation::Verify, None)));
        assert!(!stages.iter().any(|(op, _)| *op == FlashOperation::Reset));
        assert!(error.contains("未收到真实 Flash 校验完成回调"));
        assert_eq!(*calls.borrow(), vec!["capacity", "write"]);
    }

    #[test]
    fn failed_or_missing_verification_does_not_reset() {
        let bin = TestBin::new("bin", &[1]);
        let mut request = bin.request();
        request.reset_after_flash = true;
        for missing_callback in [false, true] {
            let calls = Rc::new(RefCell::new(Vec::new()));
            let mut device = FakeDevice::new(calls.clone());
            device.fail_write = !missing_callback;
            device.verify = !missing_callback;
            assert!(
                flash_bin_with_connector(&request, false, &mut |_| {}, |_| Ok(device)).is_err()
            );
            assert_eq!(*calls.borrow(), vec!["capacity", "write"]);
        }
    }

    #[test]
    fn verification_started_but_not_finished_does_not_reset() {
        let bin = TestBin::new("bin", &[1]);
        let mut request = bin.request();
        request.reset_after_flash = true;
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut device = FakeDevice::new(calls.clone());
        device.finish = false;
        let error =
            flash_bin_with_connector(&request, false, &mut |_| {}, |_| Ok(device)).unwrap_err();
        assert!(error.contains("未收到真实 Flash 校验完成回调"));
        assert_eq!(*calls.borrow(), vec!["capacity", "write"]);
    }

    #[test]
    fn multi_image_plan_rejects_sector_overlap_before_connecting() {
        let first = TestBin::new("bin", &vec![0xAA; 4097]);
        let second = TestBin::new("bin", &[0xBB; 4]);
        let mut request = first.request();
        request.images = vec![
            EspImage {
                path: first.0.clone(),
                offset: 0,
            },
            EspImage {
                path: second.0.clone(),
                offset: 0x1000,
            },
        ];
        request.chip_erase = true;
        for dry_run in [true, false] {
            let error = flash_bin_with_connector(
                &request,
                dry_run,
                &mut |_| {},
                |_| -> Result<FakeDevice, String> {
                    panic!("overlap must fail before any serial connection")
                },
            )
            .unwrap_err();
            assert!(error.contains("扇区范围重叠"), "{error}");
        }
    }

    #[test]
    fn multi_image_flashes_all_segments_then_resets_once() {
        let first = TestBin::new("bin", &[1, 2, 3, 4]);
        let second = TestBin::new("bin", &[5, 6, 7, 8]);
        let mut request = first.request();
        request.images = vec![
            EspImage {
                path: first.0.clone(),
                offset: 0,
            },
            EspImage {
                path: second.0.clone(),
                offset: 0x1000,
            },
        ];
        request.chip_erase = true;
        request.reset_after_flash = true;
        let calls = Rc::new(RefCell::new(Vec::new()));
        let device = FakeDevice::new(calls.clone());
        let mut events = Vec::new();
        let outcome =
            flash_bin_with_connector(&request, false, &mut |event| events.push(event), |_| {
                Ok(device)
            })
            .unwrap();
        assert!(outcome.verified);
        assert_eq!(outcome.image_count, 2);
        assert_eq!(outcome.file_size, 8);
        let mut waits = 0;
        let mut confirmed = 0;
        for event in events {
            match event {
                FlashEvent::Progress(update) if update.operation == FlashOperation::Verify => {
                    assert_eq!(waits, confirmed);
                    assert_eq!(update.display_percent(), None);
                    waits += 1;
                }
                FlashEvent::Log(line) if line.contains("MD5 校验通过") => {
                    confirmed += 1;
                    assert_eq!(confirmed, waits);
                    assert!(line.contains(&format!("镜像 {confirmed}/2")) && line.contains("用时"));
                }
                FlashEvent::Progress(update) if update.operation == FlashOperation::Reset => {
                    assert_eq!(confirmed, 2);
                }
                _ => {}
            }
        }
        assert_eq!(confirmed, 2);
        assert_eq!(
            *calls.borrow(),
            vec!["capacity", "erase", "write", "write", "reset"]
        );
    }

    #[test]
    fn multi_image_failure_on_later_segment_does_not_reset() {
        let first = TestBin::new("bin", &[1, 2, 3, 4]);
        let second = TestBin::new("bin", &[5, 6, 7, 8]);
        let mut request = first.request();
        request.images = vec![
            EspImage {
                path: first.0.clone(),
                offset: 0,
            },
            EspImage {
                path: second.0.clone(),
                offset: 0x1000,
            },
        ];
        request.reset_after_flash = true;
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut device = FakeDevice::new(calls.clone());
        device.fail_on_write = Some(2);
        let error =
            flash_bin_with_connector(&request, false, &mut |_| {}, |_| Ok(device)).unwrap_err();
        assert!(error.contains("指定镜像写入失败"), "{error}");
        assert_eq!(*calls.borrow(), vec!["capacity", "write", "write"]);
    }

    #[test]
    fn multi_image_capacity_is_checked_before_whole_chip_erase() {
        let first = TestBin::new("bin", &[1, 2, 3, 4]);
        let second = TestBin::new("bin", &vec![0xAA; 4097]);
        let mut request = first.request();
        request.images = vec![
            EspImage {
                path: first.0.clone(),
                offset: 0,
            },
            EspImage {
                path: second.0.clone(),
                offset: 0x3FF000,
            },
        ];
        request.chip_erase = true;
        let calls = Rc::new(RefCell::new(Vec::new()));
        let device = FakeDevice::new(calls.clone());
        let error =
            flash_bin_with_connector(&request, false, &mut |_| {}, |_| Ok(device)).unwrap_err();
        assert!(error.contains("容量"), "{error}");
        assert_eq!(*calls.borrow(), vec!["capacity"]);
    }

    #[test]
    fn flasher_args_manifest_runs_through_the_same_offline_plan() {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "anylink-esp-manifest-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("bootloader.bin"), [1_u8; 16]).unwrap();
        std::fs::write(directory.join("app.bin"), [2_u8; 32]).unwrap();
        std::fs::write(
            directory.join("flasher_args.json"),
            r#"{"flash_files":{"0x2000":"bootloader.bin","0x20000":"app.bin"}}"#,
        )
        .unwrap();
        let request = EspFlashRequest {
            port: "OFFLINE".to_string(),
            images: Vec::new(),
            manifest: Some(directory.join("flasher_args.json")),
            baud: CONNECT_BAUD,
            elf_flash_mode: EspElfFlashMode::Dio,
            elf_flash_frequency: EspElfFlashFrequency::Auto,
            verify: true,
            chip_erase: false,
            reset_after_flash: false,
        };
        let mut logs = Vec::new();
        let outcome = flash_bin_with_connector(
            &request,
            true,
            &mut |event| logs.push(event),
            |_| -> Result<FakeDevice, String> { panic!("manifest dry run must stay offline") },
        )
        .unwrap();
        assert_eq!(outcome.image_count, 2);
        assert_eq!(outcome.file_size, 48);
        assert!(
            logs.iter()
                .any(|event| matches!(event, FlashEvent::Log(log) if log.contains("镜像 2/2")))
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn invalid_elf_is_rejected_offline_before_connecting() {
        let elf = TestBin::new("elf", b"not an elf");
        let request = elf.request();
        let error = flash_bin_with_connector(
            &request,
            true,
            &mut |_| {},
            |_| -> Result<FakeDevice, String> { panic!("invalid ELF must be rejected offline") },
        )
        .unwrap_err();
        assert!(error.contains("ELF 校验失败"), "{error}");
    }

    #[test]
    fn target_marker_fallback_is_conservative() {
        assert_eq!(
            target_marker_names("...IDF_TARGET_ESP32S31..."),
            vec!["esp32s31"]
        );
        assert_eq!(target_marker_names("IDF_TARGET_ESP32"), vec!["esp32"]);
        assert!(target_marker_names("MY_IDF_TARGET_ESP32S3").is_empty());
        assert!(target_marker_names("IDF_TARGET_ESP32S310").is_empty());
        assert!(target_marker_names("not an elf").is_empty());

        let conflict = target_marker_names("IDF_TARGET_ESP32S3.IDF_TARGET_ESP32S31");
        assert_eq!(conflict, vec!["esp32s3", "esp32s31"]);
        let error = resolve_target_markers(conflict).unwrap_err();
        assert!(error.contains("多个不同的 IDF_TARGET"), "{error}");

        let symbol_elf = minimal_idf_elf(Some(b"IDF_TARGET_ESP32S31"), 0x100);
        assert_eq!(
            chip_from_target_symbols(&symbol_elf).unwrap(),
            Some(Chip::Esp32s31)
        );
        let data_only_elf = minimal_idf_elf(None, 0x100);
        assert_eq!(chip_from_target_symbols(&data_only_elf).unwrap(), None);
    }

    #[test]
    fn minimal_idf_elf_converts_offline_to_an_s31_app_image() {
        let elf = TestBin::new("elf", &minimal_idf_elf(Some(b"IDF_TARGET_ESP32S31"), 0x100));
        let mut request = elf.request();
        request.images[0].offset = 0x20000;
        request.elf_flash_mode = EspElfFlashMode::Qio;
        request.elf_flash_frequency = EspElfFlashFrequency::Mhz80;
        let outcome = flash_bin_with_connector(
            &request,
            true,
            &mut |_| {},
            |_| -> Result<FakeDevice, String> {
                panic!("ELF dry run must not connect to serial hardware")
            },
        )
        .unwrap();
        assert!(outcome.dry_run);
        assert_eq!(outcome.image_count, 1);
        assert!(
            outcome.file_size >= 0x140,
            "converted app image unexpectedly small: {}",
            outcome.file_size
        );

        let elf_bytes = std::fs::read(&elf.0).unwrap();
        let converted = build_elf_app_image(
            &elf_bytes,
            Chip::Esp32s31,
            XtalFrequency::_40Mhz,
            FlashSize::_16Mb,
            FlashMode::Qio,
            FlashFrequency::_80Mhz,
        )
        .unwrap();
        assert_eq!(converted[0], 0xE9);
        assert_eq!(converted[2], FlashMode::Qio as u8);
        assert_eq!(converted[3] >> 4, 4); // 16 MiB
        assert_eq!(converted[3] & 0x0F, 0xF); // 80 MHz on ESP32-S31
    }

    #[test]
    fn elf_conversion_scales_the_app_limit_to_the_detected_flash_size() {
        let elf = minimal_idf_elf(None, 1_100_000);
        let converted = build_elf_app_image(
            &elf,
            Chip::Esp32s2,
            XtalFrequency::_40Mhz,
            FlashSize::_16Mb,
            FlashMode::Dio,
            FlashFrequency::_80Mhz,
        )
        .unwrap();
        assert!(converted.len() > 1_000_000);
    }

    #[test]
    fn truncated_app_descriptor_is_rejected_without_connecting_or_panicking() {
        let elf = TestBin::new("elf", &minimal_idf_elf(Some(b"IDF_TARGET_ESP32S31"), 0x10));
        let mut request = elf.request();
        request.images[0].offset = 0x20000;
        let error = flash_images(&request, true, &mut |_| {}).unwrap_err();
        assert!(error.contains(".flash.appdesc"), "{error}");
        assert!(error.contains("256"), "{error}");
    }

    #[test]
    fn native_port_classification_and_preselection_are_conservative() {
        assert!(is_s31_otg_port(0x303A, 0x0020));
        assert!(!is_s31_otg_port(0x303A, 0x1001));
        assert!(!is_s31_otg_port(0x303A, 0x4004));
        assert!(!is_s31_otg_port(0x10C4, 0x0020));
        assert_eq!(
            passive_port_state(0x303A, 0x4004),
            EspPortState::RuntimeOnly
        );
        assert_eq!(passive_port_state(0x303A, 0x0020), EspPortState::NotProbed);
        assert_eq!(passive_port_state(0x10C4, 0xEA60), EspPortState::NotProbed);
        assert!(should_probe_download(0x303A, 0x0020));
        assert!(should_probe_download(0x303A, 0x1001));
        assert!(!should_probe_download(0x303A, 0x4004));
        assert!(!should_probe_download(0x10C4, 0xEA60));

        let port = |name: &str, vid, pid, state| EspPort {
            port_name: name.to_string(),
            description: String::new(),
            key: EspPortKey {
                vid,
                pid,
                serial_number: Some("SN".to_string()),
                interface: Some(0),
            },
            state,
        };
        let runtime = port("COM35", 0x303A, 0x4004, EspPortState::RuntimeOnly);
        let runtime_only = std::slice::from_ref(&runtime);
        assert_eq!(recommended_port(runtime_only, None), None);
        assert_eq!(recommended_port(runtime_only, Some(&runtime.key)), None);

        let download = port("COM34", 0x303A, 0x0020, EspPortState::DownloadReady);
        assert_eq!(
            recommended_port(&[runtime.clone(), download.clone()], None).as_deref(),
            Some("COM34")
        );

        let other = port("COM9", 0x303A, 0x1001, EspPortState::DownloadReady);
        assert_eq!(recommended_port(&[download.clone(), other], None), None);

        let bridge_key = EspPortKey {
            vid: 0x10C4,
            pid: 0xEA60,
            serial_number: Some("BRIDGE".to_string()),
            interface: Some(0),
        };
        let bridge = EspPort {
            port_name: "COM7".to_string(),
            description: String::new(),
            key: bridge_key.clone(),
            state: EspPortState::NotProbed,
        };
        assert_eq!(
            recommended_port(&[download, bridge], Some(&bridge_key)).as_deref(),
            Some("COM7")
        );
    }

    #[test]
    fn port_identity_restore_requires_a_unique_nonempty_serial_number() {
        let port = |name: &str, serial_number: Option<&str>, state| EspPort {
            port_name: name.to_string(),
            description: String::new(),
            key: EspPortKey {
                vid: 0x303A,
                pid: 0x1001,
                serial_number: serial_number.map(str::to_string),
                interface: Some(0),
            },
            state,
        };

        let without_serial = port("COM9", None, EspPortState::NotInDownloadMode);
        let previous_without_serial = without_serial.key.clone();
        assert_eq!(
            recommended_port(
                std::slice::from_ref(&without_serial),
                Some(&previous_without_serial)
            ),
            None
        );

        let renamed = port("COM12", Some("STABLE-SN"), EspPortState::NotInDownloadMode);
        let previous_identity = EspPortKey {
            vid: 0x303A,
            pid: 0x1001,
            serial_number: Some("stable-sn".to_string()),
            interface: Some(0),
        };
        assert_eq!(
            recommended_port(std::slice::from_ref(&renamed), Some(&previous_identity)).as_deref(),
            Some("COM12")
        );

        let duplicate = port("COM13", Some("STABLE-SN"), EspPortState::DownloadReady);
        let duplicate_ready = port("COM14", Some("STABLE-SN"), EspPortState::DownloadReady);
        assert_eq!(
            recommended_port(
                &[renamed.clone(), duplicate, duplicate_ready],
                Some(&previous_identity)
            ),
            None
        );

        let occupied_name = port("COM12", Some("DIFFERENT-SN"), EspPortState::RuntimeOnly);
        assert_eq!(
            recommended_port(
                std::slice::from_ref(&occupied_name),
                Some(&previous_identity)
            ),
            None
        );
    }

    #[test]
    fn usb_enumeration_is_sorted_and_not_limited_to_one_vendor() {
        let usb = |name: &str, vid, pid| serialport::SerialPortInfo {
            port_name: name.to_string(),
            port_type: SerialPortType::UsbPort(UsbPortInfo {
                vid,
                pid,
                serial_number: None,
                manufacturer: None,
                product: None,
                interface: None,
            }),
        };
        let ports = sorted_usb_ports(vec![
            usb("COM9", 0x10C4, 0xEA60),
            usb("COM3", 0x303A, 0x1001),
            usb("COM2", 0x1A86, 0x7523),
            usb("COM5", 0x303A, 0x0002),
            usb("COM7", 0x0403, 0x6001),
            serialport::SerialPortInfo {
                port_name: "COM1".to_string(),
                port_type: SerialPortType::Unknown,
            },
        ]);
        assert_eq!(
            ports.iter().map(|port| port.0.as_str()).collect::<Vec<_>>(),
            vec!["COM2", "COM3", "COM5", "COM7", "COM9"]
        );
    }
}
