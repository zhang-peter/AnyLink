# AnyLink

基于 Rust、GPUI Fast / GPUI Kit、probe-rs 和 espflash 的固件下载工具，提供
`DAP-Link / ST-Link` 与 `ESP32 USB` 两种模式。

当前版本面向 Windows，支持：

- 检测并选择 DAP-Link / CMSIS-DAP 或 ST-Link / ST-Link V2/V2-1/V3 调试器
- 通过可搜索下拉框选择 probe-rs 目标芯片，输入内容仅用于快速过滤
- probe 模式选择 `.hex`；ESP32 USB 模式支持 `.bin`、32 位 ESP-IDF 应用 `.elf`
  和多镜像，也可直接载入 `flasher_args.json`
- ESP32 USB 模式枚举 USB 串口，并对原生 Espressif 端口执行有超时上限的只读 SYNC
  握手；无歧义时自动预选下载口，同时保留手动选择
- 自动预选不会选择 `303A:4004` 运行态接口，也不会自动打开 CP210x / CH340 / FTDI 等
  USB 转串口桥进行探测；上次端口仅在 VID / PID / 接口相同、双方都有非空序列号且当前
  唯一匹配时恢复，不按 COM 名回退；握手失败、多候选或桥接串口仍允许手动选择确认
- GUI 为单个手动 BIN / ELF 镜像提供常用地址预设，并记住上次有效地址；多镜像或清单的
  首项地址不会被当作下一次单文件地址，BIN / ELF 仍须填写显式、4 KiB 对齐的地址
- ESP32 多镜像在单次会话中烧写，连接前后全量校验地址、容量和扇区重叠；任一预检、
  写入或校验失败都不执行最后复位
- ESP32 ELF 由 espflash 转换为应用段并写到指定地址，可在 GUI 或 CLI 设置 ELF 镜像头的
  Flash 模式与频率；不自动生成或烧写 bootloader、分区表和 otadata
- ESP32 BIN / ELF 下载默认校验、不整片擦除、不自动复位；GUI / CLI 支持纯离线 DRY RUN
- 兼容含空行、异常 CR 换行、BOM 或行首尾空格的 Intel HEX 文件
- 下载前先校验 HEX 记录和地址范围，再连接调试器
- 默认擦除固件覆盖的必要 Flash 扇区，也可选择整片擦除
- 写入并可选校验；probe 模式成功后默认复位运行，ESP32 模式默认不复位
- 支持只执行整片擦除、不下载固件
- 自动恢复上次固件路径或 ESP 镜像列表、单手动镜像的上次有效地址和唯一匹配的端口身份，
  并记住文件选择器上次打开的目录
- 后台执行擦除或下载，界面保持响应
- 底部固定显示当前阶段、阶段用时和总用时；任务结束后显示校验和复位结果
- 设备设置、固件列表和带时间戳的运行日志可分别滚动，日志支持收起和复制
- 记住上次调试器、芯片、HEX 文件和擦除选项
- 独立版本号与 Windows 文件版本信息

![AnyLink 在 ESP32-S31 写入和校验阶段的界面（模拟设备示例）](docs/screenshot.png)

## 环境要求

- Windows 10 / 11 x64
- Rust stable（本项目使用 Rust 1.98）
- probe 模式：DAP-Link（CMSIS-DAP v1 或 v2）或 ST-Link，以及相应驱动
- ESP32 USB 模式：支持 ROM 串口下载的 ESP 芯片及可用 USB 串口；原生 USB CDC /
  USB Serial JTAG 和 CP210x、CH340、FTDI 等 USB 转串口桥均需要适用的系统或厂商驱动
- 已连接且供电正常的目标板
- ESP32 烧写前由用户通过 BOOT / EN 按键进入 ROM 下载模式；不同板型操作顺序可能不同，
  请查阅开发板说明。程序使用 NoReset 连接策略，不执行自动进入下载模式的复位序列；
  串口驱动或操作系统在打开 / 关闭端口时仍可能改变控制线电平，不能保证硬件绝不复位
- ESP32 自动探测只对原生 Espressif USB 端口执行只读 SYNC 握手；USB 转串口桥不会自动
  打开探测，必须由用户确认端口

## 构建和运行

```powershell
cargo run --release --bin anylink
```

或者执行完整检查、构建并生成 zip 包：

```powershell
.\scripts\build.ps1
```

生成文件：

```text
dist/AnyLink-v0.5.0-Windows-x64.zip
```

