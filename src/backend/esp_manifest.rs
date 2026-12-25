//! Offline parser for ESP-IDF `flasher_args.json` build manifests.
//!
//! This module only produces a validated image plan. It never opens a serial
//! port or changes AnyLink's download-mode/reset policy.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

const SECTOR_SIZE: u64 = 4096;
const PADDING_ALIGNMENT: u64 = 4;
const ADDRESS_SPACE: u64 = 1_u64 << 32;

const TOP_LEVEL_ROLES: [(&str, RoleKind); 6] = [
    ("bootloader", RoleKind::Bootloader),
    ("partition-table", RoleKind::PartitionTable),
    ("partition_table", RoleKind::PartitionTable),
    ("app", RoleKind::App),
    ("otadata", RoleKind::OtaData),
    ("ota_data", RoleKind::OtaData),
];
const RESERVED_TOP_LEVEL_FIELDS: [&str; 4] = [
    "flash_files",
    "flash_settings",
    "extra_esptool_args",
    "flash_extra_images",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestImage {
    pub path: PathBuf,
    pub offset: u32,
    pub label: Option<String>,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedFlasherArgs {
    pub manifest: PathBuf,
    pub images: Vec<ManifestImage>,
    pub notes: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RoleKind {
    Bootloader,
    PartitionTable,
    App,
    OtaData,
}

#[derive(Clone, Debug)]
struct ValidatedEntry {
    path: PathBuf,
    identity: PathBuf,
    offset: u32,
    size: u64,
    erase_end: u64,
    label: Option<String>,
    origin: String,
}

#[derive(Clone, Debug)]
struct RoleEntry {
    role_key: String,
    kind: Option<RoleKind>,
    entry: ValidatedEntry,
}

/// Read and parse an ESP-IDF `flasher_args.json` file from disk.
pub fn parse_flasher_args(path: &Path) -> Result<ParsedFlasherArgs, String> {
    let metadata = fs::metadata(path)
        .map_err(|error| format!("无法读取 flasher_args 清单“{}”：{error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!(
            "flasher_args 清单不是常规文件：“{}”。",
            path.display()
        ));
    }

    let bytes = fs::read(path)
        .map_err(|error| format!("无法读取 flasher_args 清单“{}”：{error}", path.display()))?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("解析 flasher_args JSON 失败：“{}”：{error}", path.display()))?;
    parse_manifest_value(path, &value)
}

/// Parse an already-decoded `flasher_args.json` value. Image paths are resolved
/// relative to `manifest_path`, while absolute image paths are preserved.
pub fn parse_manifest_value(
    manifest_path: &Path,
    value: &Value,
) -> Result<ParsedFlasherArgs, String> {
    let root = value.as_object().ok_or_else(|| {
        format!(
            "flasher_args 清单“{}”的 JSON 顶层必须是对象。",
            manifest_path.display()
        )
    })?;

    let mut notes = Vec::new();
    if has_non_null_field(root, "flash_settings") {
        notes.push(
            "已忽略 flash_settings：该字段不会改写 BIN 内容，也不会覆盖 AnyLink 的烧写策略。"
                .to_string(),
        );
    }
    if has_non_null_field(root, "extra_esptool_args") {
        notes.push(
            "已忽略 extra_esptool_args：AnyLink 仍要求手动进入下载模式，“烧写后复位”等行为由 AnyLink 设置决定。"
                .to_string(),
        );
    }

    let (has_flash_files, flash_entries) = parse_flash_files(manifest_path, root)?;

    let mut entries = Vec::new();
    for entry in flash_entries {
        insert_entry(&mut entries, entry, manifest_path)?;
    }

    for entry in parse_flash_extra_images(manifest_path, root)? {
        insert_entry(&mut entries, entry, manifest_path)?;
    }

    let role_entries = parse_top_level_roles(manifest_path, root)?;
    if has_flash_files {
        validate_roles_against_flash_files(&mut entries, &role_entries, manifest_path)?;
    } else {
        for role in role_entries {
            insert_entry(&mut entries, role.entry, manifest_path)?;
        }
    }

    if entries.is_empty() {
        return Err(format!(
            "flasher_args 清单“{}”中未找到任何可烧写镜像。",
            manifest_path.display()
        ));
    }

    entries.sort_by_key(|entry| entry.offset);
    reject_sector_overlaps(&entries, manifest_path)?;

    let images = entries
        .into_iter()
        .map(|entry| ManifestImage {
            path: entry.path,
            offset: entry.offset,
            label: entry.label,
            size: entry.size,
        })
        .collect();

    Ok(ParsedFlasherArgs {
        manifest: manifest_path.to_path_buf(),
        images,
        notes,
    })
}

fn has_non_null_field(object: &Map<String, Value>, key: &str) -> bool {
    object.get(key).is_some_and(|value| !value.is_null())
}

fn parse_flash_files(
    manifest_path: &Path,
    root: &Map<String, Value>,
) -> Result<(bool, Vec<ValidatedEntry>), String> {
    let Some(value) = root.get("flash_files") else {
        return Ok((false, Vec::new()));
    };
    let object = value.as_object().ok_or_else(|| {
        format!(
            "flasher_args 清单“{}”中的 flash_files 必须是“地址 -> 文件路径”的 JSON 对象。",
            manifest_path.display()
        )
    })?;

    let mut entries = Vec::with_capacity(object.len());
    for (raw_offset, raw_path) in object {
        let location = format!("flash_files 条目“{raw_offset}”");
        let offset = parse_address_text(raw_offset, manifest_path, &location)?;
        let path = raw_path.as_str().ok_or_else(|| {
            format!(
                "flasher_args 清单“{}”中的 {location}（地址 {offset:#X}）必须指向一个文件路径字符串。",
                manifest_path.display()
            )
        })?;
        let entry = make_validated_entry(
            manifest_path,
            offset,
            path,
            None,
            format!("flash_files 条目“{raw_offset}”"),
        )?;
        entries.push(entry);
    }

    Ok((true, entries))
}

fn parse_flash_extra_images(
    manifest_path: &Path,
    root: &Map<String, Value>,
) -> Result<Vec<ValidatedEntry>, String> {
    let Some(value) = root.get("flash_extra_images") else {
        return Ok(Vec::new());
    };

    match value {
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let location = format!("flash_extra_images[{index}]");
                let object = item.as_object().ok_or_else(|| {
                    format!(
                        "flasher_args 清单“{}”中的 {location} 必须是包含 offset 与 file/filename 的对象。",
                        manifest_path.display()
                    )
                })?;
                parse_image_object(manifest_path, &location, object, None)
            })
            .collect(),
        Value::Object(object) if looks_like_extra_images_object(object) => {
            let entry =
                parse_image_object(manifest_path, "flash_extra_images", object, None)?;
            Ok(vec![entry])
        }
        Value::Object(object) => {
            let mut entries = Vec::with_capacity(object.len());
            for (key, item) in object {
                let location = format!("flash_extra_images 条目“{key}”");
                let item_object = item.as_object().ok_or_else(|| {
                    format!(
                        "flasher_args 清单“{}”中的 {location} 必须是包含 offset 与 file/filename 的对象。",
                        manifest_path.display()
                    )
                })?;
                entries.push(parse_image_object(
                    manifest_path,
                    &location,
                    item_object,
                    Some(key.clone()),
                )?);
            }
            Ok(entries)
        }
        _ => Err(format!(
            "flasher_args 清单“{}”中的 flash_extra_images 必须是镜像对象数组、单个镜像对象或按名称索引的镜像对象。",
            manifest_path.display()
        )),
    }
}

