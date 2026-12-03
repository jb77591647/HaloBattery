# HaloBattery (Rust + Slint)

托盘电量工具的重写版：Rust + Slint，界面用 Slint 自带的 **Fluent** 设计系统（与
[Slint Gallery](https://docs.slint.dev/latest/demos/gallery/) 里 Fluent 风格同一套令牌）。

Python 版仍在仓库根目录，未改动，可继续使用。

## 现在能做什么

- 托盘常驻，左键单击弹出 / 收起浮窗，右键是原生菜单（显示设备 / 立即刷新 / 设置… / 关于 / 退出）
- 浮窗 400px 宽、屏幕居中弹出，按 Fluent 布局显示每台设备：图标、名称、总线与状态、
  电量条、**大号百分比**；exe 与全部窗口带应用图标
- **剩余使用时间**：从历史掉电斜率估算，显示在状态行（「剩约 2 小时 08 分」）；
  只在真实使用（在线、未充电、有应答）时显示，斜率不可信（样本太短、电量走平、
  外推超过 24 小时）自动隐藏
- 电量三档配色（数字与电量条同色）：≥60% 健康（绿 `#0F7B0F`）、21–59% 正常
  （黄 `#E8A33D`）、≤20% 预警（红 `#C42B1C`）；充电中为绿，休眠设备灰显
- 只报粗档位的设备（部分罗技耳机）显示「约 50%（良好）」而不是假精确的百分比
- **设置窗口**（托盘菜单 → 设置…）：刷新间隔（1/2/5/10 秒，默认 1 秒）、低电量提醒
  （Windows 原生 Toast，阈值 15/20/30%，每设备每次下降只提醒一次，充电后重置）；
  配置持久化到 `%APPDATA%\HaloBattery\settings.txt`
- **CPU / GPU 温度与风扇**（Legion Y7000P 2025，`root\WMI` 的 `LENOVO_OTHER_METHOD`）：
  浮窗里与无线设备之间用一条分割线隔开（没有无线设备时整块隐藏），托盘提示同样分行显示
  「CPU 63°C 1700 RPM」「GPU 43°C 1700 RPM」
- **温度告警**：CPU 与 GPU 各自独立设定档位（85 / 90 / 95 / 100°C），上升沿立即触发；
  超档期间每 5 分钟一条 Windows 通知、每 10 秒一个**不抢焦点**的置顶小浮层，
  回落 3°C 以上才复位；两者同时超档时合并成一张浮层
- 蓝牙设备直接读 SetupAPI 的 `DEVPKEY_Bluetooth_Battery`（约 5 ms 一次）
- **Logitech HID++ 2.0**：接收器 1–6 号槽位、有线 0xFF、0x1004/0x1000/0x1001/0x1F20 四个电量特征，
  没有特征表的 HID++ 1.0 设备回落到 0x0D / 0x07 寄存器（只读）
- **Razer**：90 字节 feature report（0x07:0x80 / 0x07:0x84），约 90 个鼠标 / 键盘 / HyperSpeed 接收器 PID
- **SteelSeries**：Nova 7 / Nova 5 / GameBuds 耳机（b0 交换）、Rival 3 / Aerox 3 系鼠标（aa / d2 交换）、
  老 Arctis 与 Nova Pro 基站各自的经典交换（九档电量显示「约 NN%」）
- **JBL**：Quantum 910 被动监听——耳机主动推包，读线程常驻，poll 永不等待
- **Corsair**：Void v2 / Virtuoso Max / HS80 Max（接口 4 的 65 字节交换，唤醒握手不进软件模式）；
  Dark Core RGB Pro SE 与 Virtuoso SE/XT 走 bragi/slipstream 路由帧（裸写 / 框式写两套，
  双重确认应答，电量缓存 + 冷却避免 7 秒窗口拖住轮询）
- **HyperX**：Cloud II Wireless 接收器（0xFF90:0x0303 集合，06 FF BB 命令，电量 + 充电位）
- **ASUS**：ROG / TUF 无线鼠标约 30 个 PID（00 12 07 命令，12 07 回显校验，老型号四档×25%）
- **Keychron**：Ultra-Link 8K 接收器 / M5 有线（接口 4，B3 06 feature report 请求，B4 回复
  byte 20 电量）
- **8BitDo**：D-input 模式手柄（Pro 2 / Pro 3 / SN30 / SF30）——**只监听，绝不切模式**（切模式
  会让 DirectInput 游戏失灵，上游 #101）；电量来自 Steam/游戏切换后的增强报告 byte 14
- **PlayStation**：DualShock 4 / DualSense / Edge——USB 直读输入报告（顺手发触发 feature report，
  USB 上无害）；蓝牙**只监听**（#96：切完整报告会断 DirectInput），Steam 已切换时读 0x11 / 0x31
  报告；线缆+蓝牙同连只显示一个图标；DS4 USB 无线适配器识别「未连接手柄」的空读数
- **Nintendo Switch**：Pro Controller / Joy-Con 蓝牙——先监听 0x30/0x31 完整报告，未切换则发一条
  只读的 0x02 子命令（中性震动数据，不会振动），从报告头 byte 2 的高半字节读电量档位（0..8 档）；
  USB 不读（线缆上即充电）
- **Xbox / XInput**：XInput 4 槽位粗档位（空/低/中/满 → 5/20/55/100%）+ **Windows.Gaming.Input**
  真实百分比（Rust 直调 WinRT，无 PowerShell 子进程）；第三方 Xbox 协议手柄（如 GameSir 接收器
  XInput 报 disconnected）由 WGI 兜底；蓝牙连接回落粗档位（WGI 蓝牙电量不可信，#97/#108），
  数量不配对时弃用 WGI 结果（Python 版的配对规则原样保留）；线缆上手柄保留上次无线读数；
  **虚拟手柄防护**——ViGEm 类（DS4Windows / reWASD 等映射工具）虚拟 Xbox 360 手柄的 HID 实例
  带 `&IG_` 标记、永远 100%「充电中」，当系统里微软手柄 VID 下只有这类虚拟实例时不报
- Pulsar / ATK / VXE / Hitscan 无线鼠标走 HID 协议（帧格式 0x08 + 0x04）
- **JM 固件家族三连**（共用 `00 00 02 02 00 83` feature 交换，`jm.rs`）：
  - **WLmouse**（Beast X / Max / Mini Pro）：feature 请求 + 心跳输入报告回落；静默接收器每 5 轮才全量搜索一次（上游 #62）
  - **G-Wolves**：共享 8K 接收器 3854 + 各型号独立接收器/线缆（约 40 个 PID），新协议与 getOldBattery 双交换；用 `FeatureReportByteLength=65` 选集合
  - **LAMZU Maya X**：dongle 001E / 线缆 001C，接口 2 的 0xFFFF 集合，线缆优先
- **MCHOSE**（三套协议，一个 provider）：
  - 0x5253 / 0x3837 家族（M7 Ultra 等，RealTek）：0xFF01 集合上**全反相** feature 帧（0x11 短报 / 0x12 长报双通道），
    每次读都重发请求（只读不问只会拿回请求本身）；接收器只在鼠标醒着时答真值，静默 = 保留灰显
  - **G7**（YJX-CHIP 0xA8A5:2255）：65 字节输出报告 → AA 30 输入报告（byte 8 电量 / byte 9 充电，#8 实测帧），
    非 G7 的 0xA8A5 设备一概不碰
  - **A5 Pro Max 一代**（0x2023，F013/F015/F019）：route 2 / 0x83 feature 交换，写一次 + 中途重发一次读八次（#149 实机确认）
- **AM Infinity 8K**（3151:5007）：basetta 要先收厂商 ~1 Hz 状态轮询才把电量镜像进状态报告——
  F7 空载轮询 → 30 ms → 读 0x05 状态报告（65/67 两种长度都试）；电量为 0 视作链路未就绪而非 0%
- **NZXT Lift Elite**（1e71:2101 接收器 / 2129 线缆，无公开协议、字节全部来自 CAM 的 USBPcap 抓包）：
  `4e 02 81 00 b0` 遥测请求 → `4e 02 97` 回复（byte 17-18 电量 LE、byte 22 bit0 充电），先跳过 `4e e5` ack；
  两个 id 一台设备一个图标，充电读数赢；CAM 开着时接收器不应答 → 灰显保留
- **Audeze Maxwell**（0x3329 dongle / USB-C 线缆，HeadsetControl 协议）：0x06 输出 / 0x07 输入 62 字节报告，
  回复是**滚动缓冲**——`d6 0c 00 00 <电量>` 标记逐帧扫描、最新帧优先；先发单包电量查询（0.19 s 对 1.48 s），
  无标记回落完整 20 包序列且记住单包无用；**协议无充电位**——线缆端点应答即充电（Maxwell 上线必充电）；
  接收器枚举为 "Audeze Maxwell Dongle" = 耳机关机，跳过读取；全回显卡死连续两轮给出提示
- 每行设备悬停出「改名」，改名持久化到 `%APPDATA%\HaloBattery\store.txt`
- 电量历史同文件落盘：只记变化，每设备保留最近 120 点——**只用于剩余时间估算**
  （v0.13.1 移除了迷你历史曲线：100% 满格色块没有信息量，视觉干扰大于价值）
- 托盘菜单可开关「开机自启」（HKCU Run）
- **需要管理员权限**（WMI 传感器只在提权进程里可读）：exe 启动时若未提权会自己弹 UAC
  重新拉起自己（`ShellExecuteW` + `runas`，带 `--elevated` 防递归）；用户拒绝则弹窗提示
  并最多重试 3 次，不给权限也能继续跑电量部分
- 轮询间隔可配置（默认 2 秒）；对从不应答的 HID 通道自动退避，稳态一轮约 8 ms

## 运行

```powershell
cargo build --release
.\target\release\halo-battery.exe
```

| 参数 | 作用 |
|---|---|
| 无 | 正常启动，托盘图标 |
| `--scan` | 列出本机所有 HID 集合（vid/pid/usage/page/报告长度/产品名），移植新协议的第一步 |
| `--probe` | 命令行打印每台设备与每个 provider 的耗时，不开窗口 |
| `--probe --verbose` | 同上，外加各 provider 的诊断（为什么某台设备没出来） |
| `--preview` | 正常轮询，但启动即展开浮窗显示真实设备（看真数据下的布局） |
| `--demo` | 用示例数据预览浮窗布局（四行，含低电量、休眠灰显、粗档位） |
| `--about` | 只打开「关于」对话框（验证 `AboutSlint` 署名渲染） |
| `--settings-preview` | 只打开「设置」窗口（示例值，不碰真实配置） |
| `--bench` | 打印从启动到托盘图标就绪的耗时 |

界面截图见 `preview/`。

## 结构

```
src/provider.rs   Provider trait：一个厂商协议要实现的全部（poll + diagnostics）
src/devices.rs    设备模型（kind / source / stale / approx）与「两次轮询是否相同」的比较
src/bt.rs         蓝牙：SetupAPI 枚举 BTHENUM + BTHLE，按 MAC 合并，音频服务判耳机
src/logitech.rs   Logitech HID++ 2.0 + 1.0 寄存器回落，接收器多槽位
src/razer.rs      Razer 90 字节 feature report：忙等/外占重试、接口探测缓存
src/corsair.rs    Corsair：Void v2 握手交换 + bragi/slipstream 路由帧（双重确认、读冷却）
src/hyperx.rs     HyperX Cloud II Wireless 接收器：06 FF BB 命令交换
src/asus.rs       ASUS ROG/TUF 鼠标：00 12 07 命令、回显校验、四档老型号
src/keychron.rs   Keychron Ultra-Link 8K / M5：B3 06 feature report 交换
src/eightbitdo.rs 8BitDo D-input 手柄：被动监听增强报告，绝不切模式
src/playstation.rs PS4/PS5 手柄：USB 直读输入报告、蓝牙只监听、双连接合并
src/nintendo.rs    Switch Pro/Joy-Con：0x02 子命令读报告头电量档位，蓝牙限定
src/xinput.rs      Xbox/XInput：4 槽位粗档位 + Windows.Gaming.Input 真实百分比（直调 WinRT）
src/jm.rs          JM 固件家族共享交换：0x83 feature 请求、a1 回复解析、心跳与 getOldBattery
src/wlmouse.rs     WLmouse Beast 系：feature 请求 + 心跳回落，静默退避
src/gwolves.rs     G-Wolves：共享 8K 接收器 + 各型号双协议，feature 长度选集合
src/lamzu.rs       LAMZU Maya X：dongle/线缆，接口 2 的 0xFFFF 集合
src/mchose.rs      MCHOSE：0x5253/0x3837 反相帧家族 + G7 YJX-CHIP + A5 Pro Max 三套协议
src/am_infinity.rs AM Infinity 8K：F7 状态轮询唤醒 basetta 镜像，0x05 报告读电量
src/nzxt.rs        NZXT Lift Elite：CAM 抓包遥测帧，双 id 一图标，充电读数赢
src/audeze.rs      Audeze Maxwell：滚动缓冲标记扫描、单包快问/全序列回落、线缆=充电
src/steelseries.rs SteelSeries：Nova/GameBuds b0 交换、Rival/Aerox 鼠标、老 Arctis 经典交换
src/jbl.rs        JBL Quantum 910：常驻读线程收耳机主动上报（无请求帧）
src/store.rs      重命名 + 电量历史持久化（%APPDATA%\HaloBattery\store.txt，纯文本）；
                  剩余使用时间：历史掉电斜率外推（当前放电段线性回归到 0）
src/settings.rs   用户设置持久化（%APPDATA%\HaloBattery\settings.txt）：刷新间隔、低电量提醒
src/toast.rs      低电量 Windows Toast：HKCU 注册 AppUserModelId，无打包免快捷方式
src/trayicon.rs   托盘图标软件绘制：电量条随最紧要设备变化
src/autostart.rs  开机自启：HKCU Run 键，per-user 无需提权
src/hid.rs        HID 枚举与重叠 IO 读写（带真实超时，路径里直接解析 vid/pid）
src/pulsar.rs     Pulsar 协议：17 字节帧、0x55 校验、静默退避
src/main.rs       托盘、浮窗定位、DWM 圆角、失焦隐藏、轮询线程
ui/app.slint      Fluent 浮窗 + 设置窗口 + 关于窗口 + 托盘菜单
tools/shot.py     PrintWindow 抓窗口成 PNG（脚本本身要先声明 DPI 感知）
```

### 加一个协议

1. 新建 `src/<vendor>.rs`，实现 `impl Provider for Xxx`（`poll(&mut self) -> Vec<Device>`）
2. `main.rs` 的 `mod` 列表加一行，`all_providers()` 里 `Box::new(...)` 加一行
3. `--scan` 看设备在哪个 vid/usage 上，`--probe --verbose` 看它为什么没出来

不需要改 UI、轮询、托盘或布局。

### 关于布局与定位

浮窗内所有元素用**显式坐标**而不是嵌套 layout。Slint 的 `VerticalLayout`
会把多余空间摊给子项，在 400px 定宽浮窗里表现为「整块内容被下推 ~40px」，
最后一行甚至挤出窗口。固定高度的列表用 `y: 56px + i * 64px` 反而更可控：
`fit()`（Rust 侧 `set_size`）与 `height:`（slint 侧）必须保持同一套算式
`100 + n * 64`。

`place()` **自己算**窗口尺寸再夹取到屏幕内（v0.13.1 起改为屏幕居中），不读
`window().size()`，也不用
`window().scale_factor()`：前者在 `set_size` 之后还会返回上一帧的值，后者在窗口
刚显示时返回 1.0。任一取值偏小，夹取就会放行一个越界的 y，窗口下半截落到屏幕外
——DWM 不绘制屏幕外部分，看起来就是「界面被截断」。

## 与 Python 版的差异（v0.13 范围）

已移植：蓝牙、**Logitech HID++ 2.0 + 1.0**、**Razer feature report 协议**
（鼠标 / 键盘 / HyperSpeed 接收器；BlackShark V2 Pro 2020 走专属线缆协议、
Barracuda Pro 接收器走 PA 协议，这两个子协议未移植，对应 PID 跳过）、
**SteelSeries**（Nova 7 / Nova 5 / GameBuds 耳机、Rival 3 / Aerox 3 系鼠标、
老 Arctis 与 Nova Pro 基站的经典交换；Rival 3 无线应答布局上游尚无硬件确认，
两种候选布局都接受）、**JBL Quantum 910 Wireless**（接收器主动推包，读线程常驻）、
**Corsair**（Void v2 / Virtuoso Max / HS80 Max 接收器交换；Dark Core RGB Pro SE
与 Virtuoso SE/XT 的 bragi/slipstream 路由帧——裸写与框式写两套帧型、双重确认
应答、SE 接收器先跑会话再问属性；轮询节奏加 120s 成功 / 60s 失败冷却，
协议不变只调节律）、**HyperX Cloud II Wireless**（0x0696 / 0x018B 两版接收器）、
**ASUS ROG / TUF 无线鼠标**（约 30 个 PID，G-Helper 协议，老型号四档×25%）、
**Keychron**（Ultra-Link 8K 接收器 / M5）、**8BitDo D-input 手柄**（只监听，
绝不切模式，未切换时显示提示文案）、**PlayStation**（DS4 / DualSense / Edge：
USB 直读 + 触发 feature report、蓝牙只监听、线缆+蓝牙双连接合并、DS4 适配器
空读数识别；Python 版的「蓝牙全报告模式」开关未移植——设置界面还没做）、
**Nintendo Switch**（Pro Controller / Joy-Con 蓝牙：监听 0x30/0x31、未切换发
只读 0x02 子命令、断联后保留 300 s 上次读数；USB 不读）、
**Xbox / XInput**（XInput 粗档位 + Windows.Gaming.Input 真实百分比——Rust 直调
WinRT，替代 Python 版的 PowerShell 子进程方案，无子进程开销；蓝牙回落粗档位、
WGI 配对规则、线缆保留上次无线读数等上游细节保留）、**JM 固件家族三连**
（WLmouse Beast 系——feature 请求 + 心跳回落 + 静默退避；G-Wolves——共享
8K 接收器与约 40 个型号 PID、新旧双交换、feature 长度选集合；LAMZU Maya X——
dongle/线缆）、**MCHOSE**（0x5253/0x3837 反相帧家族——双报告 id 通道、每读重问、
静默灰显；G7 YJX-CHIP——输出报告 + AA 30 输入报告；A5 Pro Max 一代——
route 2 / 0x83 交换）、**AM Infinity 8K**（F7 状态轮询 + 0x05 报告，链路未就绪
不算 0%）、**NZXT Lift Elite**（CAM 抓包遥测帧，双 id 一个图标）、
**Audeze Maxwell**（滚动缓冲标记扫描、单包快问/全序列回落、线缆端点应答即充电、
关机跳读、卡死提示），
Pulsar 系鼠标、多设备同框、休眠灰显、粗档位显示、失焦隐藏、单实例、
**托盘图标随电量变化**（软件绘制电量条，取在线设备里的最低非充电电量，
全在充电时取最低充电电量，无设备时灰色）、**开机自启**（托盘菜单开关，HKCU Run）、
**重命名设备**（行内编辑，持久化）、**电量历史落盘**（只记变化，每设备 120 点，
供剩余时间估算）、**剩余使用时间**（掉电斜率估算，Rust 版独有）、**设置界面**
（刷新间隔 + 低电量 Toast 提醒，v0.13）、**应用图标**（exe 资源 + 全部窗口，
v0.13.1）、**虚拟手柄防护**（ViGEm 类虚拟 Xbox 手柄不报，Rust 版独有）。

Razer 移植保留了 Python 版踩坑换来的两个细节：RGB 软件（Synapse/Chroma）
与电量读取共用集合时，「成功状态 + 类别不匹配」的外占包要继续读并重发；
键盘只在特定接口上应答，工作 (接口, 事务 id) 对缓存、拒绝 feature report
的接口冷处理 5 分钟。

**尚未移植**：Steam Deck、HyperX Cloud III 系、SteelSeries Elite、
Logitech Centurion、BlackShark 2020 / Barracuda 子协议等其余约 9 个
厂商/子协议，见 `providers/__init__.py` 的清单。

其它暂缺：检查更新、隐藏设备、诊断界面、蓝牙全报告模式开关（PS 手柄）。

## 许可证

本目录代码沿用仓库的 MIT 许可。

Slint 采用其 **Royalty-free Desktop, Mobile and Web Applications License**：
桌面应用免费，条件是展示 Slint 归属。本程序在「关于」对话框里内嵌了官方的
`AboutSlint` 组件（托盘菜单 → 关于），即满足该条款。详见 `THIRD-PARTY-NOTICES.md`。