发布目录同时包含 GUI 程序 `anylink.exe` 和不打开窗口的诊断工具
`anylink-cli.exe`。双击 `anylink.exe` 不会弹出命令行终端。

## 使用方法

在右上角选择烧写模式。左侧选择设备并设置校验、复位和擦除选项，右侧核对固件和地址。
底部显示开始前还缺少的条件、执行进度或本次结果。运行日志默认展开，保留最近 250 条记录。
向上滚动可查看历史，点击“最新”回到底部继续跟随；“复制”会复制含时间戳的完整保留记录。

### DAP-Link / ST-Link 模式

1. 连接 DAP-Link / ST-Link 和目标板。
2. 启动 AnyLink，选择 `DAP-Link / ST-Link` 模式，点击“刷新”并选择调试器。
3. 打开“目标芯片”下拉框，输入 `STM32H743ZI` 快速过滤，然后点击匹配项。
4. 点击“选择固件”选择 `.hex` 文件。
5. 根据需求设置“下载后回读校验”“烧写前整片擦除”和“下载后复位运行”。
   - “下载后复位运行”默认开启，可在本次操作前取消
6. 点击“一键下载”。

上次选择的固件路径会自动恢复，并在启动日志中显示。后续重新选择文件时，文件对话框会定位到上次固件所在目录。

“整片擦除”选项作用于本次下载，默认关闭。启用后界面会显示红色警告。

如只需要清空芯片：

1. 选择调试器和目标芯片，无需选择 HEX。
2. 点击“仅整片擦除”。
3. 在红色确认区再次点击“确认整片擦除”。

“仅整片擦除”不会下载固件，且无法撤销。probe 模式成功下载后默认复位运行；
取消“下载后复位运行”可保持暂停。

### ESP32 USB 模式

1. 连接 ESP 开发板，安装适用的 USB 串口驱动，并手动通过 BOOT / EN 进入下载模式。
   原生 USB CDC、USB Serial JTAG 与 USB 转串口桥都需要可用驱动和正确的下载模式；
   接口名称或进入模式后的串口号可能变化，请重新刷新确认。
2. 选择 `ESP32 USB` 模式并点击“刷新”。程序会枚举所有 USB 串口：
   - 原生 Espressif USB 端口（`VID 303A`，运行态 `303A:4004` 除外）会进行一次有超时上限的
     只读 SYNC 握手，不加载 stub、不擦写、不复位。
   - `303A:4004` 标记为 ESP32-S31 运行态接口，不会被自动预选。
   - CP210x、CH340、FTDI 等 USB 转串口桥在探测阶段不会被自动打开，需在列表中手动确认。
   - 自动预选仅在具备明确依据时生效：上次端口只有在 VID / PID / 接口相同、双方都有非空
     序列号且当前身份唯一匹配时才会恢复，不按 COM 名回退；否则仅在恰有一个握手成功的
     下载口时选择它。若有多个握手成功的下载口，不会猜测。若没有握手成功的端口且恰有一个
     `303A:0020`，才按该已知下载口的 VID:PID 作保守回退。桥接串口或握手失败的端口仍保留在
     列表中，可手动选择后重试。
   - 自动预选只是初始值，可以随时在下拉框中改选；预选端口不代表已确认当前处于下载模式。
