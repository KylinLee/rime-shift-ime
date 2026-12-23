# 模块：tsf

源码：`crates/tsf/src/*`、`crates/tsf-smoke/src/main.rs`

职责：TSF COM 文本服务，把宿主按键接入 [rime-core](rime-core.md) 与 [intent-core](intent-core.md)，维护 composition/编辑会话/候选窗桥接，并在失败时安全退化。整体进程模型见 [系统总览](../overview.md)。

## 1. 组成与入口

| 文件 | 职责 |
| --- | --- |
| `lib.rs` | DLL 导出（`DllGetClassObject` 等）、CLSID/profile 常量、模块路径/实例 |
| `registration.rs` | COM CLSID 注册、TIP profile/分类注册与卸载 |
| `text_service.rs` | `ITfTextInputProcessorEx` 激活/停用，Advise KeySink、KeyTraceSink、TextEditSink |
| `state.rs` | `ServiceState`、`CompositionUpdate`、`SharedState`、转换/学习/锚点共享状态、时间源 |
| `key_sink.rs` | `ITfKeyEventSink`：Shift 分流、转换/待决/普通中文输入路由、退化 |
| `key_trace_sink.rs` | `ITfKeyTraceEventSink`：观测透传按键；计数 Backspace 回退 |
| `key_support.rs` | 修饰键/扫描码/时间读取；生成合成 Backspace（`SendInput`）和扫描码 |
| `pending_input.rs` | 中文待决流的按键动作适配（委托 `rime_core::PendingController`） |
| `edit_session.rs` | composition 创建/更新/提交/结束、转换启动、候选锚点探测 |
| `ui_bridge.rs` | `UiBridge` 命名管道客户端、`CandidateUi`（GPUI 优先/Win32 回退）、消息窗口、状态轮询 |
| `ui_actions.rs` | UI 回传 `Select/Page/Dismiss` 在 TSF 线程执行 |
| `candidate_window.rs` | 进程内 Win32 候选窗 fallback |
| `text_edit_sink.rs` | undo 后光标修正（`UndoWatch`） |
| `composition_sink.rs` |宿主终止 composition 时清理共享状态 |
| `debug_log.rs` / `trace_recorder.rs` | 调试日志与 debug-only JSONL 轨迹录制 |

`tsf-smoke` 是 DLL/COM 工厂冒烟测试程序。

## 2. ServiceState 生命周期

- 每个激活的 TextService 持有一份 `SharedState = Arc<Mutex<ServiceState>>` 与一份独立 Rime Session；librime Engine 是进程级单例（见 [rime-core](rime-core.md)）。
- 激活时读取 `params.yaml` 与 `adaptive.yaml`（若校验通过则覆盖 timing/scoring），然后创建会话。
- `initialize_engine` 以 `start_maintenance=false` 初始化 librime，不执行部署；失败时 `ActivateEx` 返回错误，由宿主使用其他输入法。
- 停用/焦点丢失时释放 composition、conversion、pending、backspace 回退、候选锚点与 undo watch，隐藏候选窗并注销 sink。
- `OnSetFocus(false)` 清理焦点相关编辑状态；焦点回到宿主后重新按 TSF 事件建立。

## 3. 按键路由

### 3.1 左侧 Shift 识别

- 左 Shift：VK_SHIFT + 扫描码 `0x2A`；右 Shift 始终作为普通修饰键。
- `InputObserver::observe` 跟踪左 Shift 从按下到抬起的独立 tap；在按下期间出现其他键（如 Shift+方向键、Shift+字母、Ctrl+Shift+P）则视为修饰组合，不触发切换。
- 左 Shift 的 down 被 KeySink 吃掉；up 时若 `shift_tap_pending` 为真则执行切换/转换决策。按下时间作为 `TriggerSnapshot.trigger_t_ns`，用于计算 `gap_ns`。
- 英文模式下按键通过 `ITfKeyTraceEventSink` 被动观测，不吞普通输入；中文模式普通按键由 KeySink 处理并通过同一 observer 记录。

### 3.2 英文 → 中文（`handle_shift_english_to_chinese`）

1. 取 `TriggerSnapshot.run_text`、`timing_boundary`、`IntentFeatures`，调用 `plan_shift_conversion` 得到 `IntentDecision`。
2. 只有存在 `target`、没有现存 composition、session/context 可用时才启动转换：
   - 用 `ConversionQuery::begin(session, source, source)` 读取候选；失败则清理并仅切中文模式；
   - 切换 `ascii_mode=false`；
   - 通过 `request_conversion_start` 在宿主文档上校验后缀并启动 TSF composition 接管选区。
