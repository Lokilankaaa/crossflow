# Changelog

All notable changes to **Crossflow** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [Unreleased] (`dev`)

_暂无未发布变更。_

---

## [0.4.8.1] - 2027-01-02

### Fixed
- **修复 Windows 11「跨显示器轻松移动光标」吸附瞬移导致 L 型错位三屏串屏的问题（Windows + macOS，#13）**：
  - `RuntimeLayout::local_segment_with_delta` 在跨本机显示器边界时优先沿真实物理鼠标位移方向 `(dx, dy)` 追踪（兼容指针加速，并过滤本机到本机的冗余光标 warp）。当两台同机显示器上下错位、远端设备嵌在凹角边缘时，不再被 Windows 11 竖向吸附瞬移拽回本机另一块屏，可顺畅直接切入相邻远端屏幕。
- **修复 Windows 本机焦点下高回报率鼠标打爆采集队列导致偶发无法跨屏的问题（Windows）**：
  - 移除 `HookState::enqueue` 中仅限远端焦点才合并 `CaptureEvent::Delta` 的限制，本机与远端焦点下均无损合并连续鼠标位移（严格保留按键/点击/滚轮顺序屏障），并将事件队列上限由 `256` 扩至 `1024`。
  - Windows 服务模式下采集线程异常重启时，自愈重试间隔由 `1200 ms` 缩至 `250 ms` 并在重启前同步刷新本机显示器列表、服务注入端显示拓扑与 `RuntimeLayout`；`WindowsCapture::poll()` 补充采集错误等待上报，便于精准诊断。

---

## [0.4.8] - 2026-12-29

### Added
- **3 档屏幕比例排布模式（默认「按物理尺寸」，Windows + macOS，#9）**：
  - 支持读取显示器真实 EDID 物理毫米尺寸（Windows `GetDeviceCaps(HORZSIZE/VERTSIZE)`、macOS `CGDisplayScreenSize`，自动适配竖屏旋转并在缺失 EDID 时回退至逻辑 DPI 推算），画布右上角新增模式切换下拉框（**按物理尺寸** / **按系统缩放** / **原生像素**），切换后实时同步至全部已连接设备并各自记忆布局坐标。
  - **按物理尺寸**模式下，例如将 13.6 寸 MacBook 摆放在 27 寸主屏下方时，仅物理重合的边缘区间可穿越，未覆盖区间停在主屏边缘；屏幕卡片同步展示英寸与毫米尺寸（如 `26.9" · 596×335 mm`）。
  - **按系统缩放**模式按显示器 DPI 缩放逻辑分辨率排布（解决高分屏与 1080p/Mac 跨屏尺寸比例悬殊的问题，#9），同时在全部 3 档模式下通过 `screen_motion_scales` 保持光标移动速度 100% 一致。
- **Windows 控屏移出前台焦点可选开关（默认关闭）**：
  - 侧边栏新增「控屏时移出前台焦点（防游戏跟动）」开关：默认关闭以保障后台游戏手柄直通与小黄鸭等外置插帧工具前台焦点不受影响；开启后在切往远端设备时将前台焦点移至透明 1×1 承载窗，阻止直接读取 `Raw Input` 的全屏/窗口化游戏继续响应远端鼠标移动。
- **双端「重新搜索」按钮与 mDNS 空闲自愈（Windows + macOS，#10 / PR #11，感谢 @linker2008）**：
  - 长时间未发现设备且空闲超过 60 秒时，自动轮换重建 mDNS 守护进程（带 2 秒重启退避），自愈 macOS 休眠唤醒或网络切换后的局域网发现卡死问题。
  - 处于「正在发现设备」（尚未连上任何设备）状态时，双端左上角状态卡片自动显示「重新搜索」按钮，可一键立即重启发现会话。

### Fixed
- **修复多设备冷启动初始屏幕排列两端不一致的问题（Windows + macOS）**：
  - `MeshLayoutBook::rebuild_with_metrics` 按 `device_id` 字典序固定排列所有设备（含断链重排回退路径），确保任意节点冷启动算出的初始坐标逐字节一致。
  - `merge_remote_layout_with_metrics` 与 `layout_scale_mode` 在同版本号（`revision` 相等）分歧时引入确定性 Leader 仲裁（`remote_device_id < local_device_id`），彻底消除两端初始排布分歧且无广播风暴。