3. 点击“选择固件”选择一个 BIN、ELF 或 `flasher_args.json`，也可以通过“添加 BIN”
   添加多个 BIN；CLI 的 `--esp-flash-multi` 可组合 BIN / ELF。
   - BIN 和 ELF 的地址支持十六进制（如 `0x20000`）或十进制，必须按 4 KiB（`0x1000`）对齐。
     单手动镜像提供 `0x0`（合并镜像）、`0x2000`（bootloader 示例）、`0x8000`（分区表示例）、
     `0xF000`（otadata 示例）、`0x10000` / `0x20000`（应用分区示例）等预设；预设仅作提示，
     必须按实际构建配置核对。
   - 只有单个手动 BIN / ELF 行中格式有效且 4 KiB 对齐的地址会更新并保存“上次有效地址”，
     下次单文件可恢复该地址；多镜像或清单的首项地址不会被保存为下一次单文件地址，切换为
     单文件时也不会继承它们。上次镜像列表和 `flasher_args.json` 路径也会随 ESP 配置保存。
   - ELF 仅支持 32 位 ESP-IDF 应用 ELF。AnyLink 使用 espflash 将用户应用段转换为应用镜像并
     写到指定地址，不自动生成或烧写 bootloader、分区表、otadata。ELF 芯片识别只读取 ELF
     符号表中有效的 `IDF_TARGET_ESP32...` 标记，并与 `.espressif.metadata` 中的
     `build_info.CHIP_NAME` 交叉核对：两者冲突或出现多个不同目标标记时拒绝转换；离线检查
     必须获得可靠且唯一的目标芯片，缺失时不会猜测，应连接目标板或改用 BIN。连接实板时，
     已知的 ELF 芯片与实连芯片不一致会在擦写前拒绝；两者都缺失时会发出警告并按实连芯片转换。
   - GUI 和 CLI 的 `--flash-mode` / `--flash-freq` 用于设置 ELF 镜像头的 Flash 模式与频率，
     只影响 ELF 转换，不改变 BIN 内容或串口波特率。模式支持 `dio`、`dout`、`qio`、`qout`，
     频率支持 `auto`、`12m`、`15m`、`16m`、`20m`、`24m`、`26m`、`30m`、`40m`、`48m`、
     `60m`、`80m`；默认 DIO + 自动（使用芯片默认频率）。ESP32-S31 80 MHz 工程需在 GUI
     选择 80 MHz，或在 CLI 显式传入 `--flash-freq 80m`。
   - `flasher_args.json` 支持 `flash_files`、`flash_extra_images` 以及顶层标准或自定义镜像
     角色（如 `bootloader` / `partition-table` / `app` / `otadata`），相对路径按清单所在目录解析。
     GUI 启动时会重新解析已保存的 `flasher_args.json`，不信任配置中缓存的清单镜像和地址；
     若启动时解析失败，会保留手动镜像、解除清单绑定并在结果和日志中显式报错。保留清单绑定
     烧写时，GUI 会先重新解析并核对当前列表：内容变化时刷新可见列表并要求再次确认，解析失败
     则阻止启动；后端还会在擦除前再次解析当前清单，不使用 GUI 缓存。移除条目或成功添加有效
     手动 BIN 会解除清单绑定，后续按当前手动列表校验和烧写；全无效的 BIN 选择不会解除绑定。
     清单地址在 GUI 中只读，清单中的
     `flash_settings` / `extra_esptool_args` 不会覆盖 AnyLink 的校验、整片擦除和复位策略。
4. 按需设置校验、整片擦除和下载后复位：默认校验开启、整片擦除关闭、ESP 复位关闭。
5. 确认固件布局和将被擦除的数据后，点击“开始烧写”。连接前先按当前清单重新解析，并校验全部文件、
   4 KiB 对齐、重复地址、BIN 扇区重叠、畸形 ELF 以及 `.flash.appdesc` 的地址 / 长度结构；
   连接后、执行任何擦除前，对同一镜像快照核对目标芯片和 `.flash.appdesc` Flash 窗口、转换
   ELF，并校验转换结果的地址、实际 Flash 容量和全部镜像的扇区重叠。ELF 转换或任务内部发生
   panic 时会被捕获并作为错误结束任务，不会卡在执行中。
   所有镜像在同一串口会话中按地址排序写入，启用校验时全部镜像校验完成后才允许按设置执行
   最后复位；任一预检、容量、重叠、写入或校验失败都不会复位。
   默认不主动执行下载后复位运行，下载成功后请手动按 EN / RESET，或明确启用下载后复位。

程序不会盲选第一个串口，不会按 COM 名回退恢复端口，也不会猜测 BIN / ELF 地址或主动发送
DTR / RTS 自动下载复位序列。
但串口驱动 / 操作系统在打开或关闭端口时可能改变控制线电平，实际影响取决于开发板电路；
NoReset 不代表打开 USB 串口绝不会导致复位。
`--reset` / GUI 复位选项只控制成功烧写后的复位，不能代替烧写前手动进入下载模式。

**传输到 100% 后还要等多久？**

“正在传输镜像”按当前镜像已确认的传输块数计算进度。芯片收到最后一块后，可能还在解压和写入。
启用校验时，界面会切到“正在写入并校验”。16 MiB 的合并镜像在这里可能还要等几十秒，
请保持供电和 USB 连接，等待底部出现最终结果。

芯片只返回一次 Flash MD5，期间没有可用的校验百分比。界面每秒更新“已等待”和“总用时”，
系统允许动画时还会显示循环进度条。日志记录每个镜像从传输结束到 MD5 校验通过的用时。
所有镜像处理完毕后，程序会确认烧写会话已结束，再按选项请求复位。

