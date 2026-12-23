# 模块：ui-protocol 与 ime-ui

源码：`crates/ui-protocol/src/lib.rs`、`crates/ime-ui/src/*`

职责：TSF 与候选窗进程之间的版本化管道协议，以及基于 GPUI 0.2.2 的独立候选窗进程 `rime-shift-ime-ui.exe`。宿主侧桥接和 Win32 fallback 在 [tsf](tsf.md)。

## 1. UI 协议（`ui-protocol`）

- Windows 命名管道，长度前缀（u32 LE）+ `bincode` 编码；单帧上限 `MAX_FRAME_BYTES = 1 MiB`；
- `PROTOCOL_VERSION = 2`，管道名包含版本：`\\.\pipe\rime-shift-ime-ui-v2-<session-id>`（`RIME_SHIFT_IME_UI_PIPE` 可覆盖）；
- TSF → UI 命令：

```rust
pub enum UiCommand {
    Hello { version: u16, client_id: u64 },
    Show(CandidateSnapshot),
    Update(CandidateSnapshot),
    Hide,
    Theme(UiTheme),
    Shutdown,
}
```

- UI → TSF 事件：

```rust
pub enum UiEvent {
    Ready { version: u16 },
    Select { generation: u64, index: usize },
    Page { generation: u64, delta: i32 },
    Dismiss { generation: u64 },
}
```

- `CandidateSnapshot`：`generation, preedit, caret(UTF-16), candidates, highlighted, page, total_pages, anchor_x, anchor_y, mode, theme, overlay`；`anchor_*` 是物理屏幕坐标的候选锚点（候选窗会加垂直间距/避让工作区）；`overlay` 为预留确认浮层字段（当前 TSF 发送 `None`）；
- `UiTheme { background, foreground, highlight, border }`（0x00RRGGBB），当前 TSF 固定 daylight；暗色/皮肤见 [待办](../next-steps.md)；
- `UiMode { chinese, full_width }` 保留给状态/皮肤，候选项不显示“中/全/半”徽标；
- 全量快照语义：UI 不维护增量状态，丢帧由后续快照覆盖；`generation` 单调递增，UI 回传事件带 generation，TSF 过期即丢弃；
- `page_count`/`can_page` 依据 `page` 与 `total_pages`（未知总页数时允许尝试下一页）。

## 2. 助手进程结构与生命周期（`main.rs`、`pipe.rs`、`elevation.rs`）

- 启动时设置 per-monitor-v2 DPI awareness；
- 提升权限进程拒绝运行；
- 使用 `Local\<pipe>-singleton` 命名互斥体保证每个管道名单例；已被占用则退出；
- 管道服务单线程 accept 循环，每客户端线程使用 `PeekNamedPipe` 轮询读取完整帧并转发事件；写入也在同一循环中完成——**同一双工管道端点禁止并发阻塞读写**（Windows 会在阻塞读挂起写入，导致候选窗永远收不到更新）；后续若改用异步 I/O，只能使用 overlapped I/O 或拆两条单向管道；
- 客户端注册/最新 Show 获胜逻辑在 `model.rs` 的 `UiModel`：`attach_client`/`detach_client`/`show`/`update`/`hide`/`snapshot`/`send_event`/`set_theme`；当前一个 helper 接多个宿主时，最新 `Show` 的客户端成为 active；多宿主焦点 token 尚未实现（见 [待办](../next-steps.md)）；
- 空闲 60 秒且无客户端时请求退出；
- 窗口创建：GPUI `WindowKind::PopUp`、`focus:false`、透明背景、不抢焦点；窗口创建前建立一个屏幕外 `WS_EX_TOPMOST` 隐藏 owner，并用 CBT `HCBT_CREATEWND` 钩子把 GPUI 窗口挂到该 owner；否则 GPUI 的 DirectComposition 窗口无法提升到 topmost；
- 窗口样式确保 `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`；显示/定位后再次 `SetWindowPos(HWND_TOPMOST)` 巩固 z 序；
- 日志：`%LOCALAPPDATA%\rime-shift-ime\ui.log`（`RIME_SHIFT_IME_UI_PIPE`/exe 环境变量见 [操作指南](../guides/operations.md)）。

## 3. 窗口几何（`model.rs`）

