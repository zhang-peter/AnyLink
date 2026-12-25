use anylink::backend::esp::{self, EspFlashRequest, EspImage};
use anylink::backend::{self, EraseRequest, FlashEvent, FlashRequest};
use anylink::{APP_NAME, APP_VERSION};
use std::path::PathBuf;

const DEFAULT_TARGET: &str = "STM32H743ZI";
const ESP_BAUD: u32 = 115_200;

enum Command {
    Version,
    Check(String),
    Info(String),
    FlashDryRun {
        hex: String,
        target: String,
    },
    ValidateHex(String),
    EraseChip(String),
    EspPorts,
    EspFlash {
        request: EspFlashRequest,
        dry_run: bool,
    },
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match parse_args(&args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("参数错误：{error}");
            print_usage();
            std::process::exit(2);
        }
    };

    if let Err(error) = run_command(command) {
        eprintln!("执行失败：{error}");
        std::process::exit(1);
    }
}

fn print_usage() {
    eprintln!("AnyLink CLI {APP_VERSION}");
    eprintln!("用法：");
    eprintln!("  anylink-cli --check [target]");
    eprintln!("  anylink-cli --info [target]");
    eprintln!("  anylink-cli --dry-run <firmware.hex> [target]");
    eprintln!("  anylink-cli --validate-hex <firmware.hex>");
    eprintln!("  anylink-cli --erase-chip [target]");
    eprintln!("  anylink-cli --esp-ports");
    eprintln!(
        "  anylink-cli --esp-flash <port> <firmware.bin|firmware.elf> <offset> [--flash-mode dio|dout|qio|qout] [--flash-freq auto|12m|15m|16m|20m|24m|26m|30m|40m|48m|60m|80m] [--no-verify] [--erase-all] [--reset] [--dry-run]"
    );
    eprintln!(
        "  anylink-cli --esp-flash <port> <flasher_args.json> [--no-verify] [--erase-all] [--reset] [--dry-run]"
    );
    eprintln!(
        "  anylink-cli --esp-flash-multi <port> <firmware.bin|firmware.elf@offset>... [--flash-mode dio|dout|qio|qout] [--flash-freq auto|12m|15m|16m|20m|24m|26m|30m|40m|48m|60m|80m] [--no-verify] [--erase-all] [--reset] [--dry-run]"
    );
    eprintln!("  anylink-cli --version");
    eprintln!(
        "ESP 单镜像地址须显式指定（十六进制 0x... 或十进制，4 KiB 对齐）；flasher_args.json 从清单读取地址；波特率固定 115200。"
    );
    eprintln!("ESP 默认校验、不整片擦除、不复位；--dry-run 纯离线，不打开串口。");
    eprintln!(
        "--flash-mode / --flash-freq 仅影响 ELF 应用镜像头；默认 DIO + 自动使用芯片默认频率。"
    );
}

fn positional<'a>(args: &'a [String], index: usize, name: &str) -> Result<&'a str, String> {
    args.get(index)
        .filter(|value| !value.trim().is_empty() && !value.starts_with('-'))
        .map(String::as_str)
        .ok_or_else(|| format!("缺少或无效的 {name}"))
}

fn optional_target(args: &[String], index: usize) -> Result<String, String> {
    if args.len() > index + 1 {
        return Err(format!("多余参数：{}", args[index + 1]));
    }
    if args.len() > index {
        positional(args, index, "目标芯片").map(str::to_string)
    } else {
        Ok(DEFAULT_TARGET.to_string())
    }
}

fn require_arg_count(args: &[String], count: usize) -> Result<(), String> {
    if args.len() > count {
        Err(format!("多余参数：{}", args[count]))
    } else {
        Ok(())
    }
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            require_arg_count(args, 1)?;
            Ok(Command::Version)
        }
        Some("--check") => Ok(Command::Check(optional_target(args, 1)?)),
        Some("--info") => Ok(Command::Info(optional_target(args, 1)?)),
        Some("--dry-run") => {
            let hex = positional(args, 1, "HEX 文件")?.to_string();
            let target = optional_target(args, 2)?;
            Ok(Command::FlashDryRun { hex, target })
        }
        Some("--validate-hex") => {
            require_arg_count(args, 2)?;
            Ok(Command::ValidateHex(
                positional(args, 1, "HEX 文件")?.to_string(),
            ))
        }
        Some("--erase-chip") => Ok(Command::EraseChip(optional_target(args, 1)?)),
        Some("--esp-ports") => {
            require_arg_count(args, 1)?;
            Ok(Command::EspPorts)
        }
        Some("--esp-flash") => parse_esp_flash(args),
        Some("--esp-flash-multi") => parse_esp_flash_multi(args),
        Some(command) => Err(format!("未知命令：{command}")),
        None => Err("缺少命令".to_string()),
    }
}