fn looks_like_image_object(object: &Map<String, Value>) -> bool {
    object.contains_key("offset") && has_image_path(object)
}

fn looks_like_extra_images_object(object: &Map<String, Value>) -> bool {
    object.contains_key("offset") || has_image_path(object)
}

fn has_image_path(object: &Map<String, Value>) -> bool {
    object.contains_key("file") || object.contains_key("filename")
}

fn parse_top_level_roles(
    manifest_path: &Path,
    root: &Map<String, Value>,
) -> Result<Vec<RoleEntry>, String> {
    let mut roles: Vec<RoleEntry> = Vec::new();

    for &(role_key, kind) in &TOP_LEVEL_ROLES {
        let Some(value) = root.get(role_key) else {
            continue;
        };
        let location = format!("顶层角色“{role_key}”");
        let object = value.as_object().ok_or_else(|| {
            format!(
                "flasher_args 清单“{}”中的 {location} 必须是包含 offset 与 file/filename 的对象。",
                manifest_path.display()
            )
        })?;
        let entry =
            parse_image_object(manifest_path, &location, object, Some(role_key.to_string()))?;

        if let Some(previous) = roles.iter().find(|role| role.kind == Some(kind)) {
            if previous.entry.offset == entry.offset && previous.entry.identity == entry.identity {
                continue;
            }
            return Err(format!(
                "flasher_args 清单“{}”中顶层角色“{}”（地址 {:#X}，文件“{}”）与顶层角色“{role_key}”（地址 {:#X}，文件“{}”）冲突。",
                manifest_path.display(),
                previous.role_key,
                previous.entry.offset,
                previous.entry.path.display(),
                entry.offset,
                entry.path.display()
            ));
        }

        roles.push(RoleEntry {
            role_key: role_key.to_string(),
            kind: Some(kind),
            entry,
        });
    }

    // ESP-IDF can also emit custom flash targets at the top level. Their names
    // vary by project, so recognise any object carrying image fields while
    // leaving unrelated metadata fields untouched.
    for (role_key, value) in root {
        if TOP_LEVEL_ROLES
            .iter()
            .any(|(known_key, _)| known_key == role_key)
            || RESERVED_TOP_LEVEL_FIELDS.contains(&role_key.as_str())
        {
            continue;
        }
        let Some(object) = value.as_object() else {
            continue;
        };
        if !looks_like_image_object(object) {
            continue;
        }

        let location = format!("顶层角色“{role_key}”");
        let entry = parse_image_object(manifest_path, &location, object, Some(role_key.clone()))?;
        roles.push(RoleEntry {
            role_key: role_key.clone(),
            kind: None,
            entry,
        });
    }

    Ok(roles)
}