**固件、清单和地址必须匹配构建产物：**

- 合并 BIN 通常从 `0x0` 烧写，但实际地址以构建配置及构建工具输出为准。
- 普通应用分区常用 `0x10000`，ESP32-S31 示例应用分区为 `0x20000`；不能只凭文件名确定地址。
  目标上必须已存在匹配的 bootloader、分区表及其他启动所需数据。
- ELF 只转换并写入用户应用段，仍需另行提供与该应用匹配的 bootloader、分区表和 otadata。
- 首次烧写新板建议使用包含 bootloader、分区表、应用及其他必要启动数据的合并 BIN。
- `flasher_args.json` 当前只接受非加密的 `.bin` 镜像；缺失、空文件、非 BIN、加密镜像、
  未对齐或溢出地址、地址冲突及扇区重叠都会在擦写前拒绝。
- 默认烧写仍会擦除覆盖范围所需的 Flash 扇区，扇区内原有数据会被破坏；
  启用整片擦除会删除整个 Flash，包括其他分区。请先备份需要保留的数据。

**ESP32-S31 USB-OTG 说明：**

- ESP32-S31 从内置 USB-OTG 端口进入 ROM 下载模式时会枚举为 `303A:0020`（例如 `COM34`）。
  该 ROM 的 RAM 数据块上限只有 `0x800` 字节；`espflash 4.7.0` 固定使用 `0x1800` 字节，
  会在这里超时。AnyLink 会对该端口先同步/识别芯片，复用已运行的 RAM stub，或在需要时用
  `0x800` 字节分块加载内置的 S31 RAM stub，再交给 espflash 执行擦除、写入和校验。
- `espflash 4.7.0` 的 `FlashDeflEnd` 固定只等 10 秒；写入末尾大量 `0xFF` 的 16 MiB
  合并镜像时，stub 可能仍在解压/写入最后一个压缩块。S31 USB-OTG 因此固定执行写后
  Flash MD5 同步，既确认写入内容，也避免提前报 `FlashDeflEnd` 超时。选中 `303A:0020` 后，
  GUI 会开启并锁定“烧写后校验”，切换到其他端口时恢复原来的校验偏好。
- 应用启动后通常重新枚举为 `303A:4004`（例如数据口 `COM35`、日志口 `COM36`）。该接口是
  运行态端口，不会被自动预选为下载口。复位请求成功后，GUI 会清除旧的下载口握手状态，
  保留已保存的设备身份。再次烧写前需手动进入下载模式，点击“刷新”重新确认 `303A:0020`。
- 连接时仍遵循 `NoReset` 策略，`DRY RUN` 不会枚举或打开串口。进入下载模式后请松开
  BOOT。开启“烧写后复位运行”或指定 `--reset` 时，所有镜像写入并通过 MD5 校验后，
  AnyLink 使用芯片的 RTC 看门狗复位。`espflash` 已用 `FlashDeflEnd` 结束传输，重复发送
  会被 stub 拒绝（`C6 00`，在 `espflash 4.7.0` 中显示为 `Other (0x0)`）。
- 如果提示写入和校验已完成、仅复位失败，松开 BOOT 后按一下 EN / RESET 即可尝试启动，
  无需为此重新烧写。应用启动后的 USB 接口取决于所烧写的固件。
- ESP32-S31 的 80 MHz Flash 工程使用 ELF 时需显式设置 `--flash-freq 80m`（GUI 选择 80 MHz）；
  默认 DIO + 自动使用芯片默认频率，不能假定与工程构建配置一致。

### 配置保存

配置保存在：

```text
%APPDATA%\AnyLink\config.json
```

后续启动会自动恢复上次配置，减少重复选择。ESP 模式的串口、镜像列表和地址独立保存，
不会覆盖 probe 模式的 HEX 和芯片配置；ESP 默认不复位。ESP 当前会保存上次端口身份
（VID / PID / 序列号 / 接口）与端口名、镜像列表及各项地址、`flasher_args.json` 路径、
单个手动镜像的上次有效地址和烧写选项。端口名不参与自动恢复；只有 VID / PID / 接口相同、
双方序列号均非空且身份唯一匹配时才恢复端口。

## 硬件诊断

### DAP-Link / ST-Link CLI

确认 DAP-Link 和目标芯片可以连接，但不擦写 Flash：

```powershell
target\release\anylink-cli.exe --check STM32H743ZI
```