fn parse_esp_flash(args: &[String]) -> Result<Command, String> {
    let port = positional(args, 1, "串口（例如 COM3）")?.to_string();
    let firmware_path = PathBuf::from(positional(args, 2, "固件文件")?);
    let extension = firmware_path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    let (images, manifest, flag_start) = match extension.as_deref() {
        Some("bin" | "elf") => {
            let offset = esp::parse_offset(positional(args, 3, "烧写地址")?)?;
            (
                vec![EspImage {
                    path: firmware_path,
                    offset,
                }],
                None,
                4,
            )
        }
        Some("json") => (Vec::new(), Some(firmware_path), 3),
        _ => {
            return Err("ESP 烧写支持 .bin、.elf 和 flasher_args.json；不支持 HEX。".to_string());
        }
    };
    let mut request = EspFlashRequest {
        port,
        images,
        manifest,
        baud: ESP_BAUD,
        elf_flash_mode: esp::EspElfFlashMode::Dio,
        elf_flash_frequency: esp::EspElfFlashFrequency::Auto,
        verify: true,
        chip_erase: false,
        reset_after_flash: false,
    };
    let dry_run = parse_esp_options(args, flag_start, &mut request)?;

    Ok(Command::EspFlash { request, dry_run })
}

fn parse_esp_flash_multi(args: &[String]) -> Result<Command, String> {
    let port = positional(args, 1, "串口（例如 COM3）")?.to_string();
    let mut images = Vec::new();
    let mut flag_start = args.len();
    for (index, value) in args.iter().enumerate().skip(2) {
        if value.starts_with('-') {
            flag_start = index;
            break;
        }
        let (path, offset) = value.rsplit_once('@').ok_or_else(|| {
            format!("多镜像参数必须写成 <firmware.bin|firmware.elf@offset>：{value}")
        })?;
        let path = PathBuf::from(path);
        if !path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("bin") || extension.eq_ignore_ascii_case("elf")
            })
        {
            return Err(format!(
                "多镜像仅支持 .bin 或 .elf（用法 <firmware.bin|firmware.elf@offset>）：{}",
                path.display()
            ));
        }
        images.push(EspImage {
            path,
            offset: esp::parse_offset(offset)?,
        });
    }
    if images.is_empty() {
        return Err(
            "--esp-flash-multi 至少需要一个 <firmware.bin|firmware.elf@offset> 镜像".to_string(),
        );
    }
    let mut request = EspFlashRequest {
        port,
        images,
        manifest: None,
        baud: ESP_BAUD,
        elf_flash_mode: esp::EspElfFlashMode::Dio,
        elf_flash_frequency: esp::EspElfFlashFrequency::Auto,
        verify: true,
        chip_erase: false,
        reset_after_flash: false,
    };
    let dry_run = parse_esp_options(args, flag_start, &mut request)?;
    Ok(Command::EspFlash { request, dry_run })
}

fn parse_esp_options(
    args: &[String],
    start: usize,
    request: &mut EspFlashRequest,
) -> Result<bool, String> {
    let mut dry_run = false;
    let mut seen_flags = Vec::new();
    let mut index = start;
    while index < args.len() {
        let flag = args[index].as_str();
        if seen_flags.contains(&flag) {
            return Err(format!("重复选项：{flag}"));
        }
        match flag {
            "--no-verify" => {
                request.verify = false;
                index += 1;
            }
            "--erase-all" => {
                request.chip_erase = true;
                index += 1;
            }
            "--reset" => {
                request.reset_after_flash = true;
                index += 1;
            }
            "--dry-run" => {
                dry_run = true;
                index += 1;
            }
            "--flash-mode" => {
                let value = args
                    .get(index + 1)
                    .filter(|value| !value.starts_with('-'))
                    .ok_or_else(|| "选项 --flash-mode 缺少参数".to_string())?;
                request.elf_flash_mode = esp::EspElfFlashMode::parse(value)?;
                index += 2;
            }
            "--flash-freq" => {
                let value = args
                    .get(index + 1)
                    .filter(|value| !value.starts_with('-'))
                    .ok_or_else(|| "选项 --flash-freq 缺少参数".to_string())?;
                request.elf_flash_frequency = esp::EspElfFlashFrequency::parse(value)?;
                index += 2;
            }
            _ => return Err(format!("未知选项或多余参数：{flag}")),
        }
        seen_flags.push(flag);
    }
    Ok(dry_run)
}

