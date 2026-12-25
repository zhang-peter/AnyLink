# Changelog

All notable changes to AnyLink are recorded here. The application version is
read from `Cargo.toml` and shown in the window and Windows file properties.

## [0.5.0] - 2026-12-25

### Added

- ESP32 USB serial flashing for boards already in download mode, supporting
  explicit-address BIN and 32-bit ESP-IDF application ELF images, multi-image
  lists, and `flasher_args.json`, using espflash without an automatic
  download-mode reset sequence
- Automatic USB serial detection and conservative GUI preselection: native
  Espressif ports receive one bounded, read-only SYNC handshake; `303A:4004`
  runtime interfaces are never auto-selected, USB-UART bridges are never opened
  for automatic probing, and multiple handshake-successful download candidates
  are not guessed. A previous port is restored only when VID/PID/interface
  match, both identities have non-empty serial numbers, and exactly one current
  identity matches; there is no COM-name fallback. When no handshake succeeds,
  a unique `303A:0020` is used only as a conservative VID:PID fallback, and
  failed or ambiguous detection still leaves manual selection available
- BIN / ELF address presets and persistence of the last valid address, expanded
  ESP image list, and prompt port identity (`VID:PID`, serial number, and
  interface) for safe restoration. Only a valid offset on a single manual image
  row updates or restores the last valid address; a multi-image list or manifest
  first entry is never reused as the next single-file offset
- Multi-image flashing in the GUI and CLI (`--esp-flash-multi`) in a single
  serial session; all images are validated for alignment, duplicate addresses,
  sector overlap, and connected flash capacity before erase, and any preflight,
  capacity, write, or enabled verification failure skips the final reset
- `flasher_args.json` parsing for `flash_files`, `flash_extra_images`, and
  standard or custom top-level image-role entries, with relative path
  resolution, conflict and overlap checks, and rejection of missing,
  empty, non-BIN, encrypted, unaligned, or overflowing images; manifest flash
  settings do not override AnyLink verification, erase, or reset policies. GUI
  startup and pre-flash checks reparse the saved manifest instead of trusting
  cached images or addresses; changes refresh the visible image list and
  require another explicit start, while parse failures preserve manual images
  with an explicit error; manifest-mode flashing also reparses the current
  manifest in the backend before erase. Adding BIN files validates the full
  selection before mutating the list or unbinding a manifest, so an all-invalid
  selection preserves the binding
- ELF support via espflash's `IdfBootloaderFormat`: convert the user application
  segment and write it at the explicit 4 KiB-aligned address; bootloader,
  partition table, and otadata are not generated or flashed automatically.
  Target detection reads only ELF symbol-table `IDF_TARGET_ESP32...` markers and
  cross-checks `.espressif.metadata` `build_info.CHIP_NAME`: conflicts or
  multiple target markers are rejected, offline conversion requires a reliable
  chip instead of guessing, and a live connection warns and uses the connected
  chip only when both markers are absent
- GUI and CLI ELF image-header Flash settings (`--flash-mode` /
  `--flash-freq`), defaulting to DIO + automatic chip-default frequency. Modes
  support `dio`, `dout`, `qio`, and `qout`; frequencies support `auto`, `12m`,
  `15m`, `16m`, `20m`, `24m`, `26m`, `30m`, `40m`, `48m`, `60m`, and `80m`.
  These settings affect only ELF conversion, not BIN images or serial baud;
  ESP32-S31 80 MHz projects must explicitly select 80 MHz / `80m`
- GUI firmware picker and multi-image list for BIN / ELF / `flasher_args.json`,
  manifest addresses shown read-only with manual removal and BIN addition, and
  independent ESP firmware, erase, verification, reset, and ELF Flash
  mode/frequency settings (reset disabled by default)
- `anylink-cli --esp-ports` with read-only probe status and conservative `*`
  recommendation, plus `--esp-flash` / `--esp-flash-multi` with explicit port,
  verification, optional full erase/reset, ELF Flash mode/frequency options, and
  hardware-free dry run