---

## [0.4.7.2] - 2026-12-15

### Changed
- **正式采用 GNU GPL-3.0-only 开源协议并附带 `NOTICE` 署名与品牌保护条款（Windows + macOS）**：
  - 仓库根目录新增官方全文 `LICENSE`（GNU GPL v3.0 Only）与 `NOTICE`（依据 GPLv3 第 7 条，明确要求保留原作者 `Lokilankaaa` 版权声明与出处、显著标明修改、禁止冒用 `Crossflow` 名称与官方图标二次打包分发，并说明闭源商业双许可联系通道）。
  - 在 `Cargo.toml`、`crates/crossflow-bridge/Cargo.toml`、Windows `.exe` 文件属性（`Copyright` / `Authors`）与 macOS `Info.plist`（`NSHumanReadableCopyright`）全面写入版权与协议元数据。
  - Windows 与 macOS 构建打包流程自动随安装包附带 `LICENSE` 与 `NOTICE` 文件。

---

## [0.4.7.1] - 2026-12-10

### Fixed
- **彻底修复企业内网 / Windows 防火墙单向拦截 `TCP 24801` 导致拖入文件与「发送文件到」静默失效的问题（Windows + macOS）**：
  - `MeshControl::Hello` 新增向后兼容协商标记 `aux_follows_main_initiator`，双方升级后文件/剪贴板通道（`TCP 24801`）首次建连直接复用主通道（`TCP 24800`）已成功穿透防火墙的出站方向。
  - `AuxSession::spawn_mesh_peer` 升级为交替双向回退建连，每轮同时优先接管已入站连接避免双端同时拨号冲突，并将建连与 Noise 握手超时放宽至 `1200 ms` / `4 s`；即便仅 Windows 单端升级，也可在第 2 轮反向连上旧版 Mac 的 `24801`。
  - 若双向均尝试后（≥ 5 秒）`24801` 仍不可达，拖拽或「发送文件到」不再静默丢件，立即在界面展示明确的失败提示（指引检查防火墙放行 `TCP 24801` / `crossflow.exe` 或更新双方客户端）。

---

## [0.4.7] - 2026-12-04

### Fixed
- **彻底修复 macOS `PeerProcessRunner` 长期运行的 autorelease 内存泄漏（约 60 MB/小时，#8，感谢 @linker2008）**：
  - `PeerMeshModel.swift` 中 `stdout` 排空循环每次 `availableData` 迭代包入 `autoreleasepool`（仅带出 `Bool`），彻底释放每次读取产生的 16 KB autoreleased `NSData`，长时间运行物理内存稳定在 ~32–34 MB。
  - 在 `buffer` 变更前以 `Data(buffer.prefix(upTo: nl))` 独立拷贝单行，消除整块 `Data` 写时复制（COW），尾帧直接 `removeAll(keepingCapacity: true)` 避免多余搬移。
  - 丢弃的 `stderr` 直接重定向至 `FileHandle.nullDevice`，移除冗余管道与常驻后台 GCD 排空线程；同步为 `AppUpdater.computeFileSha256` 读块循环补充 `autoreleasepool`。

### Changed
- **双端应用内自动更新器支持任意多元组版本号比对（Windows + macOS）**：
  - `AppUpdater.cs` 与 `AppUpdater.swift` 版本解析与比较由三段固定 `(Major, Minor, Patch)` 升级为 2–8 段任意长度数字元组（支持 `0.4.7.1`、`0.4.7.1-rc.1` 等四段及以上热修版本号），缺失尾段按 `0` 对齐比对，后续发布小补丁热修也可正常触发一键在线更新。

---

## [0.4.6] - 2026-12-01

