# 模块：rime-ffi 与 rime-core

源码：`crates/rime-ffi/src/lib.rs`、`crates/rime-core/src/*`

职责：隔离 librime C API，提供安全的引擎/会话封装、按键映射与符号表、输入观察环、中文待决流管理和交互式转换查询。决策规则在 [intent-core](intent-core.md)，宿主接入在 [tsf](tsf.md)。

## 1. rime-ffi

- 只包含 `rime_api.h` 对应 C 函数的声明、类型和 FFI 调用封装；
- `unsafe` 仅出现在 FFI 边界；其他 crate 不直接触碰 librime 句柄；
- 当前绑定使用的 librime API 包括初始化/会话、process key、context/commit 读取、候选选择/翻页/提交、option 设置、set_input、部署等；
- 不修改 librime 源码，不依赖其内部 C++ 结构。

## 2. Engine 与 Session（`engine.rs`）

- `Engine::initialize(EngineConfig)` 使用进程级单例：同一进程第一次调用执行 `RimeInitialize`，后续只共享同一个引擎；进程存活期间不调用 `RimeFinalize`。
- `EngineConfig.start_maintenance` 区分调用方：CLI 部署路径为 `true`，TSF 激活路径为 `false`。
- `Session` 持有独立的 librime session，不跨线程共享。主要接口：
  - `process_key(KeyEvent) -> KeyOutcome`
  - `context() -> ContextView`（preedit、caret、candidates、highlighted、page_no、is_last_page）
  - `take_commit() -> Option<String>`
  - `select_candidate(index)` / `select_candidate_on_current_page(index)`
  - `clear_composition()`、`commit_composition()`、`set_input(input)`
  - `set_ascii_mode(enabled)` / `is_ascii_mode()`
- `ContextView::caret_utf16()` 把字节 offset 安全转换为 UTF-16 编码单元数，供 TSF 光标定位。
- 引擎初始化失败、会话失效、context/commit 读取失败返回 `EngineError`；调用方在 [tsf](tsf.md) 中统一退化，不丢字。

## 3. 按键映射与固定符号表

### `keymap.rs`

- 固定 QWERTY 映射，不读取当前 HKL；
- 字母 A-Z 映射到小写 X11 keysym（`0x61..`），数字映射到数字 keysym，空格/回车/退格/Tab/Esc/方向/Home/End/Prior/Next/Delete 映射到对应 X11 keysym；
- 标点 VK（`0xBA..0xC0`、`0xDB..0xDE`）映射到 ASCII 标点 keysym；
- `is_shift_left` 使用 VK_SHIFT + 扫描码 `0x2A` 识别左 Shift；右 Shift 扫描码 `0x36`；
- 非 QWERTY 布局、AltGr、dead key 不在支持范围内。

### `symbols.rs`

- `symbol_pair`/`symbol_char` 给出物理标点键的未按/按下 Shift 半角字符；
- `chinese_symbol(half, previous)` 把中文模式标点映射为全角/中文形式（quote 根据前一个字符配对）；未映射符号原样保留；
- `flip_to_halfwidth` 把中文全角标点翻回半角，供中文→英文 raw 输出；
- TSF、pending 和 replay 共用这一张固定表，保证回放与真机一致。

## 4. 输入观察环与触发快照（`router.rs` + `intent-core::token_ring`）

- `RawKey { vk, scan_code, modifiers, t_ns, is_key_up, is_repeat, windows_key }` 是所有输入观察的统一事件。
- `classify_raw` 产出 `KeyClass::{Letter, Digit, Punct, Space, Enter, Tab, Backspace, CursorJump, Clear, ControlChord, ShiftLeft, ShiftRight, Modifier, Other}`。
- `InputObserver`：
  - 固定容量 32 的 token ring 记录可打印键和硬边界 token（Space/Enter/Tab 保留各自 kind，不折叠成一个 bool；是否硬边界由消费者按模式解释）；
  - 重复 observation（同 t_ns/vk/scan/up/repeat）去重，避免 KeyEventSink 与 KeyTraceSink 双路径重记；
  - Backspace 出栈；CursorJump/Clear/ControlChord 清空；焦点丢失、commit 边界也由宿主侧清空；
  - `ShiftTapTracker` 只在左 Shift 独立按下并抬起、且未作为修饰键使用时产出 `shift_tap`；
  - `take_trigger(TimingConfig)` 产出 `TriggerSnapshot`：`trigger_t_ns`（Shift 按下时刻）、`last_key_t_ns`、`gap_ns = trigger_t_ns - last_key_t_ns`、`tail`（时序统计特征）、`run_text`（硬边界后完整输入串，含数字）、`timing_boundary`（可靠 BIC 分裂在 `run_text` 中的字节偏移）；取快照后清空 ring。