3. `ConversionStartOutcome`：
   - `Started`：请求候选更新，后续按键交给 `handle_conversion_key`；
   - `Mismatch` / `Failed`：清空转换状态与 Rime composition，仅切换中文模式（文档不改）；
   - `UnsupportedRange`（TSF 上下文 `ShiftStart` 返回 0，无法读取光标前文本）：进入通用 Backspace 回退（见第 5 节）。
4. 转换 composition 中的按键由 `rime_core::conversion_input::handle_conversion_key` 统一决定：字母编辑、数字/空格选词、Enter raw 提交切英文、Esc 恢复原英文切英文、左右/Home/End/Delete 编辑查询、上下/翻页/Tab 导航、符号提交后放行。
5. 部分选词：`ConversionQuery::select` 返回 `Updated` 时保留 composition，并把混合 preedit（已选中文 + 剩余拼音）与剩余候选写回 TSF composition。

### 3.3 中文 → 英文（`handle_shift_chinese_to_english`）

- 有 pending 时取 `PendingController::raw_english()`；
- 否则取 Rime context preedit 去空白作为 raw 输出（若有）；
- 切 `ascii_mode=true`，清空 Rime composition/observer/pending，提交 raw 文本（或清除残留 composition），切英文模式；
- 无内容时仅切换模式；`Shift_L` 不等待确认浮层。

### 3.4 中文模式普通输入与待决流

- 无活动 composition 时输入普通字母/数字：交 Rime `process_key`；读取 commit/preedit/candidates 并通过 `CompositionUpdate` 更新 TSF composition 与候选窗。
- 符号处理（`KeyClass::Punct`）：
  - 当前有活动 TSF composition（`state.composition.is_some()`，对应中文候选/预编辑会话）→ `pending_input::enter_pending` 把当前 preedit 字母和符号放入待决流，符号不提前上屏；同一 composition 继续存在；
  - 无活动 composition（包括首字符就是符号）→ 不建立 pending，`chinese_symbol(half, None)` 按中文标点规则直接提交到文档；`+` 等 never-flip 字符原样提交。
- 待决流内按键由 `pending_input::handle_pending_key` 处理：字母/数字/符号入 buffer，空格上屏中文候选，回车提交原始中文串，Backspace 删除，左右/Home/End 移动光标，上下/翻页/Tab 导航；`Esc` 取消并清空；Ctrl/Alt/Win 组合放行。
- 光标跳转/焦点丢失/宿主终止 composition 时清理 pending/conversion/候选窗。PendingStream 超时与外部变化放行尚未实现（见 [待办清单](../next-steps.md)）。

## 4. 编辑会话与候选锚点（`edit_session.rs`）

`CompositionEditSession` 在 `ITfEditSession` 中按 `CompositionUpdate` 执行：

- `commit`：把 commit 文本写入当前 composition range（或 selection 插入），结束 composition，清空并隐藏候选窗；
- `preedit`：确保 composition 存在，设置 range 文本与光标（UTF-16 offset），有候选时由后续锚点会话更新候选窗；候选为空则隐藏候选窗；
- `clear`：清空 composition 文本并结束。

转换启动 `ConversionStartEditSession`：

- 取得当前 selection range，校验尾部文本等于 `source`：`ShiftStart(-source_len)` 必须精确匹配；读取文本再核对；
- `ShiftStart` 返回 0 时报告 `UnsupportedRange`（不修改文档）；`ShiftStart` 错误报告 `Failed`；文本不匹配报告 `Mismatch`；
- 成功后 `StartComposition` 接管选区，写入 source，selection 移到 composition 末尾，记录 `state.composition` 与初始候选锚点。

候选锚点：

- `start_conversion` 在修改文档前用选区 `GetTextExt` 捕获并保存初始锚点；
- `request_update` 对非空候选先运行同步只读 `CandidateAnchorProbeEditSession`（记录当前选区锚点），再更新 composition，最后异步运行 `CandidateAnchorEditSession` 更新候选窗；
- 锚点选择优先级：更新后新选区锚点 → 更新前有效锚点 → composition range 锚点 → 系统 caret/window 兜底；窗口左上角兜底不覆盖已有有效锚点；锚点需在宿主前景窗口矩形内；
- 这样可避免 `StartComposition` 后首次选区探测暂时为空，以及网页宿主 sticky/滚动重排后 composition range 矩形滞后导致的候选窗偏移。

## 5. 宿主能力兼容与退路