### Fixed
- **三台及以上设备全网状互联显示与焦点修复（Windows + macOS）**：
  - 修复状态栏、系统托盘提示/右键菜单与 macOS 菜单栏写死只读第 1 台远端设备的问题：多机互联时正确汇总显示「已连接 N 台设备（名称列表）」，焦点切到第 3 台及以上设备时准确显示实际焦点设备名及对应信道/IP。
  - 修复三机串联布局（如 `Win1 — Mac — Win2`）中任意中间设备短暂离线时 `MeshLayoutBook::rebuild` 清空覆盖已保存位置的问题，改为临时拼边并在设备重连后自动恢复原排列；同 `revision` 布局同步支持自动学习新接入设备坐标，新接入设备自动与当前最右锚点屏垂直对齐。
  - 修复布局热更新时 `RoutedInput::update_runtime` 未将当前焦点坐标映射到移动后屏幕矩形内导致触发 `movement start must be on the source screen` 捕获重启的缺陷。
  - 优化双端画布屏幕卡片排版（去除正文与左上角 `#N` 重复编号、小屏卡片自动留出 `#N` 徽章间距、扩展至 6 种区分色），修复 macOS `Dictionary(uniqueKeysWithValues:)` 重复键潜在崩溃；状态签名纳入活跃设备数与屏幕数，设备上下线即时刷新；并对局域网陌生设备的重复握手失败日志做 30s 限频。
- **彻底修复直连网口 `/16` 子网掩码导致的三机每 650ms 断连/重连死循环闪烁**：
  - `peer_mesh` 信道优先级与子网匹配升级为最长前缀优先（`/24` 优先于 `/16`），并对 `192.168.50.x` 直连口强制至少按 `/24` 匹配，根治 macOS 直连口配为 `255.255.0.0` 时吞并 `192.168.1.x` Wi-Fi 与 `192.168.194.x` ZeroTier 导致直连升级被拒、反复断连闪烁的问题。
- **屏幕排列画布升级为任意像素顺滑拖动（Windows + macOS）**：
  - 将原先 `24 px` 跨全部屏幕顺序吸附（多屏下产生“按格子一格一格跳”的手感）重构为**两级邻接最近边择优磁吸**（仅对真正相邻屏幕生效，贴边磁吸 `10 px`、齐平微调 `6 px`），平时任意像素顺滑微调；按住 `Alt`（Windows）/ `Option`（macOS）拖动可彻底关闭磁吸自由定位；macOS 补齐松手避让重叠逻辑。

---

## [0.4.5] - 2026-11-29

### Added
- **跨设备文件「按需粘贴传输」与不抢焦点悬浮进度条 HUD（Windows + macOS）**：
  - 复制文件（`Ctrl+C` / `Cmd+C`）时不再提前偷传或污染 `Downloads/Crossflow`，仅广播约 150 字节轻量元数据通告 `FileOffer`；仅在目标机明确触发粘贴（Windows `Ctrl+V` / macOS `Cmd+V`，无论远端键鼠还是本机键盘）时才发起 `FileRequest` 按需拉取。
  - 按需粘贴文件流式写入独立自动清理临时缓存（`paste-cache`，最多保留最近 5 批 / 30 分钟），校验通过后写入系统剪贴板并自动向当前前台窗口触发原位粘贴——在桌面、资源管理器任意目录、Finder、微信/QQ、Antigravity 等界面按粘贴，文件直接落到该位置。
  - Windows 文件剪贴板升级为与系统资源管理器 `Ctrl+C` 完全一致的原生 Shell `IDataObject` 管道（`SHParseDisplayName` → `SHCreateDataObject` → `OleSetClipboard` → `OleFlushClipboard`），完整生成 `DataObject`、`Shell IDList Array`、`CF_HDROP`、`FileNameW` 等全部格式，彻底兼容 Windows 11 桌面（`Progman`）、资源管理器（`CabinetWClass`）与第三方应用；自动粘贴采用与物理键盘一致的硬件扫描码 `KEYEVENTF_SCANCODE` 分步节拍注入并等待初始 `Ctrl` 释放。
  - 双端新增不抢焦点右下角悬浮传输进度条 HUD（Windows 原生 Win32 `WS_EX_NOACTIVATE | WS_EX_TOPMOST` 圆角卡片 `TransferHudWindow`；macOS 原生 `NSPanel(.nonactivatingPanel)` + SwiftUI 磨砂卡片 `TransferHudController`），主界面关闭到托盘/菜单栏也能实时看到传输进度条、百分比、实时速率（`MB/s`）与取消按钮，完成后自动淡出。

