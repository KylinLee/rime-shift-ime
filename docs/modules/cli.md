# 模块：ime-cli

源码：`crates/ime-cli/src/*`

职责：无 UI 的引擎自检、Rime 部署、轨迹回放、人工标注、评估与离线调参工具。仅 debug 构建包含回放/标注/评估/调参；release 构建包含引擎自检、`--keys` 与 `--deploy`。配置加载与决策逻辑来自 [intent-core](intent-core.md)，回放状态机与 Rime 交互来自 [rime-core](rime-core.md)。

## 1. 命令行入口（`main.rs`）

```text
rime-shift-ime-cli [--shared-data DIR] [--user-data DIR] [--config FILE]
                   [--keys TEXT] [--deploy]
                   [--replay TRACE] [--intent] [--speed N]
                   [--eval PATH] [--strict]
                   [--annotate TRACE] [--out FILE]
                   [--tune PATH] [--out DIR] [--lambda N]
```

- 默认用 `dist/rime-data`（或 `assets/rime-data`/`third_party/rime-data`）作为共享数据目录，用户数据默认 `%LOCALAPPDATA%\rime-shift-ime\m1-cli`；
- `--keys TEXT` 将字符序列通过 `RimeProcessKey` 送入并打印 context/commit；
- `--deploy` 调用部署（`start_maintenance=true`）；安装器用它完成一次完整部署；
- 无参数时运行 self-test：中文 `nihao` 候选包含“你好”、空格提交、英文模式透传检查；
- `--config`/`RIME_SHIFT_IME_CONFIG` 指定 `Params` YAML；
- `--eval` 与 `--tune` 互斥；`--annotate` 需要 `--out` 且不能与其他模式共用；
- `--strict` 在评估存在 labeled mismatch 时返回非零。

## 2. 轨迹格式（schema）

调试录制器与 CLI 共用 JSONL，记录类型：

- `start { ascii_mode }`
- `key { t_ns, vk, scan, mods, ch, is_up, is_repeat, ascii_mode, windows_key }`
- `route { t_ns, stage, vk, ascii_mode, eaten, outcome, composing, commit, session_present, ctrl, alt, shift, windows_key }`
- `state { t_ns, preedit, candidates, highlighted, commit, ascii_mode, caret? }`
- `trigger { t_ns, gap_ns, letters, reliable, ascii_mode, run_text, timing_boundary, log_variance }`（反序列化时 `cluster_text` 映射到 `run_text`）
- `label { trigger_index, label }`（`convert | keep_english`）
- `expect { document?, preedit?, candidates?, ascii_mode? }`

轨迹录制器在 [tsf](tsf.md) 中实现，仅 debug 构建注册；运行环境变量与录制流程见 [轨迹指南](../guides/trace-recording.md)。真机轨迹依赖本机 `luna_pinyin.userdb` 候选顺序；固定夹具使用仓库内数据。

## 3. 回放（`replay.rs`）

`--replay TRACE [--intent] [--speed N]` 创建 librime Engine/Session，逐条读取轨迹并驱动 `ReplayState`：

- `start` 设置模式；`key` 构造 `RawKey` 并调用 observer（触发 Shift tap）或按键处理；
- 英文模式下按键透传并写入模拟文档；中文模式下维护普通 Rime composition、pending 和 conversion；
- 输入符号时与 TSF 同步：有活动 preedit/composition 才进入 pending，否则按中文标点直接写入文档；
- 转换态使用 `handle_conversion_key`（与 TSF 共用），数字/空格选择候选、部分选择更新剩余 composition、Esc 恢复原文、Enter 提交 raw；
- `--intent` 在英文模式 Shift tap 时执行 `plan_shift_conversion` 并启动 `ConversionQuery`；失败时退化为仅切换模式；
- `state`/`trigger`/`expect` 记录逐条断言文档、preedit、候选、提交文本、模式、触发快照；`--speed` 控制按键间隔重放速度（`0` 不 sleep）。

## 4. 人工标注（`annotate.rs`）

`--annotate TRACE --out FILE` 读取轨迹中的 `Trigger` 记录（跳过中文模式等非目标触发），在终端逐条展示 `run/boundary/gap/reliable/variance`，由用户输入 `c`（convert）、`k`（keep_english）、`s`（skip）、`q`（退出）；已存在的 label 在输出中过滤后重写；不调用 librime。

## 5. 评估（`eval.rs`）

`--eval PATH [--strict]` 读取目录下全部 JSONL，仅统计 `ascii_mode == true` 且有 `label` 的 Trigger；预测直接调用 `plan_shift_conversion(run_text, timing_boundary, features, config)`（`IntentFeatures.letter_gap_median_ms` 在评估样本中为 `None`）。

指标：

- `FalseDeleteRate`：`keep_english` 标签中预测产生删除字符的触发数 / evaluated triggers；
- `FalseDeleteCharRate`：误删字符数 / 总删除字符数；
- `Precision = true_conversions / predicted_conversions`；
- `Recall = true_conversions / convert_labels`；
- 输出 mismatch 明细，`--strict` 有 mismatch 返回失败。

评估器不启动 librime，候选顺序/用户词库不影响指标。

## 6. 离线调参（`tune.rs`）

`--tune PATH --out DIR [--lambda N]` 对 `ScoringConfig` 做确定性坐标下降：

- 搜索轴：`base_gap_ms`（候选从 40ms 起）、`pinyin_gap_ms`、`reliable_weight`、`log_variance_weight`、`typing_gap_weight`、`long_gap_weight`、`convert_threshold`；
- 目标 `F = Recall - λ * FalseDeleteRate`（默认 λ=20）；硬护栏：候选的误删触发数与误删字符数都不得高于当前最优；任何候选需通过 `ScoringConfig::validate`；
- 固定 `TimingConfig`，不重跑 `tail_cluster`；`typing_reference_ms`/`letter_gap_weight` 不在搜索轴；
- 输出 `DIR/params.yaml`（只含 `timing/scoring`，不含 `blacklist`）和 `DIR/report.md`；若基线已满足护栏，报告为“No accepted step”；
- 输出报告中的对比列包含关闭快速 Shift 门的基线、当前配置与调参后配置。

## 7. 回归夹具与脚本

- `traces/input/*.jsonl`：中文/英文输入、硬边界、标点、待决流与首字符符号直接上屏等基础行为；
- `traces/conversion/*.jsonl`：交互式转换 composition、选区前缀、数字、Esc/取消、光标编辑、部分选词；
- `traces/intent_eval/*.jsonl`：决策层带标签触发夹具，用于 eval/tune/annotate 回归；
- `scripts/test-replay.ps1`：构建 debug CLI，逐个回放 `traces/input`（无 `--intent`）和 `traces/conversion`（`--intent`），再执行 `--eval traces/intent_eval --strict`；
- `scripts/generate-intent-traces.ps1`：生成合成决策层夹具；
- `traces/real/` 为本地录制/标注数据（已 `.gitignore`），不在自动回归中；真机轨迹依赖本机 `luna_pinyin.userdb` 候选顺序，固定夹具使用仓库内数据。

## 8. 注意事项

- CLI 与 TSF 共用 `IntentFeatures`/`plan_shift_conversion`/`handle_conversion_key`/`PendingController`，修改行为需同时更新两侧测试。
- 评估只覆盖英文→中文决策层；中文→英文/标点/候选提交由回放夹具覆盖。
- 调试能力只能在 debug 构建使用；发布包不包含轨迹录制与标注/调参代码。