### 5.1 `UnsupportedRange` 的通用 Backspace 回退

- 仅当 TSF 上下文 `ITfRange::ShiftStart` 返回 `shifted == 0`（上下文支持 composition 但不提供光标前文本）时触发；不做宿主进程名/窗口类判断。
- `handle_shift_english_to_chinese` 将 `ConversionQuery` 放入 `state.backspace_fallback`；清空锚点/候选窗；按 `source.encode_utf16().count()` 发送合成 Backspace down/up 对（`SendInput`，扫描码通过 `MapVirtualKeyW` 取得）。
- 回退期间 `KeySink` 放行 Backspace、吞掉其他键；`KeyTraceSink` 忽略观察并经 `OnKeyTraceUp` 递减计数；计数归零后 `finalize_backspace_fallback` 把 `ConversionQuery` 转回 `state.conversion`，以普通 composition 在光标处写入 query。
- Esc 取消时仍通过 `CompositionUpdate::commit(original)` 把原英文写回文档；`SendInput` 被拒绝时清理状态并退化为仅切中文模式。
- 该路径不依赖 `RIME_SHIFT_IME_*` 或应用特定配置。

### 5.2 其他失败

- 引擎无候选/初始化失败/编辑会话失败：结束 composition、清空状态、不丢字；
- 宿主终止 composition（`CompositionSink::OnCompositionTerminated`）：若终止的是当前 composition 则清理 composition/conversion/fallback/pending/候选窗/observer；
- `text_edit_sink.rs`：提交后 arm `UndoWatch { original }`；宿主 undo 触发 `OnEndEdit` 时检测恢复的原文并把 selection 修正到原文末尾（`ni|hao` → `nihao|`），其他宿主 undo 分组能力可能不同。

## 6. 候选窗桥接与 UI 交互（`ui_bridge.rs`、`ui_actions.rs`）

- `CandidateUi` 优先使用独立 GPUI 助手（命名管道）；管道不可用/断线/未启动时使用进程内 `CandidateWindow`（Win32）。
- `UiBridge`：
  - 管道名 `\\.\pipe\rime-shift-ime-ui-v2-<session-id>`，可由 `RIME_SHIFT_IME_UI_PIPE` 覆盖；helper 路径可由 `RIME_SHIFT_IME_UI_EXE` 覆盖；
  - 使用单线程 `PeekNamedPipe` 轮询 + 长度前缀帧；**禁止在同一双工端点同时阻塞读/写**；
  - TSF 侧有界命令队列，队列满时丢弃中间快照（最新快照覆盖），不阻塞按键线程；
  - 连接前清空命令队列，连接后发送 `Hello`/等待 `Ready`；断开后回到 Win32 候选窗；
  - TSF 激活时启动连接线程按需连接/启动助手，失败按退避重试；高完整性宿主禁用助手直接使用 Win32；
  - message-only 窗口处理 UI 事件、250ms 轮询 `adaptive.yaml`、学习命令（见 [learning](learning.md)）。
- `ui_actions.rs`：
  - `Select`：先检查 `generation == state.ui_generation`，过期丢弃；
    - conversion：`ConversionQuery::select` 的 `Commit/Updated/Ignore` 分别提交并 arm undo watch / 更新 composition / 忽略；
    - pending：`PendingController::select` 物化整个待决流并提交；
    - 普通 Rime composition：`select_candidate_on_current_page` 后 `take_commit`；有 commit 则提交并结束 composition；无 commit 但仍有 preedit/candidates 时保留 composition 并更新剩余 preedit/候选；全空则清理；
  - `Page`：conversion/pending 走各自 `navigate`；普通 composition 交 Rime `process_key` 翻页并刷新 view；
  - `Dismiss`：隐藏候选窗。
- `ui_generation` 与 `CandidateSnapshot.generation` 用于拒绝过期 UI 事件；选择/翻页/提交都通过 `request_update` 在 TSF 线程执行。

## 7. 调试与日志

- `debug_log.rs`：仅当 `%LOCALAPPDATA%\rime-shift-ime\tsf-debug.enabled` 存在时写 `tsf-debug.log`；超过大小上限会重建文件；
- `trace_recorder.rs`（仅 debug 构建）：当 `RIME_SHIFT_IME_TRACE_PATH` 设置时在激活时创建并写入 JSONL 轨迹，记录按键/路由/状态/触发；
- `registration.rs` 注册 TIP 到系统，`scripts/install.ps1` 负责复制文件与调用 `regsvr32`；释放/更新数据由安装器或 CLI 的 `--deploy` 执行。