---

## [0.4.4] - 2026-11-28

### Added
- **远端 `Win + L` / `Cmd + L` 锁定 Windows 与「锁屏（焦点设备）」快捷键（Windows + macOS）**：
  - Windows 接收端识别远端发来的纯 `Win + L`（含 Mac 端 `Cmd + L`），自动释放修饰键后调用 Win32 `LockWorkStation()`，彻底解决 Windows 忽略 `SendInput` 注入 `Win + L` 的限制。
  - 新增可自定义全局快捷键「锁屏（焦点设备）」（`lock_device`，默认 `Ctrl + Alt + Shift + L`，双端侧边栏可自由录制或清空）与 `MeshControl::LockWorkstation` 加密控制帧：焦点在远端时直接锁定远端系统（Windows 调 `LockWorkStation()`、macOS 调 `SACLockScreenImmediate()`，并兼容旧版 macOS 回退 `Ctrl + Cmd + Q`），焦点在本机时锁定本机。
- **文件传输接收通知、进度展示与原生文件选择器（Windows）**：
  - 新增 Windows 原生 `NIF_INFO` 托盘气泡通知（文件接收成功/发送完成/传输失败提示保存路径）与托盘悬停/右键菜单实时传输进度显示。
  - 将托盘「发送文件」从隐藏窗口/高权限下易静默失效的 WinRT `FileOpenPicker` 替换为原生 Win32 STA `GetOpenFileNameW`。

### Fixed
- **彻底打通 Windows 锁屏界面（`WinSta0\Winlogon`）远程键鼠控制与密码/PIN 输入**：
  - Windows 服务模式（`CrossflowInputService`）改为按桌面生命周期动态创建干净的独立 `DesktopActor` 线程执行 `SetThreadDesktop`，根治反复在 `Default <-> Winlogon` 切换时触发 `ERROR_BUSY (170)` 的问题；锁屏期间保留服务注入连接并暂停用户态低级钩子采集。
  - `Winlogon` 安全桌面上为字母、数字、小键盘（区分 `NumLock`）和修饰键自动补齐显式 `wVk` 并清除 `KEYEVENTF_SCANCODE`，解决 Windows 11 锁屏 `LogonUI.exe` 忽略纯扫描码键盘事件导致“鼠标能动但敲 PIN/密码无反应”的问题。
  - 为 `SharedPipeHandle` 引入显式 `close_event` + `PipeCloser::close()` 与 `WaitForMultipleObjects` + `CancelIoEx`，并移除重叠管道上的阻塞式 `FlushFileBuffers`，根治客户端断开/重连时双向 `PipeReader` 线程泄露导致 `CrossflowInputService` 命名管道永久 `ERROR_PIPE_BUSY (231)` 死锁的问题。
- **彻底修复 Windows 关闭主界面到后台托盘后频繁断链/失灵（且托盘仍显示已连接）**：
  - 对 `Crossflow.Windows.exe`、`crossflow.exe peer` 与 `input-worker` 调用 `SetProcessInformation(ProcessPowerThrottling)` 关闭 Windows 11 自动 EcoQoS（效率模式）及隐藏窗口定时器降频（`IGNORE_TIMER_RESOLUTION`），并在隐藏到托盘后重新声明，兼容 Win10/Win11。
  - `peer` / `input-worker` 进程提升至 `ABOVE_NORMAL_PRIORITY_CLASS`（保留系统服务模式 `HIGH_PRIORITY_CLASS`），`WH_MOUSE_LL` / `WH_KEYBOARD_LL` 捕获线程提升至 `THREAD_PRIORITY_HIGHEST` 并关闭线程节流，杜绝隐藏后台后触发 `LowLevelHooksTimeout` 被系统静默摘钩。
  - 将 `peer_mesh` 对 UI 的 `stdout` 状态推送拆至独立后台 `StatusEmitter`（单槽最新快照合并），即使 UI 进程暂时卡顿也绝不阻塞 1000 Hz 键鼠与 KeepAlive 主循环；空闲状态心跳降至 1000 ms，`mesh_wake_detected` 阈值放宽至 15 s 并在 `native_io` 重建时重置时钟，`native_io` 启动失败增加 400 ms 退避，`route_enabled` 精确反映采集/注入存活状态。
  - Windows 主窗口隐藏至托盘时合并状态派发，仅即时更新托盘图标与右键菜单，跳过后台 XAML 重绘与重复读注册表，重新打开主界面时瞬间补刷；日志新增 2 秒空闲自动落盘，便于实时诊断。