fn parse_image_object(
    manifest_path: &Path,
    location: &str,
    object: &Map<String, Value>,
    fallback_label: Option<String>,
) -> Result<ValidatedEntry, String> {
    let raw_offset = object.get("offset").ok_or_else(|| {
        format!(
            "flasher_args 清单“{}”中的 {location} 缺少 offset 字段。",
            manifest_path.display()
        )
    })?;
    let offset = parse_address_value(raw_offset, manifest_path, location)?;
    let raw_path = extract_image_path(object, manifest_path, location, offset)?;
    let resolved_path = resolve_image_path(manifest_path, Path::new(&raw_path));

    reject_encrypted_image(object, manifest_path, location, offset, &resolved_path)?;

    let label = extract_optional_label(object, manifest_path, location, offset)?.or(fallback_label);
    make_validated_entry(
        manifest_path,
        offset,
        &raw_path,
        label,
        location.to_string(),
    )
}

fn extract_image_path(
    object: &Map<String, Value>,
    manifest_path: &Path,
    location: &str,
    offset: u32,
) -> Result<String, String> {
    let file = optional_string_field(object, "file", manifest_path, location, offset)?;
    let filename = optional_string_field(object, "filename", manifest_path, location, offset)?;

    match (file, filename) {
        (Some(file), Some(filename)) if file == filename => Ok(file),
        (Some(file), Some(filename)) => Err(format!(
            "flasher_args 清单“{}”中的 {location}（地址 {offset:#X}）同时给出了不同的 file（“{file}”）与 filename（“{filename}”）。",
            manifest_path.display(),
        )),
        (Some(file), None) | (None, Some(file)) if !file.trim().is_empty() => Ok(file),
        (Some(_), None) | (None, Some(_)) | (None, None) => Err(format!(
            "flasher_args 清单“{}”中的 {location}（地址 {offset:#X}）缺少非空的 file 或 filename 字段。",
            manifest_path.display(),
        )),
    }
}

fn extract_optional_label(
    object: &Map<String, Value>,
    manifest_path: &Path,
    location: &str,
    offset: u32,
) -> Result<Option<String>, String> {
    if let Some(label) = optional_string_field(object, "label", manifest_path, location, offset)? {
        return Ok((!label.trim().is_empty()).then_some(label));
    }
    if let Some(name) = optional_string_field(object, "name", manifest_path, location, offset)? {
        return Ok((!name.trim().is_empty()).then_some(name));
    }
    Ok(None)
}

fn optional_string_field(
    object: &Map<String, Value>,
    key: &str,
    manifest_path: &Path,
    location: &str,
    offset: u32,
) -> Result<Option<String>, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(format!(
            "flasher_args 清单“{}”中的 {location}（地址 {offset:#X}）的 {key} 字段必须是字符串。",
            manifest_path.display(),
        )),
    }
}

fn reject_encrypted_image(
    object: &Map<String, Value>,
    manifest_path: &Path,
    location: &str,
    offset: u32,
    path: &Path,
) -> Result<(), String> {
    let Some(value) = object.get("encrypted") else {
        return Ok(());
    };

    let encrypted = match value {
        Value::Null => return Ok(()),
        Value::Bool(value) => *value,
        Value::String(value) if value.eq_ignore_ascii_case("true") => true,
        Value::String(value) if value.eq_ignore_ascii_case("false") => false,
        _ => {
            return Err(format!(
                "flasher_args 清单“{}”中的 {location}（地址 {offset:#X}，文件“{}”）的 encrypted 字段无效；仅支持 true/false。",
                manifest_path.display(),
                path.display()
            ));
        }
    };

    if encrypted {
        return Err(format!(
            "flasher_args 清单“{}”中的 {location}（地址 {offset:#X}，文件“{}”）标记为 encrypted=true，不支持加密镜像烧写。",
            manifest_path.display(),
            path.display()
        ));
    }
    Ok(())
}

fn parse_address_value(value: &Value, manifest_path: &Path, location: &str) -> Result<u32, String> {
    match value {
        Value::String(text) => parse_address_text(text, manifest_path, location),
        Value::Number(number) => {
            let raw = number.to_string();
            let Some(value) = number.as_u64() else {
                return Err(format!(
                    "flasher_args 清单“{}”中的 {location} 地址“{raw}”无效；必须是非负十进制整数或 0x 十六进制字符串。",
                    manifest_path.display()
                ));
            };
            if value > u64::from(u32::MAX) {
                return Err(format!(
                    "flasher_args 清单“{}”中的 {location} 地址“{raw}”超过 32 位寻址范围。",
                    manifest_path.display()
                ));
            }
            let offset = value as u32;
            validate_address_alignment(manifest_path, location, &raw, offset)?;
            Ok(offset)
        }
        _ => Err(format!(
            "flasher_args 清单“{}”中的 {location} 地址必须是十进制整数或 0x 十六进制字符串。",
            manifest_path.display()
        )),
    }
}