fn run_command(command: Command) -> Result<(), String> {
    match command {
        Command::Version => {
            println!("{APP_NAME} {APP_VERSION}");
            Ok(())
        }
        Command::Check(target) => run_hardware_check(&target),
        Command::Info(target) => run_chip_info(&target),
        Command::FlashDryRun { hex, target } => run_flash_dry_run(&hex, &target),
        Command::ValidateHex(hex) => run_hex_validation(&hex),
        Command::EraseChip(target) => run_chip_erase(&target),
        Command::EspPorts => run_esp_ports(),
        Command::EspFlash { request, dry_run } => run_esp_flash(&request, dry_run),
    }
}

fn run_esp_ports() -> Result<(), String> {
    let ports = esp::detect_ports()?;
    if ports.is_empty() {
        println!("未检测到 USB 串口，请检查驱动、USB 连接和下载模式。");
    }
    let recommended = esp::recommended_port(&ports, None);
    for port in ports {
        println!(
            "{} {} · {} · {}",
            if recommended.as_deref() == Some(port.port_name.as_str()) {
                "*"
            } else {
                " "
            },
            port.port_name,
            port.status_detail(),
            port.description
        );
    }
    Ok(())
}

fn run_esp_flash(request: &EspFlashRequest, dry_run: bool) -> Result<(), String> {
    if dry_run {
        println!("AnyLink ESP DRY RUN（纯离线，不打开串口，不擦写或复位）");
    } else {
        println!("AnyLink ESP 固件烧写（请先手动通过 BOOT / EN 进入下载模式）");
    }
    println!("串口：{} · {} baud", request.port, request.baud);
    if let Some(manifest) = &request.manifest {
        println!("flasher_args.json：{}", manifest.display());
    } else {
        for image in &request.images {
            println!(
                "镜像：{} · 地址：{:#010X}",
                image.path.display(),
                image.offset
            );
        }
        if request.images.iter().any(|image| {
            image
                .path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("elf"))
        }) {
            println!(
                "ELF 镜像头参数：Flash 模式 {} · 频率 {}",
                request.elf_flash_mode.label(),
                request.elf_flash_frequency.label()
            );
        }
    }
    println!(
        "请求选项：可选校验={} · 整片擦除={} · 下载后复位={}",
        request.verify, request.chip_erase, request.reset_after_flash
    );
    if !dry_run {
        println!("警告：写入会擦除覆盖范围所需的 Flash 扇区，原有数据将被破坏。");
        if request.chip_erase {
            println!("警告：--erase-all 将擦除整片 Flash，无法撤销。");
        }
    }
    let mut last_progress = None;
    let mut emit = |event| match event {
        FlashEvent::Log(message) => println!("{message}"),
        FlashEvent::Progress(progress) => {
            let percent = progress.display_percent();
            let step = (progress.operation, percent);
            if last_progress.replace(step) == Some(step) {
                return;
            }
            let label = match progress.operation {
                backend::FlashOperation::Program => "传输镜像",
                backend::FlashOperation::Verify => "等待写入并校验 MD5",
                operation => operation.label(),
            };
            match percent {
                Some(percent) => println!("{label}：{percent}%"),
                None => println!("{label}……"),
            }
        }
    };
    let outcome = esp::flash_images(request, dry_run, &mut emit)?;
    if dry_run {
        println!(
            "离线检查通过：{} 字节（{} 个镜像）· {:.2}s · 未连接或验证硬件，未修改 Flash",
            outcome.file_size,
            outcome.image_count,
            outcome.elapsed.as_secs_f64()
        );
    } else {
        println!(
            "烧写完成：{} · {} 个镜像 · {} 字节 · {} · {:.2}s",
            outcome.target,
            outcome.image_count,
            outcome.file_size,
            if outcome.verified {
                "MD5 校验通过"
            } else {
                "未校验"
            },
            outcome.elapsed.as_secs_f64()
        );
        if !outcome.reset_after_flash {
            println!("未请求下载后复位；要运行固件，请手动按 EN / RESET，或明确使用 --reset。");
        }
    }
    Ok(())
}