读取芯片信息（只读，不擦写）：

```powershell
target\release\anylink-cli.exe --info STM32H743ZI
```

使用 HEX 文件验证解析、目标连接和 Flash 布局，同样不擦写：

```powershell
target\release\anylink-cli.exe --dry-run examples\dry-run-demo.hex STM32H743ZI
```

仅校验 HEX 文件，不连接任何硬件：

```powershell
target\release\anylink-cli.exe --validate-hex .\RX_RECOVERY_BL_APP.hex
```

仅整片擦除目标芯片（不下载固件）：

```powershell
target\release\anylink-cli.exe --erase-chip STM32H743ZI
```

查看版本：

```powershell
target\release\anylink-cli.exe --version
```

GUI 的 DRY RUN 模式：

```powershell
$env:ANYLINK_DRY_RUN = "1"
cargo run --release --bin anylink
```

probe 模式的 DRY RUN 仍会连接目标并验证 HEX/Flash 布局，但不会擦除或写入 Flash。
GUI 在该模式下禁用“仅整片擦除”，执行入口也会拒绝真实擦除。
切换到 `ESP32 USB` 后为纯离线检查，无需开发板或选择串口：选择 BIN、填写地址后点击
“离线检查”；也支持 ELF 和 `flasher_args.json`。离线检查不会枚举或打开串口，也不会连接、
擦写或复位，无法确认实际 Flash 容量；ELF 离线转换只从符号表读取有效
`IDF_TARGET_ESP32...` 标记并与 `.espressif.metadata` 的 `build_info.CHIP_NAME` 交叉核对，
冲突、多个目标标记或缺少可靠芯片信息时会拒绝，不会猜测。
正常启动时不设置此环境变量。

> `examples/dry-run-demo.hex` 只用于解析和布局测试，不是可运行固件，请勿用于实际下载。

如果 HEX 中没有任何数据落在目标 Flash 区域，程序会在擦除前停止，并提示检查 Intel HEX 扩展地址记录。例如 STM32 的 `0x08000000` 基地址需要 `:020000040800F2`。

### ESP32 USB CLI

列出 USB 串口并执行有超时上限的只读探测（不烧写）：

```powershell
target\release\anylink-cli.exe --esp-ports
```

`--esp-ports` 枚举所有 USB 串口，仅对原生 Espressif 端口执行只读 SYNC 握手，并以 `*`
标出无歧义时的推荐端口；`303A:4004` 运行态接口和 USB 转串口桥不会被自动推荐。没有上次
端口身份供 CLI 恢复，因此只按“唯一握手成功口；若无握手成功口则唯一 `303A:0020`”作保守
推荐。CLI 的烧写命令仍要求显式给出端口，不会静默改用推荐项；探测失败时可直接手动指定端口。

先手动进入下载模式，再使用明确的端口、BIN 和地址烧写。例如，以下假定构建产物是
地址为 `0x0` 的合并 BIN，**请按实际构建配置替换地址**：

```powershell
target\release\anylink-cli.exe --esp-flash COM3 .\merged.bin 0x0
```

ELF 同样写入指定地址。Flash 模式和频率必须与构建配置一致；下面以应用分区 `0x20000`、
DIO、80 MHz 为例（ESP32-S31 80 MHz 工程请显式指定频率）：

```powershell
target\release\anylink-cli.exe --esp-flash COM3 .\build\app.elf 0x20000 `
  --flash-mode dio --flash-freq 80m
```

直接使用 ESP-IDF 清单，或显式指定多个镜像：

```powershell
target\release\anylink-cli.exe --esp-flash COM3 .\build\flasher_args.json

target\release\anylink-cli.exe --esp-flash-multi COM3 `
  .\build\bootloader\bootloader.bin@0x2000 `
  .\build\partition_table\partition-table.bin@0x8000 `
  .\build\app.bin@0x20000
```

完整语法：

```text
anylink-cli --esp-flash <port> <firmware.bin|firmware.elf> <offset> [--flash-mode dio|dout|qio|qout] [--flash-freq auto|12m|15m|16m|20m|24m|26m|30m|40m|48m|60m|80m] [--no-verify] [--erase-all] [--reset] [--dry-run]
anylink-cli --esp-flash <port> <flasher_args.json> [--no-verify] [--erase-all] [--reset] [--dry-run]
anylink-cli --esp-flash-multi <port> <firmware.bin|firmware.elf@offset>... [--flash-mode dio|dout|qio|qout] [--flash-freq auto|12m|15m|16m|20m|24m|26m|30m|40m|48m|60m|80m] [--no-verify] [--erase-all] [--reset] [--dry-run]
```