fn parse_address_text(raw: &str, manifest_path: &Path, location: &str) -> Result<u32, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(format!(
            "flasher_args 清单“{}”中的 {location} 缺少烧写偏移地址。",
            manifest_path.display()
        ));
    }

    let (digits, radix) = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(digits) => (digits, 16),
        None => (text, 10),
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
        return Err(format!(
            "flasher_args 清单“{}”中的 {location} 地址“{raw}”无效；支持十进制或 0x 十六进制。",
            manifest_path.display()
        ));
    }

    let offset = u32::from_str_radix(digits, radix).map_err(|_| {
        format!(
            "flasher_args 清单“{}”中的 {location} 地址“{raw}”超过 32 位寻址范围。",
            manifest_path.display()
        )
    })?;
    validate_address_alignment(manifest_path, location, raw, offset)?;
    Ok(offset)
}

fn validate_address_alignment(
    manifest_path: &Path,
    location: &str,
    raw: &str,
    offset: u32,
) -> Result<(), String> {
    if !u64::from(offset).is_multiple_of(SECTOR_SIZE) {
        return Err(format!(
            "flasher_args 清单“{}”中的 {location} 地址“{raw}”（{offset:#X}）未按 4 KiB（0x1000）对齐。",
            manifest_path.display()
        ));
    }
    Ok(())
}

fn resolve_image_path(manifest_path: &Path, raw_path: &Path) -> PathBuf {
    if raw_path.is_absolute() {
        return raw_path.to_path_buf();
    }

    match manifest_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(raw_path),
        _ => raw_path.to_path_buf(),
    }
}

fn make_validated_entry(
    manifest_path: &Path,
    offset: u32,
    raw_path: &str,
    label: Option<String>,
    origin: String,
) -> Result<ValidatedEntry, String> {
    if raw_path.trim().is_empty() {
        return Err(format!(
            "flasher_args 清单“{}”中的 {origin}（地址 {offset:#X}）缺少镜像文件路径。",
            manifest_path.display()
        ));
    }

    let path = resolve_image_path(manifest_path, Path::new(raw_path));
    let is_bin = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("bin"));
    if !is_bin {
        return Err(format!(
            "flasher_args 清单“{}”中的 {origin}（地址 {offset:#X}）指向“{}”，仅支持扩展名为 .bin 的镜像（大小写不敏感）。",
            manifest_path.display(),
            path.display()
        ));
    }

    let metadata = fs::metadata(&path).map_err(|error| {
        format!(
            "flasher_args 清单“{}”中的 {origin}（地址 {offset:#X}）镜像文件不存在或无法读取：“{}”：{error}",
            manifest_path.display(),
            path.display()
        )
    })?;
    if !metadata.is_file() {
        return Err(format!(
            "flasher_args 清单“{}”中的 {origin}（地址 {offset:#X}）镜像不是常规文件：“{}”。",
            manifest_path.display(),
            path.display()
        ));
    }
    let size = metadata.len();
    if size == 0 {
        return Err(format!(
            "flasher_args 清单“{}”中的 {origin}（地址 {offset:#X}）镜像文件为空：“{}”。",
            manifest_path.display(),
            path.display()
        ));
    }

    let erase_end = calculate_sector_end(manifest_path, &origin, offset, &path, size)?;
    let identity = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());

    Ok(ValidatedEntry {
        path,
        identity,
        offset,
        size,
        erase_end,
        label,
        origin,
    })
}

fn calculate_sector_end(
    manifest_path: &Path,
    origin: &str,
    offset: u32,
    path: &Path,
    size: u64,
) -> Result<u64, String> {
    let padded_size = size
        .checked_add(PADDING_ALIGNMENT - 1)
        .map(|value| value & !(PADDING_ALIGNMENT - 1));
    let sector_size =
        padded_size.and_then(|value| value.div_ceil(SECTOR_SIZE).checked_mul(SECTOR_SIZE));
    let end = u64::from(offset).checked_add(size);
    let erase_end = sector_size.and_then(|value| u64::from(offset).checked_add(value));

    let (Some(padded_size), Some(sector_size), Some(end), Some(erase_end)) =
        (padded_size, sector_size, end, erase_end)
    else {
        return Err(flash_range_overflow_error(
            manifest_path,
            origin,
            offset,
            path,
            size,
        ));
    };

    if padded_size > u64::from(u32::MAX)
        || sector_size > u64::from(u32::MAX)
        || end > ADDRESS_SPACE
        || erase_end > ADDRESS_SPACE
    {
        return Err(flash_range_overflow_error(
            manifest_path,
            origin,
            offset,
            path,
            size,
        ));
    }

    Ok(erase_end)
}