- **WeGame / 反作弊游戏退出后低级钩子自愈 & 文件跨屏粘贴体验优化**：
  - 新增 `RoutedHooks::heal_if_stale()` 看门狗：交叉比对 `WM_INPUT` 原始鼠标流与 `WH_MOUSE_LL` 回调计数，当反作弊或系统超时静默摘除低级钩子时在 ~0.1 ms 内原地无感重装键鼠钩子，无需重启或断连。
  - Windows 文件剪贴板同步同时写入 `CF_HDROP` 与 `Preferred DropEffect = DROPEFFECT_COPY`，确保接收后在资源管理器、桌面、微信/QQ 中直接按 `Ctrl + V` 即可粘贴落盘；消除剪贴板写入回环竞态、兼容 OneDrive 占位文件并新增 Windows Defender `rename` 重试与 30 s 读写超时。

---

## [0.4.3] - 2026-11-28

### Fixed
- **双 Windows Wi-Fi 连接、老款 CPU 与任务管理器专项优化**：
  - 修复普通权限模式下打开任务管理器 / 管理员窗口触发 Windows UIPI（`Win32 5 / ERROR_ACCESS_DENIED`）时错误触发 `physical_stop` 锁死暂停或反复重启 `input-worker` 的问题（如需远程直接操作管理员窗口内部，可开启内置「Windows 服务模式」）。
  - Windows 接收端对桌面就绪与显示器拓扑增加 `100ms` 缓存并消除 `move_by` 重复校验，单帧系统调用开销降低 **50 倍以上**。
  - 有线直连 / 有线局域网保持完整 **1000 Hz**；Wi-Fi / ZeroTier 通道自适应 **125 Hz（8ms）** 平滑合并发送并引入 TCP 队列背压（阈值 8，无损累加位移，点击/按键/切边 0ms 即时转发）与批处理 `flush()`，队列上限提至 `1024`。
  - 接收端新增 `coalesce_inbound_packets` 无损合并 Wi-Fi 突发鼠标移动帧（严格保留按键/滚轮/切屏顺序屏障），单帧异常时主动回发 `RevokeControl`。
  - 放宽老款 CPU 与 Wi-Fi 弱网超时：Worker RPC / 输入老化 `30ms → 250ms`、租约 `150ms → 600ms`、采集租约 `100ms → 1500ms`、Wi-Fi 建连 `300~350ms → 1200ms`、握手 `2s → 4s`、静默断连 `9s → 18s`。
- **彻底根治 Windows 中文输入法与本机微信打字异常（候选框悬空 / 文字不上屏 / Backspace 失灵）**：
  - 彻底删除 `read_caps_lock()` 中每 `350ms` 对前台应用调用的 `AttachThreadInput`，改为零副作用直接读取 `GetKeyState(VK_CAPITAL)`；本机打字期间不再每 `350ms` 向微信 IME 窗口发送同步 `WM_IME_CONTROL`（仅在跨屏切换瞬间同步一次输入法状态）。
  - Windows 接收端对 `Backspace`、`Enter`、`Space`、`Tab`、`Escape`、`Delete`、`Insert`、方向键及 `Home/End/PageUp/PageDown` 改为携带显式 `wVk` + 硬件 `wScan` 注入，彻底解决微软拼音 / 搜狗 / 微信输入法吞掉 `wVk = 0` 退格键的问题。
  - 接收端新增 `250ms` 自身刚释放键位宽限窗，避免快速连按 Backspace / 鼠标键被 `GetAsyncKeyState` 异步滞后误杀；发送端钩子补充 `VK_BACK` 等编辑键 `vkCode` 直接映射兜底。