- 串口始终是必填参数；单镜像必须显式提供地址，`flasher_args.json` 从清单读取地址，
  多镜像逐项使用 `<firmware@offset>`。地址支持十六进制 / 十进制，且须 4 KiB 对齐；
  波特率固定为 `115200`。
- GUI 的“添加 BIN”只添加 BIN；`--esp-flash-multi` 支持 BIN 或 ELF。ELF 会经过 espflash
  转换并只写入用户应用段，不会自动生成或烧写 bootloader、分区表、otadata。
- `--flash-mode` 支持 `dio`、`dout`、`qio`、`qout`；`--flash-freq` 支持 `auto`、`12m`、
  `15m`、`16m`、`20m`、`24m`、`26m`、`30m`、`40m`、`48m`、`60m`、`80m`。默认 DIO +
  自动（芯片默认频率），只影响 ELF 镜像头，不影响 BIN。ESP32-S31 80 MHz 工程请显式使用
  `--flash-freq 80m`。
- 清单模式烧写时后端会重新解析当前 `flasher_args.json`，不会沿用 GUI 或配置中的缓存地址。
- 多镜像在单次串口会话内按地址排序烧写，连接前/后全量校验地址、容量和扇区重叠；
  任一预检、容量、写入或已启用的校验失败都不会执行最后复位。
- 默认 `verify=true`、`chip_erase=false`、`reset_after_flash=false`。
- `--no-verify` 关闭可选的烧写校验；ESP32-S31 USB-OTG 仍会执行写后 MD5 校验。
  `--erase-all` 显式启用破坏性的整片擦除。
- `--reset` 显式启用成功烧写后的复位。默认不复位，要运行固件请手动复位或使用此选项。
- `--dry-run` 离线校验 BIN / ELF / `flasher_args.json` 和多镜像布局，不枚举或打开串口、
  不连接芯片、不擦写、不复位；仍必须填写端口，但该端口不必存在。ELF 离线转换需要能够
  从符号表唯一 `IDF_TARGET_ESP32...` 标记或 `.espressif.metadata` 的
  `build_info.CHIP_NAME` 获得可靠芯片，并会交叉核对两者；缺失、冲突或多个目标标记会拒绝，
  不会猜测。检查通过不代表硬件连接、烧写或校验已通过。

纯离线检查示例（需要实际存在且有效的 BIN，无需连接开发板）：

```powershell
target\release\anylink-cli.exe --esp-flash COM3 .\merged.bin 0x0 --dry-run
```

坏参数、未知或重复选项、缺少参数会打印用法并以状态码 `2` 退出；
文件读取、连接或烧写等运行错误以状态码 `1` 退出，成功为 `0`。

## 实现结构

```text
src/
├── main.rs              # GUI 程序入口（Windows GUI 子系统）
├── bin/anylink-cli.rs   # 独立命令行诊断工具
├── app.rs               # 应用状态、后台任务和事件处理
├── app/
│   ├── view.rs          # 窗口布局、模式切换与底部操作区
│   ├── view/            # 设备连接、写入选项与固件编辑
│   ├── progress.rs      # 阶段进度、计时与结果
│   └── log.rs           # 运行日志、复制与滚动
├── config.rs            # 配置读写
└── backend/
    ├── mod.rs           # DAP-Link / ST-Link 枚举、芯片解析、擦除和下载
    ├── esp.rs           # ESP 串口探测、BIN/ELF 转换、多镜像校验、S31 stub 与烧写
    └── esp_manifest.rs  # flasher_args.json 解析与离线校验
assets/
├── logo.svg             # 顶栏使用的矢量标志
├── logo.png             # 透明背景的高清标志
└── logo.ico             # Windows 程序图标
examples/
├── probe_smoke.rs       # 最小 probe-rs 调试器/目标连接诊断
├── flash_once.rs        # 命令行真实烧录诊断
├── read_flash.rs        # 回读目标 Flash 用于验证
├── h743-test-loop.hex   # STM32H743 最小复位循环测试固件
├── g491-test-loop.hex   # STM32G491 最小复位循环测试固件
└── dry-run-demo.hex     # 安全的 HEX 解析测试文件
```