fn run_chip_erase(target: &str) -> Result<(), String> {
    println!("AnyLink 整片擦除（仅擦除，不下载）");
    let probes = backend::list_supported_probes()?;
    let probe = probes
        .first()
        .ok_or_else(|| "未检测到 DAP-Link / ST-Link".to_string())?;
    println!("调试器：{} [{}]", probe.name, probe.detail());
    println!("目标芯片：{target}");

    let request = EraseRequest {
        probe: probe.key.clone(),
        target: target.to_string(),
    };
    let mut emit = |event| {
        if let FlashEvent::Log(message) = event {
            println!("{message}");
        }
    };
    let outcome = backend::erase_chip(&request, &mut emit)?;
    println!(
        "整片擦除完成：{} · {:.2}s",
        outcome.target,
        outcome.elapsed.as_secs_f64()
    );
    Ok(())
}

fn run_hex_validation(hex: &str) -> Result<(), String> {
    let info = backend::inspect_hex_file(hex.as_ref())?;
    println!("HEX 文件：{hex}");
    println!("文件大小：{} 字节", info.file_size);
    println!("数据记录：{} 条", info.data_records);
    println!("数据字节：{} 字节", info.data_bytes);
    match (info.start_address, info.end_address) {
        (Some(start), Some(end)) => {
            println!("地址范围：{start:#010X}–{end:#010X}");
        }
        _ => println!("地址范围：未知"),
    }
    println!("HEX 校验通过。");
    Ok(())
}

fn run_hardware_check(target: &str) -> Result<(), String> {
    println!("AnyLink 硬件检查（只读，不擦写 Flash）");
    let probes = backend::list_supported_probes()?;
    if probes.is_empty() {
        return Err("未检测到 DAP-Link / ST-Link".to_string());
    }

    for probe in &probes {
        println!("调试器：{} [{}]", probe.name, probe.detail());
    }

    let probe = probes
        .first()
        .ok_or_else(|| "未检测到 DAP-Link / ST-Link".to_string())?;
    println!("连接目标：{target}");
    let info = backend::identify_target(&probe.key, target)?;
    println!("目标：{}", info.target);
    println!("架构：{}", info.architecture);
    println!("核心：{}", info.cores);
    println!("硬件检查通过，未修改目标 Flash。");
    Ok(())
}

fn run_chip_info(target: &str) -> Result<(), String> {
    println!("AnyLink 芯片信息（只读，不擦写 Flash）");
    let probes = backend::list_supported_probes()?;
    let probe = probes
        .first()
        .ok_or_else(|| "未检测到 DAP-Link / ST-Link".to_string())?;
    println!("调试器：{} [{}]", probe.name, probe.detail());

    let info = backend::read_chip_info(&probe.key, target)?;
    println!("芯片型号：{}", info.target);
    println!("架构：{}", info.architecture);
    println!("内核：{}", info.core_summary());
    if let Some(device_id) = info.device_id {
        println!("设备 ID：{device_id:#06X}");
    }
    if let Some(revision) = info.revision_id {
        println!("版本 ID：{revision:#06X}");
    }
    if let Some(unique_id) = &info.unique_id {
        println!("唯一 ID：{unique_id}");
    }
    println!("Flash：{}", info.flash_summary());
    println!("RAM：{}", info.ram_summary());
    if let Some(voltage) = info.voltage {
        println!("目标电压：{voltage:.2} V");
    }
    println!("读取耗时：{} ms", info.elapsed.as_millis());
    Ok(())
}

