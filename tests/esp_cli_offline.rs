//! CLI end-to-end checks that never enumerate or open serial hardware.

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

struct TestBin(PathBuf);

impl TestBin {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "anylink-esp-cli-{}-{}.BIN",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .expect("create offline test image");
        std::io::Write::write_all(&mut file, &[1, 2, 3]).expect("write offline test image");
        Self(path)
    }

    fn run(&self, extra: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_anylink-cli"))
            .args(["--esp-flash", "ANYLINK_OFFLINE_NONEXISTENT_PORT"])
            .arg(&self.0)
            .arg("0x0")
            .args(extra)
            .output()
            .expect("run CLI offline check")
    }
}

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "anylink-esp-cli-dir-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir_all(&path).expect("create offline test directory");
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Drop for TestBin {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn dry_run_succeeds_without_a_port_even_with_destructive_flags() {
    let bin = TestBin::new();
    let output = bin.run(&["--dry-run", "--erase-all", "--reset"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(stdout.contains("离线检查通过：3 字节"), "{stdout}");
    assert!(stdout.contains("未枚举/打开串口"), "{stdout}");
    assert!(stdout.contains("未修改 Flash"), "{stdout}");
    assert!(!stdout.contains("连接所选 USB 串口"), "{stdout}");
    assert!(!stdout.contains("烧写完成："), "{stdout}");
}

#[test]
fn missing_image_is_a_runtime_error_without_hardware_access() {
    let bin = TestBin::new();
    let missing = bin.0.with_extension("missing.bin");
    assert!(!missing.exists());
    let output = Command::new(env!("CARGO_BIN_EXE_anylink-cli"))
        .args(["--esp-flash", "ANYLINK_OFFLINE_NONEXISTENT_PORT"])
        .arg(missing)
        .args(["0x0", "--dry-run"])
        .output()
        .expect("run CLI with missing image");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("无法读取 BIN 文件"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("连接所选 USB 串口"));
}

#[test]
fn invalid_or_duplicate_options_return_usage_error() {
    let bin = TestBin::new();
    for extra in [
        vec!["--dry-run", "--unknown"],
        vec!["--dry-run", "--dry-run"],
        vec!["--dry-run", "extra"],
    ] {
        let output = bin.run(&extra);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("参数错误"));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn multi_image_dry_run_flashes_no_hardware_and_reports_image_count() {
    let first = TestBin::new();
    let second = TestBin::new();
    let output = Command::new(env!("CARGO_BIN_EXE_anylink-cli"))
        .args(["--esp-flash-multi", "ANYLINK_OFFLINE_NONEXISTENT_PORT"])
        .arg(format!("{}@0x0", first.0.display()))
        .arg(format!("{}@0x1000", second.0.display()))
        .arg("--dry-run")
        .output()
        .expect("run multi-image offline check");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(stdout.contains("2 个镜像"), "{stdout}");
    assert!(
        stdout.contains("离线检查通过：6 字节（2 个镜像）"),
        "{stdout}"
    );
    assert!(stdout.contains("未修改 Flash"), "{stdout}");
}

#[test]
fn flasher_args_manifest_runs_offline_end_to_end() {
    let directory = TestDir::new();
    std::fs::write(directory.0.join("bootloader.bin"), [1_u8; 16])
        .expect("write bootloader fixture");
    std::fs::write(directory.0.join("app.bin"), [2_u8; 32]).expect("write app fixture");
    let manifest = directory.0.join("flasher_args.json");
    std::fs::write(
        &manifest,
        r#"{"flash_files":{"0x2000":"bootloader.bin","0x20000":"app.bin"}}"#,
    )
    .expect("write flasher_args fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_anylink-cli"))
        .args(["--esp-flash", "ANYLINK_OFFLINE_NONEXISTENT_PORT"])
        .arg(&manifest)
        .arg("--dry-run")
        .output()
        .expect("run manifest offline check");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(stdout.contains("flasher_args.json"), "{stdout}");
    assert!(stdout.contains("2 个镜像"), "{stdout}");
    assert!(
        stdout.contains("离线检查通过：48 字节（2 个镜像）"),
        "{stdout}"
    );
}

#[test]
fn invalid_elf_is_rejected_offline_without_port_access() {
    let elf = TestBin::new();
    let elf_path = elf.0.with_extension("elf");
    std::fs::write(&elf_path, b"not an elf").expect("write invalid ELF fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_anylink-cli"))
        .args(["--esp-flash", "ANYLINK_OFFLINE_NONEXISTENT_PORT"])
        .arg(&elf_path)
        .args(["0x20000", "--dry-run"])
        .output()
        .expect("run invalid ELF offline check");
    let _ = std::fs::remove_file(elf_path);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("ELF 校验失败"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("连接所选 USB 串口"));
}
