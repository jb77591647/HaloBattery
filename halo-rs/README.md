# HaloBattery (Rust + Slint)

托盘电量工具的重写版：Rust + Slint，界面用 Slint 自带的 **Fluent** 设计系统（与
[Slint Gallery](https://docs.slint.dev/latest/demos/gallery/) 里 Fluent 风格同一套令牌）。

Python 版仍在仓库根目录，未改动，可继续使用。

## 现在能做什么

- 托盘常驻，左键单击弹出 / 收起浮窗，右键是原生菜单（显示设备 / 立即刷新 / 关于 / 退出）
- 浮窗按 Fluent 布局显示每台设备：图标、名称、总线与状态、电量条、百分比
- 电量低于 20% 用 Fluent 的警示红 `#C42B1C`，充电中为绿 `#0F7B0F`，休眠设备灰显
- 蓝牙设备直接读 SetupAPI 的 `DEVPKEY_Bluetooth_Battery`（约 4 ms 一次）
- Pulsar / ATK / VXE / Hitscan 无线鼠标走 HID 协议（帧格式 0x08 + 0x04）
- 每 2 秒轮询一次；对从不应答的 HID 通道自动退避，稳态一轮约 5 ms

## 运行

```powershell
cargo build --release
.\target\release\halo-battery.exe
```

| 参数 | 作用 |
|---|---|
| 无 | 正常启动，托盘图标 |
| `--probe` | 命令行打印设备与每轮耗时，不开窗口 |
| `--preview` | 正常轮询，但启动即展开浮窗显示真实设备（看真数据下的布局） |
| `--demo` | 用示例数据预览浮窗布局（三行，含低电量与休眠灰显） |
| `--about` | 只打开「关于」对话框（验证 `AboutSlint` 署名渲染） |
| `--bench` | 打印从启动到托盘图标就绪的耗时 |

界面截图见 `preview/`。

## 结构

```
src/devices.rs   设备模型（kind / source / stale）与「两次轮询是否相同」的比较
src/bt.rs        蓝牙：SetupAPI 枚举 BTHENUM + BTHLE，按 MAC 合并，音频服务判耳机
src/hid.rs       HID 枚举与重叠 IO 读写（带真实超时，路径里直接解析 vid/pid）
src/pulsar.rs    Pulsar 协议：17 字节帧、0x55 校验、静默退避
src/main.rs      托盘、浮窗定位、DWM 圆角、失焦隐藏、轮询线程
ui/app.slint     Fluent 浮窗 + 关于窗口 + 托盘菜单
tools/shot.py    PrintWindow 抓窗口成 PNG（截图脚本本身要先声明 DPI 感知）
```

### 关于布局

浮窗内所有元素用**显式坐标**而不是嵌套 layout。Slint 的 `VerticalLayout`
会把多余空间摊给子项，在 336px 定宽浮窗里表现为「整块内容被下推 ~40px」，
最后一行甚至挤出窗口。固定高度的列表用 `y: 56px + i * 64px` 反而更可控：
`fit()`（Rust 侧 `set_size`）与 `height:`（slint 侧）必须保持同一套算式
`100 + n * 64`。

## 与 Python 版的差异（v0.1 范围）

已移植：蓝牙、Pulsar 系鼠标、多设备同框、休眠灰显、失焦隐藏、单实例。

**尚未移植**：其余 28 个厂商协议（Logitech HID++、Razer、SteelSeries、JBL、Xbox 等）。
`src/devices.rs` 的 `Device` 和 `main.rs` 的轮询循环已经按「再加一个 provider」的方式
写好，`--probe` 可以直接验新协议。

其它暂缺：设置界面、开机自启、电量历史、重命名设备、托盘图标随电量变化。

## 许可证

本目录代码沿用仓库的 MIT 许可。

Slint 采用其 **Royalty-free Desktop, Mobile and Web Applications License**：
桌面应用免费，条件是展示 Slint 归属。本程序在「关于」对话框里内嵌了官方的
`AboutSlint` 组件（托盘菜单 → 关于），即满足该条款。详见 `THIRD-PARTY-NOTICES.md`。