修改 `assets/logo.svg` 后，可安装 `Pillow` 和 `resvg-py`，再运行
`python scripts/generate_logo.py` 更新 PNG 和多尺寸 Windows 图标。日常构建无需 Python。

## 版本管理

版本号的唯一来源是 `Cargo.toml`：

- 窗口标题和顶部应用名称旁显示当前版本
- Windows 可执行文件属性中写入 FileVersion / ProductVersion
- 发布目录和 zip 文件名包含版本号
- `CHANGELOG.md` 记录每个版本的变更

升级版本：

```powershell
.\scripts\bump-version.ps1 0.3.0
```

脚本会更新 `Cargo.toml` 并执行 `cargo check`。随后补充 `CHANGELOG.md` 并运行
`scripts\build.ps1` 生成版本化发布包。

下载流程：

```text
GPUI 按钮
  └─ 独立工作线程
       ├─ 枚举并打开指定 DAP-Link / ST-Link
       ├─ attach 目标芯片
       ├─ 解析 Intel HEX
       ├─ 擦除所需 Flash 扇区或整片擦除
       ├─ 写入
       ├─ 可选校验
       ├─ 可选复位并运行
       └─ 通过异步 channel 更新进度和最终结果
```

probe 模式默认下载选项：

- `verify = true`：下载后回读校验
- `do_chip_erase = false`：默认只擦除固件覆盖范围所需的 Flash 扇区
- 开启“整片擦除”后使用 `do_chip_erase = true`，优先调用芯片整片擦除功能
- `reset_after_flash = true`：默认下载后调用核心复位并运行，取消勾选可保持暂停
- 失败时不继续执行校验或运行固件
- “仅整片擦除”使用 probe-rs 的 mass-erase 流程，不依赖 HEX 文件

ESP32 模式默认校验、不整片擦除、不复位；通过指定串口以 NoReset 策略连接已经手动进入
下载模式的芯片，不主动发送自动下载复位序列，但不能排除驱动 / OS 打开关闭串口引起的电平变化。
多镜像在单次会话中按地址排序写入，全部容量 / 重叠校验和已启用的校验完成后才允许按设置复位；
任一失败路径均不执行最后复位。ELF 仅转换用户应用段，不补齐启动分区。纯离线 DRY RUN 在
串口枚举、打开或硬件连接之前返回。清单模式在后端擦写前重新解析当前 `flasher_args.json`；
畸形 ELF、异常 `.flash.appdesc`、转换或任务内部 panic 都会返回错误并结束任务，转换结果在
擦写前还要通过实际容量和扇区重叠校验。

## 无硬件检查

以下命令不执行硬件烧写，可用于复核编译、参数解析、配置兼容性和模拟设备安全边界：

```powershell
cargo check --all-targets --locked -j 1
cargo clippy --all-targets --locked -j 1 -- -D warnings
cargo test --all-targets --locked -j 1
cargo fmt --all -- --check
git diff --check
```

`-j 1` 降低 GPUI 等依赖首次编译的并发内存占用。ESP 测试使用离线文件和模拟设备，
不代表真实串口命令、控制线电平或 SPI 寄存器故障恢复已经通过硬件验证。

ESP32 离线测试覆盖端口分类与保守预选规则、上次端口身份恢复约束、地址解析与配置兼容性、
BIN / ELF 预检、ELF 目标符号与 Flash 参数、`flasher_args.json` 解析、多镜像容量与扇区
重叠校验、CLI 多镜像 / 清单 DRY RUN、无效 ELF 拒绝以及写入或校验失败不执行复位等安全边界。
上述离线测试本身未连接硬件；后续执行了真实硬件完整固件刷新与启动验证，记录见下。

## 已验证

以下包含已有 probe 模式的本机实测记录，以及 ESP32-S31 的完整刷新与启动记录；
ESP32 的完整业务功能和量产验收尚未完成，离线检查和参数测试不能替代真机测试。

- DAP-Link：`VID_0D28 / PID_0204`，CMSIS-DAP v2，序列号 `d2c384748294e2d101`
- STM32H743ZI：真实下载、校验、整片擦除和回读验证通过
- STM32G491RE：真实“仅整片擦除”和“下载后复位运行”验证通过
  - 仅整片擦除耗时约 101 ms
  - 擦除后 `0x08000000` 和 `0x0807FFF0` 均回读为 `FF`
  - 下载 767 字节测试固件耗时约 143 ms
  - 下载后独立读取核心状态为 `Running`
  - 回读测试标记：`0x08000020: CA FE BA BE`