fn flash_range_overflow_error(
    manifest_path: &Path,
    origin: &str,
    offset: u32,
    path: &Path,
    size: u64,
) -> String {
    format!(
        "flasher_args 清单“{}”中的 {origin}（地址 {offset:#X}，文件“{}”）大小为 {size} 字节，经 4 字节填充和 4 KiB 扇区向上取整后超过 32 位寻址范围。",
        manifest_path.display(),
        path.display()
    )
}

fn insert_entry(
    entries: &mut Vec<ValidatedEntry>,
    candidate: ValidatedEntry,
    manifest_path: &Path,
) -> Result<(), String> {
    if let Some(existing) = entries
        .iter_mut()
        .find(|entry| entry.offset == candidate.offset)
    {
        if existing.identity == candidate.identity {
            if existing.label.is_none() {
                existing.label = candidate.label;
            }
            return Ok(());
        }

        return Err(format!(
            "flasher_args 清单“{}”中地址 {:#X} 存在冲突：{}指向“{}”，{}指向“{}”。",
            manifest_path.display(),
            candidate.offset,
            existing.origin,
            existing.path.display(),
            candidate.origin,
            candidate.path.display()
        ));
    }

    entries.push(candidate);
    Ok(())
}

fn validate_roles_against_flash_files(
    entries: &mut [ValidatedEntry],
    roles: &[RoleEntry],
    manifest_path: &Path,
) -> Result<(), String> {
    for role in roles {
        if let Some(existing) = entries
            .iter_mut()
            .find(|entry| entry.offset == role.entry.offset)
        {
            if existing.identity == role.entry.identity {
                if existing.label.is_none() {
                    existing.label = role.entry.label.clone();
                }
                continue;
            }

            return Err(format!(
                "flasher_args 清单“{}”中地址 {:#X} 与顶层角色冲突：{}指向“{}”，{}指向“{}”。",
                manifest_path.display(),
                role.entry.offset,
                existing.origin,
                existing.path.display(),
                role.entry.origin,
                role.entry.path.display()
            ));
        }

        if let Some(existing) = entries
            .iter()
            .find(|entry| entry.identity == role.entry.identity)
        {
            return Err(format!(
                "flasher_args 清单“{}”中顶层角色“{}”声明文件“{}”位于地址 {:#X}，但 flash_files 中同一文件位于 {:#X}，顶层角色与 flash_files 冲突。",
                manifest_path.display(),
                role.role_key,
                role.entry.path.display(),
                role.entry.offset,
                existing.offset
            ));
        }

        return Err(format!(
            "flasher_args 清单“{}”中顶层角色“{}”（地址 {:#X}，文件“{}”）未出现在 flash_files 中，顶层角色与 flash_files 冲突。",
            manifest_path.display(),
            role.role_key,
            role.entry.offset,
            role.entry.path.display()
        ));
    }

    Ok(())
}