- Validation before erasing, including revalidating the current manifest,
  converted ELF output size, connected flash capacity, address bounds, and
  sector overlap; secured download mode and unknown flash capacity are rejected

### Fixed

- GUI DRY RUN blocks the erase-only action at both UI and execution boundaries
- ESP GUI dry run requires no serial hardware and reports offline checks instead
  of claiming an actual connection, erase, or flash
- Malformed ELF files, invalid or undersized/out-of-window `.flash.appdesc`
  sections, and panics during ELF conversion or a flash task now return an error
  and finish the task instead of leaving the GUI busy
- ESP32-S31 USB-OTG (`303A:0020`) ROM/stub compatibility: upload the embedded S31
  stub in `0x800`-byte RAM blocks (or reuse an already running stub) and surface
  nested espflash errors, avoiding espflash 4.7.0's `0x1800`-byte block timeout
  and security-info status-length mismatch on this port
- ESP32-S31 compressed flashing no longer reports a false `FlashDeflEnd` timeout
  for large merged images with a long `0xFF` tail. S31 USB-OTG always performs
  the post-write MD5 synchronization step, which absorbs the stub's final block
  write before `FlashDeflEnd`; the GUI/CLI result still reflects the actual MD5
  verification that ran
- ESP32-S31 USB-OTG (`303A:0020`) now uses the RTC watchdog for a requested
  reset after all images pass MD5 verification. Sending a second `FlashDeflEnd`
  after espflash had closed the transfer caused the stub to return `C6 00`
  (reported as `Other (0x0)`). Reset errors now include the write and
  verification status and instructions for a manual reset
- ESP progress now counts acknowledged transfer blocks for each image. While
  the chip finishes writing and returns a single MD5 result, the GUI shows the
  elapsed wait and total time. The CLI also omits percentages for operations
  with unknown totals. The log records each successful MD5 wait
- DAP-Link / ST-Link progress uses the total announced for each operation and
  flash algorithm, so an erase no longer inherits the size of a later write
  or verification
- The GUI shows mandatory MD5 verification as enabled and locked for S31
  USB-OTG while preserving the preference for other ports. A successful reset
  request clears the stale download connection without probing runtime ports

### Changed

- The AnyLink logo now combines the initial A with a lightning bolt. The
  header uses the vector artwork, and the Windows icon includes sizes from
  16 to 256 pixels for different display scales
- Both modes now place device and write settings on the left, firmware and
  logs on the right, and the current action, progress or outcome in a fixed
  footer. The panes scroll independently on small screens. ELF options appear
  only when an ELF image is present
- The log opens by default with timestamps, copy and jump-to-latest controls.
  Scrolling back pauses automatic following. The footer reports a reset failure
  separately from the successful write

### Verified (without hardware)

- Offline tests cover port classification and conservative preselection,
  unique non-empty-serial port identity restoration, address parsing and
  configuration compatibility, BIN / ELF preflight, ELF symbol-table target
  detection and Flash mode/frequency header encoding, `flasher_args.json`
  parsing, multi-image overlap and capacity checks, multi-image and manifest CLI
  dry runs, invalid ELF rejection, S31 USB-OTG watchdog selection with fresh
  and reused stubs, reset errors, and suppression of reset on write or
  verification failure. Progress tests cover per-operation and per-image
  counts, unknown totals, long waits, and offline status text

### Verified on hardware

- ESP32-S31 USB-OTG: reproduced `C6 00` on a duplicate `FlashDeflEnd` using
  a zero-length transfer. After a single transfer end and RTC watchdog reset,
  the same board re-enumerated from `303A:0020` to `303A:4004`. This reset
  check did not erase or program any flash sectors
- ESP32-S31 USB-OTG (`303A:0020`, MAC `1c:29:04:d0:dc:a0`): AnyLink CLI loaded the
  embedded RAM stub from ROM in `0x800`-byte blocks, then wrote bootloader (`0x2000`),
  partition table (`0x8000`), otadata (`0xF000`), and `glove-app-1.0.52+53.bin`
  (`0x20000`, 2,755,632 bytes); all four MD5 checks passed, application write 15.14 s
  at 115200 baud with no reset requested