- 逻辑尺寸：`WINDOW_WIDTH = 360`、内边距 8、预编辑行 24、候选行 28、浮层 38、最小高度 40、最大高度 420；
- `window_height(snapshot)`：预编辑或候选非空时加预编辑行 + 候选行数 + 可选浮层，clamp 到 `[40, 420]`；
- `place_window(anchor_x, anchor_y, width, height, work_area)`：优先候选窗放在锚点下方（`WINDOW_GAP=6`），空间不够放上方，再 clamp 到显示器工作区；所有坐标物理像素，`width/height` 已按 `window_scale`（`GetDpiForWindow/96`）缩放；
- `monitor_work_area` 使用 `MonitorFromPoint(MONITOR_DEFAULTTONEAREST)` + `GetMonitorInfoW` 的 `rcWork`。

## 4. 候选窗渲染与交互（`view.rs`）

### 4.1 内容与字体

- 面板：预编辑行（`caret_marker` 用 `▏` 标出 UTF-16 光标；未激活时无候选/无预编辑则隐藏内容）、页码/翻页 `◀`/`▶` 控件（候选非空时显示当前页号，左右按钮按 `can_page` 启用）、候选行（序号+文本）、可选浮层文本；
- 字体 `Microsoft YaHei UI`，行高/裁剪与 model 常量一致；使用 `theme` 的 background/foreground/highlight/border。

### 4.2 滚轮翻页（B1）

- 不按手势第一帧或 delta 大小决定页数；使用 `WheelPager`（`model.rs`）：
  - `record(direction, now)`：记录最新方向（`1` 下一页，`-1` 上一页）；若距上次翻页 ≥ `WHEEL_PAGE_COOLDOWN = 150ms` 立即返回该方向；
  - 冷却期内返回 `None`，保留最新方向；`cooldown_remaining` 给出剩余时间；
  - 冷却到期由 `flush(now)` 按最新方向翻一页并更新时间；`clear_pending` 在新快照隐藏时清理；
- `CandidateView::request_wheel_page`：冷却期内的后续事件只更新待决方向并保证只挂一个按剩余冷却时间触发的后台定时任务；计时结束时 `flush`，使用当前 snapshot 的 generation 发 `UiEvent::Page`；立即翻页会取消未触发的定时器（serial 校验）；
- 鼠标滚轮与触摸板走同一路径，只使用滚动方向符号，不使用 delta 角度/格数决定页数；翻页事件回到 TSF 的 `ui_actions::page`。

### 4.3 hover（B3）

- `CandidateView` 维护显式 `hovered_candidate: Option<usize>`，不使用隐式 `.hover(...)` 样式；键盘 `highlighted` 与 hover 共用 `theme.highlight` 背景色；
- 每个候选行绑定 `on_hover`：进入设置对应 index，离开仅当仍是该 index 时清除；`cx.notify()` 触发重绘；
- 窗口级 `MouseExitEvent` 通过 `canvas` 在 paint 阶段注册监听，鼠标离开窗口清除 hover；
- 100ms 周期定时器检查指针是否仍在窗口矩形内（`GetCursorPos` vs `GetWindowRect`），丢失 mouse-out 事件时兜底清除；快照 generation 变化也清除 hover；
- 点击事件 `Select { generation, index }` 由 `view.select` 发出，`Page` 由 `view.page` 发出。

### 4.4 点击选词与翻页

- 行点击阻止焦点转移（窗口本身 `WS_EX_NOACTIVATE`），只发事件给 TSF；TSF `ui_actions` 在 TSF 线程校验 generation 后执行 Rime select 或 conversion/pending 逻辑；
- 点击后剩余候选的刷新由 [tsf 的 ui_actions](tsf.md) + [rime-core conversion](rime-core.md) 负责；UI 只负责显示新快照。

## 5. 验证与调试

- 手动 UI smoke（无需激活 TSF）：

```powershell
cargo run -p rime-shift-ime-ui -- --pipe \\.\pipe\rime-shift-ime-demo
cargo run -p rime-shift-ime-ui --example demo_client -- \\.\pipe\rime-shift-ime-demo
```

- UI 相关自动测试在 `model.rs`（窗口路由/几何/`WheelPager`）与 `view.rs`（caret marker）；真实鼠标滚动/hover/点击仍需真机验证（见 [待办](../next-steps.md)）。
- 配置/日志路径见 [操作指南](../guides/operations.md)。