fn reject_sector_overlaps(entries: &[ValidatedEntry], manifest_path: &Path) -> Result<(), String> {
    for pair in entries.windows(2) {
        let previous = &pair[0];
        let current = &pair[1];
        if u64::from(current.offset) < previous.erase_end {
            return Err(format!(
                "flasher_args 清单“{}”中 4 KiB 扇区范围重叠：{}（地址 {:#X}，文件“{}”，扇区结束 {:#X}）与 {}（地址 {:#X}，文件“{}”）重叠。",
                manifest_path.display(),
                previous.origin,
                previous.offset,
                previous.path.display(),
                previous.erase_end,
                current.origin,
                current.offset,
                current.path.display()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use serde_json::{Value, json};

    use super::{parse_flasher_args, parse_manifest_value};

    static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(name: &str) -> Self {
            let id = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "anylink-esp-manifest-{name}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn write(&self, relative: &str, bytes: &[u8]) -> PathBuf {
            let path = self.path.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, bytes).unwrap();
            path
        }

        fn manifest(&self) -> PathBuf {
            self.path.join("flasher_args.json")
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn parse_value(dir: &TestDir, value: Value) -> Result<super::ParsedFlasherArgs, String> {
        parse_manifest_value(&dir.manifest(), &value)
    }

    #[test]
    fn standard_four_images_are_parsed_sorted_and_labelled() {
        let dir = TestDir::new("standard");
        let bootloader = dir.write("bootloader/bootloader.bin", &[1; 21]);
        let partition_table = dir.write("partition_table/partition_table.bin", &[2; 32]);
        let otadata = dir.write("ota_data_initial.bin", &[3; 64]);
        let app = dir.write("app/APP.BIN", &[4; 100]);

        let manifest = dir.manifest();
        let content = json!({
            "flash_settings": {
                "flash_mode": "dio",
                "flash_size": "16MB",
                "flash_freq": "80m"
            },
            "extra_esptool_args": {
                "after": "hard-reset",
                "before": "default-reset",
                "chip": "esp32s31",
                "stub": false
            },
            "flash_files": {
                "0x20000": "app/APP.BIN",
                "0xf000": "ota_data_initial.bin",
                "0x2000": "bootloader/bootloader.bin",
                "0x8000": "partition_table/partition_table.bin"
            },
            "bootloader": {
                "offset": "0x2000",
                "file": "bootloader/bootloader.bin",
                "encrypted": "false"
            },
            "partition-table": {
                "offset": "0x8000",
                "file": "partition_table/partition_table.bin",
                "encrypted": false
            },
            "otadata": {
                "offset": "0xf000",
                "filename": "ota_data_initial.bin"
            },
            "app": {
                "offset": "0x20000",
                "file": "app/APP.BIN"
            }
        });
        fs::write(&manifest, serde_json::to_vec(&content).unwrap()).unwrap();

        let parsed = parse_flasher_args(&manifest).unwrap();
        assert_eq!(parsed.manifest, manifest);
        assert_eq!(
            parsed
                .images
                .iter()
                .map(|image| image.offset)
                .collect::<Vec<_>>(),
            vec![0x2000, 0x8000, 0xF000, 0x20000]
        );
        assert_eq!(
            parsed
                .images
                .iter()
                .map(|image| image.label.as_deref())
                .collect::<Vec<_>>(),
            vec![
                Some("bootloader"),
                Some("partition-table"),
                Some("otadata"),
                Some("app")
            ]
        );
        assert_eq!(
            parsed
                .images
                .iter()
                .map(|image| image.path.clone())
                .collect::<Vec<_>>(),
            vec![bootloader, partition_table, otadata, app]
        );
        assert_eq!(
            parsed
                .images
                .iter()
                .map(|image| image.size)
                .collect::<Vec<_>>(),
            vec![21, 32, 64, 100]
        );
        assert_eq!(parsed.notes.len(), 2);
        assert!(
            parsed
                .notes
                .iter()
                .any(|note| note.contains("flash_settings"))
        );
        assert!(
            parsed.notes.iter().any(
                |note| note.contains("extra_esptool_args") && note.contains("手动进入下载模式")
            )
        );
    }

    #[test]
    fn relative_paths_are_resolved_and_absolute_paths_are_preserved() {
        let dir = TestDir::new("paths");
        let manifest = dir.path.join("build").join("flasher_args.json");
        let relative = dir.write("build/images/relative.bin", &[1; 8]);
        let absolute = dir.write("external/absolute.bin", &[2; 16]);

        let parsed = parse_manifest_value(
            &manifest,
            &json!({
                "flash_files": {
                    "0x1000": "images/relative.bin",
                    "0x2000": absolute
                }
            }),
        )
        .unwrap();

        assert_eq!(parsed.images[0].path, relative);
        assert_eq!(parsed.images[1].path, absolute);
    }

    #[test]
    fn top_level_roles_work_without_flash_files_and_accept_aliases_and_numbers() {
        let dir = TestDir::new("roles");
        let bootloader = dir.write("bootloader.bin", &[1; 10]);
        let partition = dir.write("partition-table.bin", &[2; 20]);
        let app = dir.write("app.bin", &[3; 30]);
        let ota = dir.write("ota_data.bin", &[4; 40]);

        let parsed = parse_value(
            &dir,
            json!({
                "bootloader": {
                    "offset": 8192,
                    "filename": "bootloader.bin",
                    "encrypted": "false"
                },
                "partition_table": {
                    "offset": "0x8000",
                    "file": "partition-table.bin"
                },
                "app": {
                    "offset": "131072",
                    "file": "app.bin"
                },
                "ota_data": {
                    "offset": "0XF000",
                    "filename": "ota_data.bin"
                }
            }),
        )
        .unwrap();

        assert_eq!(
            parsed
                .images
                .iter()
                .map(|image| image.path.clone())
                .collect::<Vec<_>>(),
            vec![bootloader, partition, ota, app]
        );
        assert_eq!(
            parsed
                .images
                .iter()
                .map(|image| image.label.as_deref())
                .collect::<Vec<_>>(),
            vec![
                Some("bootloader"),
                Some("partition_table"),
                Some("ota_data"),
                Some("app")
            ]
        );
    }

    #[test]
    fn custom_top_level_roles_are_labelled_and_checked_against_flash_files() {
        let dir = TestDir::new("custom-roles");
        dir.write("app.bin", &[1; 10]);
        let storage = dir.write("storage.bin", &[2; 20]);

        let parsed = parse_value(
            &dir,
            json!({
                "flash_files": {
                    "0x20000": "app.bin",
                    "0x900000": "storage.bin"
                },
                "app": {
                    "offset": "0x20000",
                    "file": "app.bin"
                },
                "storage-data": {
                    "offset": 0x900000,
                    "filename": "storage.bin",
                    "encrypted": false
                },
                "metadata": {
                    "version": 1
                },
                "readme": {
                    "file": "README.md"
                },
                "layout-note": {
                    "offset": 4096
                }
            }),
        )
        .unwrap();

        assert_eq!(parsed.images.len(), 2);
        assert_eq!(parsed.images[1].path, storage);
        assert_eq!(parsed.images[1].label.as_deref(), Some("storage-data"));

        let error = parse_value(
            &dir,
            json!({
                "flash_files": {
                    "0x900000": "storage.bin"
                },
                "storage-data": {
                    "offset": "0x900000",
                    "file": "app.bin"
                }
            }),
        )
        .unwrap_err();
        assert!(error.contains("storage-data"), "{error}");
        assert!(error.contains("0x900000"), "{error}");
        assert!(error.contains("冲突"), "{error}");
    }

    #[test]
    fn flash_extra_images_supports_arrays_and_single_objects() {
        let dir = TestDir::new("extra-images");
        let app = dir.write("app.bin", &[1; 10]);
        let storage = dir.write("storage.bin", &[2; 20]);
        let nvs = dir.write("nvs.bin", &[3; 30]);

        let parsed = parse_value(
            &dir,
            json!({
                "flash_files": {
                    "0x20000": "app.bin"
                },
                "flash_extra_images": [
                    {
                        "offset": "0x900000",
                        "filename": "storage.bin",
                        "label": "storage"
                    },
                    {
                        "offset": 0x910000,
                        "file": "nvs.bin"
                    }
                ]
            }),
        )
        .unwrap();
        assert_eq!(
            parsed
                .images
                .iter()
                .map(|image| image.path.clone())
                .collect::<Vec<_>>(),
            vec![app, storage, nvs]
        );

        let single = parse_value(
            &dir,
            json!({
                "flash_extra_images": {
                    "offset": "0x920000",
                    "file": "nvs.bin"
                }
            }),
        )
        .unwrap();
        assert_eq!(single.images.len(), 1);
        assert_eq!(single.images[0].offset, 0x920000);
    }

    #[test]
    fn same_offset_and_same_path_are_deduplicated() {
        let dir = TestDir::new("dedup");
        let bootloader = dir.write("bootloader.bin", &[1; 12]);

        let parsed = parse_value(
            &dir,
            json!({
                "flash_files": {
                    "0x2000": "bootloader.bin",
                    "8192": "./bootloader.bin"
                },
                "bootloader": {
                    "offset": "0x2000",
                    "file": "bootloader.bin"
                },
                "flash_extra_images": [
                    {
                        "offset": "0x2000",
                        "filename": "bootloader.bin"
                    }
                ]
            }),
        )
        .unwrap();

        assert_eq!(parsed.images.len(), 1);
        assert_eq!(parsed.images[0].path, bootloader);
        assert_eq!(parsed.images[0].label.as_deref(), Some("bootloader"));
    }

    #[test]
    fn same_offset_with_different_paths_is_rejected() {
        let dir = TestDir::new("offset-conflict");
        dir.write("first.bin", &[1; 10]);
        dir.write("second.bin", &[2; 10]);

        let error = parse_value(
            &dir,
            json!({
                "flash_files": {
                    "0x2000": "first.bin",
                    "8192": "second.bin"
                }
            }),
        )
        .unwrap_err();

        assert!(error.contains("flasher_args.json"));
        assert!(error.contains("0x2000"));
        assert!(error.contains("冲突"));
        assert!(error.contains("first.bin"));
        assert!(error.contains("second.bin"));
    }

    #[test]
    fn top_level_role_conflicts_with_flash_files_are_rejected() {
        let dir = TestDir::new("role-conflict");
        dir.write("bootloader.bin", &[1; 10]);
        dir.write("other.bin", &[2; 10]);

        let same_address = parse_value(
            &dir,
            json!({
                "flash_files": {
                    "0x2000": "bootloader.bin"
                },
                "bootloader": {
                    "offset": "0x2000",
                    "file": "other.bin"
                }
            }),
        )
        .unwrap_err();
        assert!(same_address.contains("顶层角色"));
        assert!(same_address.contains("0x2000"));
        assert!(same_address.contains("冲突"));

        let different_address = parse_value(
            &dir,
            json!({
                "flash_files": {
                    "0x2000": "bootloader.bin"
                },
                "bootloader": {
                    "offset": "0x3000",
                    "file": "bootloader.bin"
                }
            }),
        )
        .unwrap_err();
        assert!(different_address.contains("顶层角色"));
        assert!(different_address.contains("0x2000"));
        assert!(different_address.contains("0x3000"));
        assert!(different_address.contains("冲突"));
    }

    #[test]
    fn invalid_overflow_and_unaligned_addresses_are_rejected() {
        let dir = TestDir::new("bad-addresses");
        dir.write("app.bin", &[1; 16]);

        for (offset, expected) in [
            (json!("0x1000GG"), "无效"),
            (json!("0x100000000"), "32 位"),
            (json!("4294967296"), "32 位"),
            (json!(4294967296_u64), "32 位"),
            (json!("4097"), "对齐"),
            (json!(4097), "对齐"),
            (json!(-4096), "无效"),
        ] {
            let error = parse_value(
                &dir,
                json!({
                    "app": {
                        "offset": offset,
                        "file": "app.bin"
                    }
                }),
            )
            .unwrap_err();
            assert!(error.contains("flasher_args.json"), "{error}");
            assert!(error.contains("app"), "{error}");
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn range_overflow_accounts_for_padding_and_sector_rounding() {
        let dir = TestDir::new("range-overflow");
        dir.write("fits.bin", &[0xFF; 4094]);
        dir.write("too-large.bin", &[0xFF; 4097]);

        let parsed = parse_value(
            &dir,
            json!({
                "flash_files": {
                    "0xFFFFF000": "fits.bin"
                }
            }),
        )
        .unwrap();
        assert_eq!(parsed.images.len(), 1);

        let error = parse_value(
            &dir,
            json!({
                "flash_files": {
                    "0xFFFFF000": "too-large.bin"
                }
            }),
        )
        .unwrap_err();
        assert!(error.contains("flasher_args.json"));
        assert!(error.contains("0xFFFFF000"));
        assert!(error.contains("too-large.bin"));
        assert!(error.contains("32 位"));
    }

    #[test]
    fn missing_empty_non_bin_and_non_regular_files_are_rejected() {
        let dir = TestDir::new("bad-files");
        dir.write("empty.bin", &[]);
        dir.write("firmware.hex", &[1, 2, 3]);
        fs::create_dir_all(dir.path.join("directory.bin")).unwrap();

        let missing = parse_value(
            &dir,
            json!({
                "flash_files": {
                    "0x2000": "missing.bin"
                }
            }),
        )
        .unwrap_err();
        assert!(missing.contains("flasher_args.json"));
        assert!(missing.contains("0x2000"));
        assert!(missing.contains("missing.bin"));
        assert!(missing.contains("不存在"));

        for (file, expected) in [
            ("empty.bin", "为空"),
            ("firmware.hex", ".bin"),
            ("directory.bin", "不是常规文件"),
        ] {
            let error = parse_value(
                &dir,
                json!({
                    "flash_files": {
                        "0x2000": file
                    }
                }),
            )
            .unwrap_err();
            assert!(error.contains("flasher_args.json"), "{error}");
            assert!(error.contains("0x2000"), "{error}");
            assert!(error.contains(file), "{error}");
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn encrypted_true_is_rejected_for_boolean_and_string_values() {
        let dir = TestDir::new("encrypted");
        dir.write("app.bin", &[1; 16]);

        for encrypted in [json!(true), json!("true"), json!("TRUE")] {
            let error = parse_value(
                &dir,
                json!({
                    "app": {
                        "offset": "0x20000",
                        "file": "app.bin",
                        "encrypted": encrypted
                    }
                }),
            )
            .unwrap_err();
            assert!(error.contains("flasher_args.json"));
            assert!(error.contains("0x20000"));
            assert!(error.contains("app.bin"));
            assert!(error.contains("encrypted=true"));
        }
    }

    #[test]
    fn sector_overlap_after_rounding_is_rejected() {
        let dir = TestDir::new("sector-overlap");
        dir.write("first.bin", &[1; 4097]);
        dir.write("second.bin", &[2; 16]);

        let error = parse_value(
            &dir,
            json!({
                "flash_files": {
                    "0x1000": "first.bin",
                    "0x2000": "second.bin"
                }
            }),
        )
        .unwrap_err();
        assert!(error.contains("flasher_args.json"));
        assert!(error.contains("扇区"));
        assert!(error.contains("0x1000"));
        assert!(error.contains("0x2000"));
        assert!(error.contains("first.bin"));
        assert!(error.contains("second.bin"));
    }

    #[test]
    fn adjacent_sector_ranges_are_allowed() {
        let dir = TestDir::new("adjacent");
        dir.write("first.bin", &[1; 4096]);
        dir.write("second.bin", &[2; 16]);

        let parsed = parse_value(
            &dir,
            json!({
                "flash_files": {
                    "0x2000": "second.bin",
                    "0x1000": "first.bin"
                }
            }),
        )
        .unwrap();
        assert_eq!(
            parsed
                .images
                .iter()
                .map(|image| image.offset)
                .collect::<Vec<_>>(),
            vec![0x1000, 0x2000]
        );
    }

    #[test]
    fn parse_flasher_args_reports_manifest_io_and_json_errors_in_chinese() {
        let dir = TestDir::new("manifest-errors");
        let missing = dir.path.join("missing.json");
        let missing_error = parse_flasher_args(&missing).unwrap_err();
        assert!(missing_error.contains("无法读取"));
        assert!(missing_error.contains("missing.json"));

        let invalid = dir.manifest();
        fs::write(&invalid, "{ not json").unwrap();
        let invalid_error = parse_flasher_args(Path::new(&invalid)).unwrap_err();
        assert!(invalid_error.contains("解析 flasher_args JSON 失败"));
        assert!(invalid_error.contains("flasher_args.json"));
    }
}