- After watchdog reset the board re-enumerated as `303A:4004` (SN `1C2904D0DCA0`,
  `COM35`/`COM36`); `COM36` logs showed the application running. This hardware
  record covers sequential BIN writes through the ESP32-S31 ROM-stub path; it
  does not validate automatic port preselection, single-session multi-image
  flashing, `flasher_args.json`, ELF conversion, or ELF Flash mode/frequency
  settings on hardware

## [0.4.1] - 2026-11-25

### Changed

- "复位运行" is now enabled by default for new and pre-existing configurations
  that do not yet contain the setting
- The last selected firmware file path is restored on startup and logged
- The last firmware directory is persisted separately so the file picker can
  reopen there even if the previous file has moved

## [0.4.0] - 2026-11-25

### Added

- "复位运行" / reset-and-run after a successful download, configurable and persisted
- "仅整片擦除" action that mass-erases all nonvolatile memory without downloading
- Confirmation step before the destructive erase-only action
- `anylink-cli --erase-chip [target]` for hardware erase diagnostics
- GUI progress/result feedback for erase-only operations

### Changed

- A successful download now explicitly reports whether the target was reset and
  left running or remains paused
- The erase-only operation and the download operation share busy state and are
  mutually exclusive

### Verified

- Real erase-only operation on an STM32G491RE; start and end of the 512 KiB flash
  both read back as erased (`FF`)
- Real download with reset-after-flash on the same target; core status read back
  independently as `Running`
- Confirmation UI for the destructive erase-only action

## [0.3.1] - 2026-11-25

### Fixed

- HEX files using double-CR line endings (`\r\r\n`), blank lines between records,
  leading/trailing whitespace, or a UTF-8 BOM no longer fail with
  `Failed to read or decode the IHEX file`
- HEX parsing now happens before the debug probe is opened, so file errors are
  reported without requiring a target connection

### Added

- `anylink-cli --validate-hex <firmware.hex>` for hardware-independent HEX validation
- Parse/download summary includes HEX record count, data bytes, and address range
- Regression test for tolerant HEX line normalization

## [0.3.0] - 2026-11-25

### Added

- Optional full-chip erase (`do_chip_erase`) with a destructive-operation warning
- ST-Link / ST-Link V2/V2-1/V3 support through the probe-rs ST-Link driver
- Probe cards now distinguish DAP-Link / CMSIS-DAP and ST-Link families

### Changed

- The probe scanner now lists all supported CMSIS-DAP and ST-Link probes
- Download results and logs include the selected erase mode
- Full-chip erase is persisted with the other application settings

### Verified

- Real full-chip erase, programming, and verification on an STM32H743ZI test board
- Flash tail at `0x081FFF00` reads back as erased (`FF`) after full-chip erase

## [0.2.0] - 2026-11-25

### Added

- AnyLink logo and Windows application icon
- Versioned Windows executable metadata, release archive, and in-app version badge
- Scrollable main page with a visible vertical scrollbar
- Searchable target-chip dropdown backed by the probe-rs target registry
- Intel HEX filter in the native firmware picker

### Changed

- The release GUI executable uses the Windows GUI subsystem, so double-clicking
  it does not open a console window
- Diagnostic commands moved to the separate `anylink-cli.exe`
- Removed the Rust / GPUI / probe-rs badge from the header
- Target selection now requires choosing an item from the dropdown; typing only
  filters the available targets

### Fixed

- A HEX file without any data in the target NVM region could previously be
  reported as successfully downloaded
- Long pages could be clipped instead of scrolling when the window was small

## [0.1.0] - 2026-11-25

### Added

- Initial DAP-Link flashing application
- probe-rs target-chip lookup
- Intel HEX download, erase, program, and optional verification
- Background flashing with progress and logs
- Configuration persistence for probe, target, firmware, and verification setting