- **彻底修复 Windows 屏幕排列画布「拖不动 / 拖一下又拖不动」**：
  - 将屏幕块底色与点击事件从 WinUI 3 `ContentControl` 移至外层 `Border`，整块屏幕任意位置 100% 可抓住拖动，拖动时自动置顶层级。
  - 调整 `Focus` 与 `CapturePointer` 顺序防止焦点切换误丢捕获；扩大边缘磁吸半径至 `24px`，松手轻微重叠时自动吸附至最近无重叠贴边位置；补齐 `lastLayoutSignature` 并增加 `700ms` 过期快照防弹回保护。
- **连接中改变屏幕朝向 / 分辨率 / 插拔显示器实时热同步**：
  - 修复 Windows `WM_DISPLAYCHANGE` 错误触发紧急暂停锁死 `user_paused` 的问题，改为无感自动重启采集与注入。
  - 新增 `MeshControl::DisplaysUpdate` 加密控制帧，连接状态下实时同步显示器几何变化并刷新双端画布与路由表；若横竖屏切换导致两屏间出现空隙或重叠，自动重新边缘吸合连通。
- **修复 macOS 锁屏黑屏后移动鼠标过去未自动点亮屏幕**：
  - 移除 `CGDisplayIsAsleep(CGMainDisplayID())` 误判跳过逻辑，改为复用 `IOPMAssertionID` 无条件调用 `IOPMAssertionDeclareUserActivity(kIOPMUserActiveLocal)`，收到 `Kind::Arm` / `FocusState` / 远端输入时立即点亮黑屏并在唤醒重建后自动承接控制权。
- **修复 Win 控制 Mac 时 Mac 端不显示焦点屏幕高亮**：
  - 节点重连时重置 `last_broadcast_focus`，新增 `remote_focus_active` 区分最近活跃操作方并禁止被动接收端反向覆盖广播；收到 `Kind::Arm` / `Kind::Position(display_id)` 直接推导目标屏高亮；为 macOS 紧凑尺寸屏幕块补齐「焦点」提示。

---

## [0.4.2] - 2026-11-28

### Added
- **「关于与社区支持」页面（Windows + macOS）**：新增「更新与诊断」与「社区与支持」双页签页面（侧边栏顶部 `ⓘ`、侧边栏底部「关于与社区」及托盘/菜单栏快捷入口），展示 MIT 开源 / 免费无广告 / 本地零遥测理念以及项目仓库、作者 GitHub 与哔哩哔哩主页入口。
- **自更新加速线路与通道升级**：支持选择下载加速线路（`GitHub 官方直连`、`GH-Proxy · gh-proxy.com`、`GHFast · ghfast.top`、`自定义 HTTPS 镜像前缀`），镜像超时或 SHA-256 校验异常时自动回退 GitHub 官方直连；支持切换「仅正式版」与「含测试版 (-rc)」通道，主查免 API 限流的 `releases.atom`；新增一键复制脱敏诊断并前往 GitHub Issues 反馈以及本地日志/配置目录快捷入口。

### Fixed
- **彻底修复长待机唤醒后剪贴板共享失效**：
  - 在 `MeshControl::Hello` 中显式交换对端真实 `aux_port`（入站旧版兜底 `24801`），根治由对端主动建连时错误拨号 `临时源端口 + 1` 导致 `24801` 辅助通道无法连接的问题。
  - `AuxMeshHub::stop()` 改为同步等待旧 `accept` 线程释放端口后再重绑，并增加 10 次重试与动态端口兜底，根治唤醒重建时 `24801` 监听丢失的问题。
  - `AuxSession` 新增自愈重连循环与过期入站连接清理，并对重连失败日志做节流防止日志文件膨胀。
  - Windows 剪贴板写入改用标准 `HWND_MESSAGE` 线程所有者窗口修复无窗口后台进程下 `SetClipboardData` 失败隐患；移除 `last_sent_hash` 拦截，确保重启/重连后重复复制同一段文本也能立即同步。

