# 待办清单

> 仅保留未完成事项；完成一项就删除对应条目并同步对应模块文档。

## UI 候选窗

- [ ] **确认浮层**：`CandidateSnapshot.overlay` 已预留，TSF 当前发送 `None`；按需求确定触发规则后实现非阻塞提示（不改变空格/数字/Esc 语义），见 [ui](modules/ui.md)。
- [ ] **暗色 / 皮肤**：接入系统暗色检测、YAML `ui.theme` token、字体/颜色可配置；当前 TSF 固定 daylight 主题。
- [ ] **多宿主焦点 token**：一个 UI helper 多客户端当前是“最新 Show 获胜”；改为显式 focus/generation，避免后台宿主抢候选窗。
- [ ] **UI helper 懒启动**：当前 TSF 激活时启动/连接助手；改为首次真实候选时再启动（空闲 60 秒退出逻辑已具备）。
- [ ] **Esc / undo 真机回归**：确认普通 composition/pending 的 Esc 清空、转换 composition 的 Esc 恢复、一次 Ctrl+Z 回到转换前；Esc 是否改为“只隐藏候选窗”需产品确认。

## PendingStream、配置与性能

- [ ] **PendingStream 超时**：增加 `pending_ttl_ms`；到点按 raw English 保守提交并结束 composition。
- [ ] **PendingStream 外部变化**：鼠标点击、宿主 selection 变化、焦点丢失、composition 被宿主终止时清空 pending 并保守放行；composition 内部的左右/Home/End 仍按编辑查询处理。
- [ ] **配置热重载**：实现 `ConfigStore`（mtime 轮询、校验、原子替换、保留上一份有效配置、通知 UI Theme）与 `Params` 的 `ui`/`pending_ttl_ms` 字段；当前 `params.yaml` 仅在激活时读取一次。
- [ ] **P99 每键延迟测量**：增加按键延迟采样/报告，确认 P99 < 2ms。

## 自适应学习

- [ ] **校准公式确认**：`pinyin_gap_ms`、`min_log_variance`、`fallback_letters` 仍为启发式，需确认或替换，见 [learning](modules/learning.md)。
- [ ] **评分权重训练**：当前样本全为 Convert，无 KeepEnglish 负样本，`scoring_fitted=false`；决定是否增加“完整拼音但期望英文”的负样本序列并验证权重拟合。
- [ ] **新会话模型基线**：当前每次打开学习页从 `Params` 基线 + 本会话样本重算，首条样本覆盖已有 `adaptive.yaml`；决定是否需要跨会话累计或数值聚合。
- [ ] **可选：移除全局低级键盘钩子**：若要求不安装 `WH_KEYBOARD_LL`，改为由本进程 TSF bridge 回传触发快照（需评估安全边界）。

## 真实数据与评估

- [ ] **可选真实轨迹验证**：按 [轨迹指南](guides/trace-recording.md) 录制/标注真实轨迹并运行 `--eval ... --strict`；正式规模参考 coding / mixed / fast 各 ≥20 条。
- [ ] **误判样本修正**：用真实误删/误选样本补黑名单（整段精确硬门，不做子串拦截）、英文前缀词典/词法边界证据，并补回归轨迹。
- [ ] **按需离线调参**：仅在真实数据同时存在 Convert/KeepEnglish 负样本且需要时运行 `--tune`，复验 FalseDeleteRate/Recall 后再应用参数。

## 真机复验（安装后）

- [ ] 管理员运行 `pwsh scripts/install.ps1`，完全退出并重开学习页与宿主应用后复验：
  - 终端英文→中文（`ShiftStart=0` 的 Backspace 回退、Esc 恢复原文）；
  - 网页空输入框/英文转中文首帧候选位置、sticky/滚动重排后的候选位置；
  - 首字符符号直接上屏、有候选时输入符号不提前上屏；
  - 候选窗 B1 滚轮翻页、B2 部分选词后剩余候选、B3 鼠标离开 hover 清理。
