# JONSBO TH-240 Monitor

一个用于替代乔思伯官方 `JONSBO PC Monitor` 的**极简、低占用、免安装** Windows 托盘小工具，专注于把 **CPU 实时温度（摄氏度）** 发送到水冷冷头屏幕。

## 核心特点

- **极低资源占用**：纯 Rust + 原生 Win32 API 编写，无 .NET / WebView / Electron 运行时依赖，编译后单文件约 `337 KB`。
- **绿色免安装**：单文件 `.exe` 放入任意文件夹即可运行，配置保存在同级目录的 `jonsbo-th240-monitor.ini`。
- **无弹窗开机自启**：通过 Windows 任务计划程序（最高权限登录触发）实现开机自动启动，重启后不会弹 UAC 确认框。
- **稳定不闪烁**：采用 200ms HID 心跳写入（对齐官方发送节拍）与独立传感器采样频率（默认 1 秒），支持断线 / 休眠唤醒后自动重连。

## 硬件与系统兼容性

| 类别 | 状态 | 说明 |
|---|---|---|
| **乔思伯 TH-240** (`HID\VID_5131&PID_2007`) | **已实机验证** | 两位数字温度显示正常 |
| **乔思伯 TH-360** (`VID_5131&PID_2007`) | 预计可用（未实测） | 社区记录采用相同 64 字节 HID 温度协议 |
| 其他 `VID_5131&PID_2007` 屏显（如 D34） | 部分可用（未实测） | 本程序仅填充 CPU 温度与时钟，其他多参数格子将显示为 `0` |
| 串口图传屏（如 **DS916** `33C3:F101`） | **不支持** | 协议完全不同（USB CDC + JPEG 帧传输） |
| HDMI / DP 扩展副屏（如 **D41 副屏版**） | **不支持** | 属于标准 Windows 显示器，无需本工具 |
| **AMD Ryzen** (Zen 1–5) | **已实机验证** | 在 Ryzen 7 9800X3D (Family `0x1A`) 上验证通过 |
| **Intel Core** | 已实现（未实测） | 通过 `IntelMSR.bin` 读取 `IA32_THERM_STATUS` |

## 使用前准备

1. **安装 PawnIO 驱动**：读取 CPU 封装温度依赖官方签名内核驱动 **[PawnIO](https://pawnio.eu/)**（常见于 FanControl、LibreHardwareMonitor 等工具）。若未安装，托盘菜单会提示「未安装 PawnIO」。
2. **关闭官方软件**：运行本程序前请先彻底退出 `JONSBO PC Monitor`（并关闭其自启动），避免两个程序同时写入同一个 USB HID 设备导致屏幕闪烁。

## 使用说明

1. 双击运行 `jonsbo-th240-monitor.exe`（读取硬件传感器需管理员权限，首次手动启动会请求一次 UAC 授权）。
2. 程序常驻 Windows 右下角系统托盘，点击或右键托盘图标即可使用：
   - **状态行**：显示 `TH-240 已连接 / 未连接` 与实时 CPU 温度
   - **开机自启动**：开启 / 关闭任务计划程序自启
   - **暂停显示**：临时熄灭屏幕刷新
   - **刷新频率**：`0.5 秒` / `1 秒（推荐）` / `2 秒`
   - **退出**：发送待机/熄屏指令并退出

> 提示：程序默认将温度钳位在 `0..=99°C` 以匹配 TH-240 两位数字屏幕。

## 从源码构建

环境要求：Windows + Rust（MSVC 工具链，已验证于 `rustc 1.94.1`）。

```powershell
# 运行单元测试
cargo test

# 编译单文件 Release 可执行程序
cargo build --release
```

生成的可执行文件位于 `target\release\jonsbo-th240-monitor.exe`。

## 开源协议与致谢

- 本项目主体代码采用 [MIT License](LICENSE) 开源。
- `vendor/pawnio-modules/` 下内嵌的签名模块遵循 **LGPL-2.1** 协议，详情见 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) 与 [COPYING](vendor/pawnio-modules/COPYING)。