- HEX 不含目标 Flash 数据时会在擦除前拒绝下载
- `RX_RECOVERY_BL_APP.hex` 的异常双 CR/空行格式已成功校验：
  - 16384 条数据记录
  - 524288 字节
  - 地址范围 `0x08000000–0x08080000`
- ST-Link 驱动与设备枚举代码已编译通过；当前环境没有 ST-Link 硬件，尚未做真机验证
- 此前 11 个单元测试通过，包括 HEX 容错、旧配置默认复位运行和 ST-Link / CMSIS-DAP 设备识别测试
- 此前 `cargo clippy --all-targets -- -D warnings` 通过
- ESP32-S31 USB-OTG（`VID:PID 303A:0020`，MAC `1c:29:04:d0:dc:a0`，`COM34`）：
  AnyLink CLI 在 ROM 模式按 `0x800` 字节分块加载内置 RAM stub，随后依次写入
  bootloader（`0x2000`，21,136 B）、分区表（`0x8000`，3,072 B）、otadata
  （`0xF000`，8,192 B）和 `glove-app-1.0.52+53.bin`（`0x20000`，2,755,632 B）；
  四次写入的 MD5 校验均通过，应用分区耗时约 `15.14 s`（`115200` baud，未请求下载后复位）。
  通过 watchdog 复位后设备重新枚举为 `303A:4004`（SN `1C2904D0DCA0`，`COM35`/`COM36`），
  `COM36` 日志显示固件正常运行（任务/审计日志持续输出）；完整整机功能尚未验收。
  该记录验证的是既有 CLI 顺序 BIN 烧写及 ESP32-S31 ROM stub 路径，不代表自动预选、
  单会话多镜像、`flasher_args.json`、ELF 转换或 ELF Flash 模式 / 频率设置已经完成实板验收

当前 G491RE 测试板运行最小 `B .` 循环固件，不初始化外设；如需恢复业务固件，直接使用原始 HEX 再次下载即可。

独立回读测试：

```powershell
cargo run --example read_flash -- STM32G491RE 0x08000000 48
```

## 当前限制

- probe 模式仅支持 Intel HEX，不支持 ELF、BIN、UF2；ESP32 USB 模式支持 BIN、32 位
  ESP-IDF 应用 ELF 和 `flasher_args.json`，不支持 HEX、UF2，也不自动生成或补齐
  bootloader、分区表、otadata
- `flasher_args.json` 仅支持非加密 BIN；GUI“添加 BIN”只添加 BIN，CLI 的
  `--esp-flash-multi` 支持 BIN 或 ELF
- probe 模式支持 DAP-Link / CMSIS-DAP 和 ST-Link，不支持 J-Link、FTDI 等其他调试器；
  此限制不排除 ESP 模式使用 FTDI 等 USB 转串口桥
- probe 模式不自动猜测芯片型号，需要手动选择一次并记住
- ESP32 USB 模式需要适用驱动并由用户手动进入下载模式；自动探测只对原生 Espressif 端口做
  只读 SYNC 握手，`303A:4004` 运行态接口不会自动选中，桥接串口不自动探测，多候选或
  握手失败时仍可手动选择确认；上次端口仅在 VID / PID / 接口相同、双方都有非空序列号且
  唯一匹配时恢复，不按 COM 名回退；无握手成功时，唯一 `303A:0020` 仅按 VID:PID 作保守
  回退预选；不支持自动进入下载模式，默认不复位运行
- 多镜像和 `flasher_args.json` 的首项地址不会成为下一次单文件地址；上次有效地址只由单个
  手动 BIN / ELF 行更新和恢复
- ELF 离线转换只从符号表有效 `IDF_TARGET_ESP32...` 标记和 `.espressif.metadata` 的
  `build_info.CHIP_NAME` 交叉识别芯片；缺失、冲突或多个目标标记时拒绝，需连接目标板或改用 BIN
- ESP 支持范围受 espflash 和芯片 ROM 串口下载能力限制；并非所有原生 USB 固件接口都能烧写
- Secure Download Mode 和无法识别 JEDEC Flash 容量的目标会在擦写前拒绝操作
- 不支持在线调试、RTT、固件取消或量产模式
- probe-rs 内置目标库不支持的芯片暂不能通过 probe 模式下载
- 写入会擦除固件覆盖的 Flash 扇区，请确认目标板上的原有数据可被覆盖
- “仅整片擦除”和多核目标目前只复位主核心（core 0）
