# 模块：ime-learning（自适应学习页）

源码：`crates/ime-learning/src/main.rs`；模型与公式在 [intent-core::adaptive](intent-core.md)，运行时应用在 [tsf](tsf.md)。

职责：独立 Win32 学习窗口按引导序列采集用户按键时序，按 Shift 立即全量重训当前会话的内存样本，写出 `adaptive.yaml` 让 TSF 热加载；不保存原始按键文本。

## 1. 窗口与输入控件

- 普通 Win32 顶层窗口：说明文本、RichEdit 4.1 输入框、状态区、按钮（重试本组 / 下一条 / 完成）；每组输入后不自动跳组，需手动点“下一条”；
- 输入框使用 `RICHEDIT50W`（`Msftedit.dll` + `EM_SETEDITSTYLE(SES_USECTF=0x10000)`），让 TSF 看到真实文档和选区；`SetWindowSubclass` 监听 `WM_LBUTTONDOWN` 实现“点击输入框清空并重来”；
- 采集使用 `WH_KEYBOARD_LL` 低级钩子：TSF 原生 RichEdit 会在线程级 `WH_KEYBOARD` 之前消费 Shift，低级钩子在 TSF 之前看到全部按键；
- 严格记录条件：`GetForegroundWindow() == 学习窗口`、`Phase::Recording`、`ime_ready` 同时成立；其他应用按键只同步修饰键/按住状态，不写样本、不写日志、不落盘；
- 钩子回调内不做阻塞操作（不调用 `GetWindowText` 等），只加锁、记录和 `PostMessage`；`held_keys[256]` 自行判断重复键；
- 触发文本由记录的字母/数字虚拟键重建；Caps Lock 开启时拒绝样本并提示；Shift 触发时间戳在钩子收到 Shift down 时立即记录；
- 日志 `%LOCALAPPDATA%\rime-shift-ime\learning.log` 只记录样本数量、模型参数和错误。

## 2. 序列与重置时序

- 当前序列：`nihao`、`zaijian`、`jintiantianqi`、`womenshi`、`ni2026hao`、`printnihao`、`map`、`world`（`map`/`world` 只验证黑名单硬门，不参与评分权重学习）；
- `begin_sequence`（点击输入框/重试/下一条）：
  1. 清空输入框文本，焦点回到输入框；
  2. 若学习窗口在前台，合成 `Esc`，让 TSF 取消当前 composition/pending/conversion；
  3. 等待 3×80ms；
  4. 向本进程 bridge 发送 `LEARNING_RESET` + `LEARNING_MODE_ENGLISH`；
  5. 收到有效返回值后进入 `Recording`，状态区提示开始输入。

## 3. 与 TSF 的桥接

TSF 的 `RimeShiftImeUiBridge` message-only 窗口处理 `WM_LEARNING_COMMAND`（`WM_APP + 2`，`wParam`）：

```text
0  切 ascii_mode = true（英文）
1  切 ascii_mode = false（中文，预留）
2  强制重新读取 adaptive.yaml
3  清空 observer/Rime composition/待处理状态/候选窗
```

- 学习页按 `GetWindowThreadProcessId` 过滤，只向本进程的 bridge 发送模式/重置命令，避免改变其他应用输入模式；
- bridge 每 250ms 检查 `adaptive.yaml` 的 mtime，变化时重新加载并应用到本进程所有 TextService 共享状态中的 timing/scoring；无效模型保留上一份配置并记日志；
- 当前配置在主目录 `%LOCALAPPDATA%\rime-shift-ime\adaptive.yaml`，`RIME_SHIFT_IME_ADAPTIVE` 可覆盖。

## 4. 当前实际作用

每次左 Shift 完成一组后，学习页把本会话所有内存样本交给 `AdaptiveModel::fit` 并覆盖写 `adaptive.yaml`。当前样本全部是 Convert（`map`/`world` 不参与评分），没有 KeepEnglish 负样本，因此：

- **实际影响决策的主要参数是 `scoring.base_gap_ms`**（快速 Shift 硬门）：`clamp(trigger_gap_p05 - 20ms, 40ms, 120ms)`；默认参数 80ms 会被模型覆盖（例如 115ms）；
- 同时计算并保存 `pinyin_gap_ms`、`typing_reference_ms`、`min_log_variance`、`fallback_letters` 和 `convert_threshold`（`typing_reference_ms` 存在时下移 0.05）：
  - `pinyin_gap_ms`/`typing_reference_ms` 只在非零 `typing_gap_weight`/`long_gap_weight` 或固定 `letter_gap_weight` 项中起作用；默认权重为 0，故当前不否决转换；
  - `min_log_variance`/`fallback_letters` 只影响时序边界证据/特征，不再裁剪词法选区；
- `scoring_fitted` 为 `false`：线性评分权重（`typing_gap_weight`、`long_gap_weight`、`reliable_weight`、`log_variance_weight`、`convert_threshold` 的权重拟合部分）未拟合，保持 `params.yaml`/默认值；
- 黑名单、合法拼音完整切分、词法选区规则、快速 Shift 40ms 下限、`valid_pinyin_weight`、`letter_gap_weight=0.05` 固定值均不被学习修改；
- `validate` 拒绝 `letter_gap_weight != 0.05`、未知字段和非法数值范围；
- 学习页关闭后原始样本丢失；新会话从 `Params` 基线和本会话样本全量重算，首个新样本会覆盖已有 `adaptive.yaml`（跨会话累计尚未定义）。

公式与拟合明细见 [intent-core::adaptive](intent-core.md)；待确认项见 [待办清单](../next-steps.md)。

## 5. 使用与限制

- 从开始菜单打开“Rime Shift IME > 自适应学习”，选择 Rime Shift IME；`learning.log` 应出现就绪日志与 `richedit style=0x10000`；
- 输入序列后按左 Shift，观察候选与状态区累计数量；低于 `base_gap_ms` 时明确提示“只切换了模式，没有转换”；
- 高完整性宿主受 UIPI 限制，学习页无法向其发送模式命令（模型文件热加载仍会作用于这些进程）；
- 高级键盘钩子是全局钩子，但只有学习窗口前台且 Recording 时才保存样本；若未来要求完全不安装全局钩子，需要改由本进程 TSF bridge 回传触发快照（见 [待办](../next-steps.md)）。
