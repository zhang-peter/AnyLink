use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::backend::ProbeKey;
use crate::backend::esp::{EspElfFlashFrequency, EspElfFlashMode, EspPortKey};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct EspImageConfig {
    pub path: PathBuf,
    pub offset: String,
    pub label: Option<String>,
    pub from_manifest: bool,
}

impl Default for EspImageConfig {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            offset: String::new(),
            label: None,
            from_manifest: false,
        }
    }
}

/// USB flashing settings are independent of debug-probe firmware and reset settings.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct EspConfig {
    pub last_port: Option<String>,
    pub last_port_key: Option<EspPortKey>,
    pub last_bin: Option<PathBuf>,
    pub last_bin_dir: Option<PathBuf>,
    pub offset: String,
    pub last_valid_offset: Option<u32>,
    pub images: Vec<EspImageConfig>,
    pub flasher_args: Option<PathBuf>,
    pub elf_flash_mode: EspElfFlashMode,
    pub elf_flash_frequency: EspElfFlashFrequency,
    pub verify: bool,
    pub chip_erase: bool,
    pub reset_after_flash: bool,
}

impl Default for EspConfig {
    fn default() -> Self {
        Self {
            last_port: None,
            last_port_key: None,
            last_bin: None,
            last_bin_dir: None,
            offset: String::new(),
            last_valid_offset: None,
            images: Vec::new(),
            flasher_args: None,
            elf_flash_mode: EspElfFlashMode::default(),
            elf_flash_frequency: EspElfFlashFrequency::default(),
            verify: true,
            chip_erase: false,
            reset_after_flash: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppConfig {
    #[serde(default)]
    pub esp_usb: bool,
    #[serde(default)]
    pub esp: EspConfig,
    #[serde(default)]
    pub last_probe: Option<ProbeKey>,
    #[serde(default)]
    pub last_target: String,
    #[serde(default)]
    pub last_hex: Option<PathBuf>,
    #[serde(default)]
    pub last_hex_dir: Option<PathBuf>,
    #[serde(default = "default_verify")]
    pub verify: bool,
    #[serde(default)]
    pub chip_erase: bool,
    #[serde(default = "default_reset_after_flash")]
    pub reset_after_flash: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            esp_usb: false,
            esp: EspConfig::default(),
            last_probe: None,
            last_target: String::new(),
            last_hex: None,
            last_hex_dir: None,
            verify: true,
            chip_erase: false,
            reset_after_flash: true,
        }
    }
}

fn default_verify() -> bool {
    true
}

fn default_reset_after_flash() -> bool {
    true
}

pub fn config_path() -> PathBuf {
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data).join("AnyLink").join("config.json");
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(home).join(".anylink").join("config.json");
    }
    PathBuf::from(".anylink-config.json")
}

pub fn load_config() -> AppConfig {
    load_config_from(&config_path())
}

pub fn save_config(config: &AppConfig) -> Result<(), String> {
    save_config_to(&config_path(), config)
}

pub fn load_config_from(path: &Path) -> AppConfig {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return AppConfig::default();
    };
    serde_json::from_str(&contents).unwrap_or_default()
}

pub fn save_config_to(path: &Path, config: &AppConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建配置目录“{}”：{error}", parent.display()))?;
    }

    let json =
        serde_json::to_string_pretty(config).map_err(|error| format!("无法序列化配置：{error}"))?;
    std::fs::write(path, json).map_err(|error| format!("无法保存配置“{}”：{error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_config_uses_expected_defaults() {
        let path = std::env::temp_dir().join("anylink-never-created-config.json");
        let config = load_config_from(&path);
        assert_eq!(config, AppConfig::default());
        assert!(config.verify);
        assert!(!config.chip_erase);
        assert!(config.reset_after_flash);
    }

    #[test]
    fn old_config_without_new_reset_setting_defaults_to_run() {
        let path = std::env::temp_dir().join(format!(
            "anylink-old-config-test-{}.json",
            std::process::id()
        ));
        std::fs::write(
            &path,
            r#"{"last_target":"STM32G491RE","verify":true,"chip_erase":false}"#,
        )
        .expect("write old config");

        let config = load_config_from(&path);
        assert!(config.reset_after_flash);
        assert_eq!(config.last_target, "STM32G491RE");
        assert!(!config.esp_usb);
        assert_eq!(config.esp, EspConfig::default());
        assert!(config.esp.verify);
        assert!(!config.esp.chip_erase);
        assert!(!config.esp.reset_after_flash);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn config_round_trips() {
        let path =
            std::env::temp_dir().join(format!("anylink-config-test-{}.json", std::process::id()));
        let config = AppConfig {
            esp_usb: true,
            esp: EspConfig {
                last_port: Some("COM7".to_string()),
                last_port_key: Some(EspPortKey {
                    vid: 0x303A,
                    pid: 0x0020,
                    serial_number: Some("SERIAL".to_string()),
                    interface: Some(0),
                }),
                last_bin: Some(PathBuf::from("C:/firmware/merged.bin")),
                last_bin_dir: Some(PathBuf::from("C:/firmware")),
                offset: "0x0".to_string(),
                last_valid_offset: Some(0),
                images: vec![EspImageConfig {
                    path: PathBuf::from("C:/firmware/merged.bin"),
                    offset: "0x0".to_string(),
                    label: Some("merged".to_string()),
                    from_manifest: true,
                }],
                flasher_args: Some(PathBuf::from("C:/firmware/flasher_args.json")),
                elf_flash_mode: EspElfFlashMode::Qio,
                elf_flash_frequency: EspElfFlashFrequency::Mhz80,
                verify: true,
                chip_erase: false,
                reset_after_flash: false,
            },
            last_probe: Some(ProbeKey {
                vendor_id: 0x0d28,
                product_id: 0x0204,
                serial_number: Some("test".to_string()),
                interface: Some(3),
            }),
            last_target: "STM32H743ZI".to_string(),
            last_hex: Some(PathBuf::from("C:/firmware/demo.hex")),
            last_hex_dir: Some(PathBuf::from("C:/firmware")),
            verify: false,
            chip_erase: true,
            reset_after_flash: true,
        };

        save_config_to(&path, &config).expect("write config");
        assert_eq!(load_config_from(&path), config);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn partial_esp_config_keeps_safe_defaults() {
        let config: AppConfig =
            serde_json::from_str(r#"{"esp_usb":true,"esp":{"last_port":"COM9"}}"#)
                .expect("read partial ESP config");
        assert_eq!(config.esp.last_port.as_deref(), Some("COM9"));
        assert!(config.esp.offset.is_empty());
        assert!(config.esp.last_port_key.is_none());
        assert!(config.esp.last_valid_offset.is_none());
        assert!(config.esp.images.is_empty());
        assert!(config.esp.flasher_args.is_none());
        assert_eq!(config.esp.elf_flash_mode, EspElfFlashMode::Dio);
        assert_eq!(config.esp.elf_flash_frequency, EspElfFlashFrequency::Auto);
        assert!(config.esp.verify);
        assert!(!config.esp.chip_erase);
        assert!(!config.esp.reset_after_flash);
        assert!(config.reset_after_flash);
    }
}