- `gap_ns` 的语义是“Shift 按下 − 末次击键”，用于快速 Shift 硬门和时序特征。

## 5. 中文待决流（`pending.rs`）

- `PendingBuffer` 保存 token 序列与光标：`Letter(char)`、`Digit(char)`、`Symbol(String)`。
- `PendingController::begin(session)` 把 Rime 当前 preedit 中的字母/数字重建为待决 buffer。
- 操作：
  - `insert_letter` / `insert_digit` / `insert_symbol`（符号通过 `chinese_symbol` 按前文定形）；
  - `backspace`、`move_left/right/home/end`、`navigate`（交 Rime 处理候选导航）；
  - `materialize_chinese(session)`：按段把活动段高亮候选、其他段第一候选物化，符号原样保留，结束 composition 并清空候选；
  - `raw_english()`：字母数字原样、全角符号翻半角；
  - `view()` 返回 preedit/caret/candidates/highlighted，`caret_utf16()` 计算 UTF-16 光标。
- 限制：PendingStream 尚无超时和外部变化自动放行，见 [待办清单](../next-steps.md)。

## 6. 交互式转换查询（`conversion.rs` + `conversion_input.rs`）

### `ConversionQuery`

```rust
pub struct ConversionQuery {
    pub original: String,
    pub query: String,       // raw 查询串（用于编辑/Enter raw 提交）
    pub cursor: usize,       // query 的字节光标
    pub preedit: String,     // 当前显示 preedit（部分选词后可含已选中文 + 剩余拼音）
    pub caret_utf16: usize,  // preedit 的 UTF-16 光标
    pub candidates: Vec<String>,
    pub highlighted: usize,
    pub synthetic: bool,
}

pub enum ConversionSelection {
    Commit(String), // composition 完成，提交 text
    Updated,        // Rime 只消费了部分输入；保留 composition，已刷新 preedit/candidates
    Ignore,
}
```

- `begin`：清空 composition、切中文、`set_input(query)` 读取候选；无候选但有自动转换 preedit 时生成单条 synthetic 候选；空查询/无文本返回 `EngineError::ConversionProducedNoText`。
- 编辑操作（字母/退格/Delete/左右/Home/End）修改 `query`/`cursor` 后通过 `clear_composition + set_input + XK_LEFT 回退到光标` 重建候选（因为随包 librime 不导出 `RimeSetCaretPos`）。
- `select(session, index)` 对真实候选调用 `select_candidate_on_current_page`：
  - 有非空 commit 时清空 composition 并返回 `Commit(text)`；
  - commit 为空但 Rime context 仍有 preedit/candidates 时，保留 composition，刷新混合 preedit（如已选“你好”+剩余 `shi jie`）、UTF-16 光标和剩余候选，返回 `Updated`；
  - synthetic 候选直接清空 composition 并提交对应文本；越界返回 `Ignore`。
- `view()` 返回 UI/TSF 使用的 `ConversionView`（preedit、caret、candidates、highlighted）。

### `conversion_input.rs`

公共按键处理，供 TSF `key_sink` 和 CLI replay 共用：

| 按键类别 | 动作 |
| --- | --- |
| Letter | 插入查询并刷新；错误则 `Cancel` |
| Digit 1-9 | 选择当前页对应候选：`Commit` 提交、`Updated` 刷新、`Ignore` 忽略 |
| Space | 选择当前高亮：`Commit` / 刷新 / 无有效候选则取消 |
| Enter | 提交 raw query 并切英文 |
| Backspace | 删除光标前字符；查询清空则取消恢复原文 |
| Delete | 删除光标后字符；查询清空则取消恢复原文 |
| Left/Right/Home/End | 编辑查询光标并刷新候选 |
| Up/Down/Prior/Next/Tab | 候选导航/翻页 |
| Esc | 取消并恢复原英文 |
| Symbol | 选中当前高亮并提交，然后把符号放行给宿主；若仅部分更新则保持 composition |

## 7. 注意事项

- `RimeSetInput` 会处理标点，因此标点不直接送入引擎；E→C 只送选区精确文本，C→E 由 pending 控制符号。
- 选区内可含数字（如 `ni2026hao`），数字不参与合法性判定但随选区整体提交。
- 部分选词（`ConversionSelection::Updated`）后 `preedit` 可能与 raw `query` 不同：显示以 `preedit/caret_utf16` 为准；继续发送 raw 编辑键会按 `query` 重建查询。UI/TSF 必须使用 `view()` 而不是自行拼装。
- 修改转换键位时同步检查 [tsf](tsf.md) 的 `key_sink` 和 [cli](cli.md) 的 replay，两边共用 `handle_conversion_key`。