---

## [0.4.1] - 2026-11-25

### Added
- **双端应用内自更新（Windows + macOS）**：内置免 API 限流版本检测（优先读取 GitHub `releases/latest` + `SHA256SUMS.txt`）、启动 8 秒后静默检查、侧边栏与托盘/菜单栏快捷入口、实时进度条与取消下载、强制 **SHA-256 完整性校验**、防 Zip-Slip 解压、Windows 服务模式自动刷新以及 macOS 签名校验与失败自动回滚替换。
- **每设备独立光标与滚轮手感配置**：支持按对端设备分别调节光标速度（`0.25×`–`3.00×`）、滚轮速度（`0.25×`–`3.00×`，带浮点残差累积防丢步）、上下/左右滚轮反转及一键恢复默认，热生效无需重连并持久化于 `peer-config.json`。
- **规范化开发流程**：建立 `dev` 日常集成分支，新增 `CHANGELOG.md`、更新 `CONTRIBUTING.md` 及 GitHub PR / Issue 模板。

### Fixed
- **过夜待机唤醒自动重连**：取消 `crossflow peer` 24 小时强制退出上限（启用 `--seconds 0` 常驻）；新增内核时钟跳变/网卡变动自愈、Windows `WM_POWERBROADCAST` 与 macOS `didWakeNotification` 唤醒重连、异常退出 2 秒自动拉起，以及 macOS 菜单栏启动即刻拉起内核。
- **自动静默升级最优信道**：网卡短暂抖动不再清除用户固定信道偏好；当连接临时回落至 Wi-Fi / ZeroTier 时，空闲期后台自动探测并无感热升级至有线直连（`有线直连 > 有线局域网 > Wi-Fi > ZeroTier`），并拒绝慢信道反向覆盖。

---

## [0.4.0] - 2026-11-23

### Added
- **全局屏幕编号（`#1`–`#9`）与毫秒级快捷键闪切（QuickJump）**：支持按编号直达任意屏幕及上一屏/下一屏循环切换（< 5 ms 即时响应），切屏保留本机游戏手柄直通。
- **全自由快捷键与鼠标侧键录制**：支持自定义前缀、普通键、`F1–F24`、`CapsLock` 以及 `Mouse4` / `Mouse5` / `MouseMid` 底层硬件录制。
- **Windows 可选系统服务模式（`CrossflowInputService`）**：设置页一键安装/更新/卸载 `LocalSystem` 服务，支持 UAC 安全桌面、管理员窗口与锁屏输入。
- **界面优化**：双端可拖拽缩放侧边栏分隔条、Windows 标题栏双击最大化/还原、macOS 标准缩放及全面重写的双语 README 与 GitHub 主页展示图。

### Fixed
- 统一 Windows `INPUT_ORIGIN_TAG`，修复 macOS 发往 Windows 的音量/媒体键及鼠标侧键误触发控制权回收的问题。
- macOS 增加 `kCGSessionEventTap` 辅助拦截 `NX_SYSDEFINED`，补齐 F7/F9（Rewind/Fast）媒体键映射。
- 焦点位于远端时正确拦截并转发 Windows 计算器、邮件、资源管理器、媒体停止、浏览器主页等消费级功能键。
- 将 `PrintScreen` / `ScrollLock` / `Pause` 映射至 macOS `F13–F15`，其余未映射合法 HID 键静默忽略，不再导致注入进程重启或光标弹回边界。
- 修复焦点在远端时松开再重按修饰键导致快捷键失效的问题。

---

## [0.3.3] - 2026-11-22

### Added
- N 设备全互联 Full Mesh P2P 架构、多设备布局同步、按设备单独指定网络信道与多 IP 手动节点管理。
- 自定义应用图标、4 态托盘/菜单栏图标及开机自启动（`--minimized`）。
- 独立 `Noise_NNpsk0` 加密辅助通道（`24801`）：剪贴板文本/图片共享、流式文件与文件夹直传、中英文输入法与 Caps Lock 双向同步、熄屏防断连与远程唤醒。