fn run_flash_dry_run(hex: &str, target: &str) -> Result<(), String> {
    println!("AnyLink Flash DRY RUN（不擦除、不写入）");
    let probes = backend::list_supported_probes()?;
    let probe = probes
        .first()
        .ok_or_else(|| "未检测到 DAP-Link / ST-Link".to_string())?;
    println!("调试器：{} [{}]", probe.name, probe.detail());

    let request = FlashRequest {
        probe: probe.key.clone(),
        target: target.to_string(),
        hex_path: hex.into(),
        verify: true,
        chip_erase: false,
        reset_after_flash: false,
    };
    let mut report_progress = |event| match event {
        FlashEvent::Log(message) => println!("{message}"),
        FlashEvent::Progress(progress) => {
            if progress.operation == backend::FlashOperation::Program
                && progress.display_percent() == Some(100)
            {
                println!("写入布局检查完成");
            }
        }
    };
    let outcome = backend::flash_hex(&request, true, &mut report_progress)?;
    println!(
        "DRY RUN 通过：{} · {} 字节 · {:.2}s · 未修改 Flash",
        outcome.target,
        outcome.file_size,
        outcome.elapsed.as_secs_f64()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    fn esp_command(values: &[&str]) -> (EspFlashRequest, bool) {
        match parse_args(&args(values)) {
            Ok(Command::EspFlash { request, dry_run }) => (request, dry_run),
            Ok(_) => panic!("expected ESP flash command"),
            Err(error) => panic!("unexpected parse error: {error}"),
        }
    }

    #[test]
    fn esp_flash_requires_explicit_values_and_has_safe_defaults() {
        let (request, dry_run) = esp_command(&["--esp-flash", "COM3", "firmware.bin", "0x10000"]);
        assert_eq!(request.port, "COM3");
        assert_eq!(request.images.len(), 1);
        assert_eq!(request.images[0].path, PathBuf::from("firmware.bin"));
        assert_eq!(request.images[0].offset, 0x10000);
        assert!(request.manifest.is_none());
        assert_eq!(request.baud, 115_200);
        assert_eq!(request.elf_flash_mode, esp::EspElfFlashMode::Dio);
        assert_eq!(request.elf_flash_frequency, esp::EspElfFlashFrequency::Auto);
        assert!(request.verify);
        assert!(!request.chip_erase);
        assert!(!request.reset_after_flash);
        assert!(!dry_run);
    }

    #[test]
    fn esp_flash_accepts_decimal_offset_and_explicit_options() {
        let (request, dry_run) = esp_command(&[
            "--esp-flash",
            "COM8",
            "merged.BIN",
            "65536",
            "--reset",
            "--dry-run",
            "--no-verify",
            "--erase-all",
            "--flash-mode",
            " qio ",
            "--flash-freq",
            "80 MHz",
        ]);
        assert_eq!(request.images[0].offset, 0x10000);
        assert!(!request.verify);
        assert!(request.chip_erase);
        assert!(request.reset_after_flash);
        assert_eq!(request.elf_flash_mode, esp::EspElfFlashMode::Qio);
        assert_eq!(
            request.elf_flash_frequency,
            esp::EspElfFlashFrequency::Mhz80
        );
        assert!(dry_run);
    }

    #[test]
    fn esp_dry_run_parsing_needs_no_existing_port_or_file() {
        let (request, dry_run) = esp_command(&[
            "--esp-flash",
            "NONEXISTENT_PORT",
            "not-present.bin",
            "0x0",
            "--dry-run",
        ]);
        assert_eq!(request.port, "NONEXISTENT_PORT");
        assert_eq!(request.images[0].offset, 0);
        assert!(request.verify);
        assert!(!request.chip_erase);
        assert!(!request.reset_after_flash);
        assert!(dry_run);
    }

    #[test]
    fn esp_flash_rejects_missing_or_flag_positional_values() {
        for values in [
            vec!["--esp-flash"],
            vec!["--esp-flash", "COM3"],
            vec!["--esp-flash", "COM3", "firmware.bin"],
            vec!["--esp-flash", "", "firmware.bin", "0x0"],
            vec!["--esp-flash", "   ", "firmware.bin", "0x0"],
            vec!["--esp-flash", "--dry-run", "firmware.bin", "0x0"],
            vec!["--esp-flash", "COM3", "--reset", "0x0"],
            vec!["--esp-flash", "COM3", "firmware.bin", "--dry-run"],
        ] {
            assert!(parse_args(&args(&values)).is_err(), "accepted {values:?}");
        }
    }

    #[test]
    fn esp_flash_rejects_invalid_or_unaligned_offsets() {
        for offset in ["", "xyz", "0xGG", "-4096", "4097", "0x1001", "0x100000000"] {
            assert!(
                parse_args(&args(&["--esp-flash", "COM3", "firmware.bin", offset])).is_err(),
                "accepted offset {offset:?}"
            );
        }
    }

    #[test]
    fn esp_flash_rejects_non_bin_unknown_duplicate_and_extra_arguments() {
        for values in [
            vec!["--esp-flash", "COM3", "firmware.hex", "0x0"],
            vec!["--esp-flash", "COM3", "firmware", "0x0"],
            vec!["--esp-flash", "COM3", "firmware.bin", "0x0", "--unknown"],
            vec![
                "--esp-flash",
                "COM3",
                "firmware.bin",
                "0x0",
                "--reset",
                "--reset",
            ],
            vec!["--esp-flash", "COM3", "firmware.bin", "0x0", "extra"],
            vec!["--esp-flash", "COM3", "flasher_args.json", "0x0"],
            vec![
                "--esp-flash",
                "COM3",
                "firmware.elf",
                "0x20000",
                "--flash-mode",
            ],
            vec![
                "--esp-flash",
                "COM3",
                "firmware.elf",
                "0x20000",
                "--flash-freq",
            ],
            vec![
                "--esp-flash",
                "COM3",
                "firmware.elf",
                "0x20000",
                "--flash-mode",
                "fast",
            ],
            vec![
                "--esp-flash",
                "COM3",
                "firmware.elf",
                "0x20000",
                "--flash-freq",
                "100m",
            ],
            vec![
                "--esp-flash",
                "COM3",
                "firmware.elf",
                "0x20000",
                "--flash-mode",
                "dio",
                "--flash-mode",
                "qio",
            ],
        ] {
            assert!(parse_args(&args(&values)).is_err(), "accepted {values:?}");
        }
    }

    #[test]
    fn esp_flash_accepts_elf_and_flasher_args_manifest() {
        let (elf, _) = esp_command(&["--esp-flash", "COM3", "app.ELF", "0x20000"]);
        assert_eq!(elf.images[0].path, PathBuf::from("app.ELF"));
        assert_eq!(elf.images[0].offset, 0x20000);
        assert!(elf.manifest.is_none());

        let (manifest, dry_run) = esp_command(&[
            "--esp-flash",
            "COM3",
            "build/flasher_args.json",
            "--dry-run",
            "--reset",
        ]);
        assert!(manifest.images.is_empty());
        assert_eq!(
            manifest.manifest.as_deref(),
            Some(std::path::Path::new("build/flasher_args.json"))
        );
        assert!(dry_run);
        assert!(manifest.reset_after_flash);
    }

    #[test]
    fn esp_flash_multi_parses_bin_and_elf_offsets_and_options() {
        let (request, dry_run) = esp_command(&[
            "--esp-flash-multi",
            "COM3",
            "bootloader.bin@0x2000",
            "app.elf@0x20000",
            "--dry-run",
            "--no-verify",
            "--flash-mode",
            "qout",
            "--flash-freq",
            "26mhz",
        ]);
        assert_eq!(request.images.len(), 2);
        assert_eq!(request.images[0].offset, 0x2000);
        assert_eq!(request.images[1].offset, 0x20000);
        assert!(dry_run);
        assert!(!request.verify);
        assert!(request.manifest.is_none());
        assert_eq!(request.elf_flash_mode, esp::EspElfFlashMode::Qout);
        assert_eq!(
            request.elf_flash_frequency,
            esp::EspElfFlashFrequency::Mhz26
        );

        for values in [
            vec!["--esp-flash-multi", "COM3"],
            vec!["--esp-flash-multi", "COM3", "bootloader.bin"],
            vec!["--esp-flash-multi", "COM3", "bootloader.hex@0x2000"],
            vec!["--esp-flash-multi", "COM3", "bootloader.bin@0x2001"],
            vec!["--esp-flash-multi", "COM3", "bootloader.bin@0x0", "--bad"],
        ] {
            assert!(parse_args(&args(&values)).is_err(), "accepted {values:?}");
        }
    }

    #[test]
    fn esp_ports_accepts_no_options_or_positionals() {
        assert!(matches!(
            parse_args(&args(&["--esp-ports"])),
            Ok(Command::EspPorts)
        ));
        assert!(parse_args(&args(&["--esp-ports", "COM3"])).is_err());
        assert!(parse_args(&args(&["--esp-ports", "--dry-run"])).is_err());
    }

    #[test]
    fn existing_info_command_keeps_default_and_explicit_targets() {
        assert!(matches!(
            parse_args(&args(&["--info"])),
            Ok(Command::Info(target)) if target == DEFAULT_TARGET
        ));
        assert!(matches!(
            parse_args(&args(&["--info", "STM32G491RE"])),
            Ok(Command::Info(target)) if target == "STM32G491RE"
        ));
        assert!(parse_args(&args(&["--info", "--unknown"])).is_err());
    }

    #[test]
    fn commands_reject_missing_unknown_and_extra_arguments() {
        for values in [
            vec![],
            vec!["--unknown"],
            vec!["--version", "--unknown"],
            vec!["--validate-hex"],
            vec!["--dry-run"],
            vec!["--check", "STM32H743ZI", "extra"],
        ] {
            assert!(parse_args(&args(&values)).is_err(), "accepted {values:?}");
        }
    }
}
