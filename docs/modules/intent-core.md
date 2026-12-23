# 模块：intent-core

源码：`crates/intent-core/src/*`

职责：不含 librime/Windows 依赖的纯逻辑核心——合法拼音表、英文前缀词典、词法选区、意图决策与评分、时序特征、配置加载校验、自适应模型拟合、调试轨迹 schema。调用方见 [tsf](tsf.md)、[cli](cli.md)、[learning](learning.md)。

## 1. 拼音合法性（`pinyin.rs`）

- 内置 424 个完整拼音音节表（`luna_pinyin.dict.yaml`）；
- `is_valid_pinyin(letters)` 使用动态规划判断整串能否**完整切分**为音节序列，不做前缀匹配；
- `letters_only(segment)` 提取 ASCII 小写字母，忽略数字/其他字符；
- `v` 只作为 `ü` 的拼写出现在 `lv`/`nv`/`lve`/`nve`/`lvan` 等音节中，单字母 `v` 不合法；
- 拼音合法性门只用于英文→中文；中文→英文不做合法性判断。

## 2. 英文前缀词典（`english_words.rs`）

- 内置常用英文词表（约 1 万词，含 `google-10000-english`、项目黑名单与常见开发词），排序后二分查找；
- `is_english_word(word)`：仅接受长度 ≥3 的已知英文词；
- `longest_english_suffix_len(text)`：先去掉末尾数字，再返回最长已知英文词后缀长度；
- 仅用于词法选区消歧，不作为黑名单、不做子串拦截。

## 3. 词法选区（`region.rs`）

```rust
pub fn select_conversion_region(
    run_text: &str,
    timing_boundary: Option<usize>,
    blacklist: &[String],
) -> RegionSelection;
```

输入是硬边界后的完整按键串 `run_text`，`timing_boundary` 是可靠时序分裂在 `run_text` 中的字节偏移（仅证据）。

### 3.1 拒绝条件

`RegionRejection::{EmptyInput, NonAscii, TrailingSymbol, Uppercase, Blacklisted, NoPinyin, Ambiguous}`：

- 空输入、非 ASCII、末尾不是字母数字（符号结尾）→ 拒绝；
- 只检查末尾字母数字段；段内含大写 ASCII 字母 → 拒绝；
- 段内字母部分与黑名单整段精确匹配（ASCII 大小写不敏感）→ 拒绝；不做子串拦截（`nihaodata` 不因 `data` 被拦）；
- 段内无字母 → 拒绝。

### 3.2 选中规则

1. **整段优先**：段以 ASCII 小写字母开头且 `letters_only(segment)` 是完整合法拼音 → 整段选中，包含中间数字，`evidence = WholeSegment`，不受音节间停顿影响。
2. **后缀候选**：否则枚举从段内某个小写字母到段尾的后缀，字母部分必须完整合法拼音；
   - 丢弃首音节是单字母元音 `a/e/o` 且前一个字符仍是字母的候选（避免吞掉英文词尾，如 `hello+nihao` 不选 `onihao`）。
3. **候选证据与排序**：
   - `LeadingDigits`：前缀不含小写字母（如前导数字 `2016|nihao`）；
   - `EnglishPrefix(len)`：候选前缀（去尾部数字后）的最长英文词后缀长度（≥3）；
   - `TimingBoundary`：`timing_boundary` 正好位于候选起点；
   - 排序键 `(leading_prefix, english_len, timing_match, candidate_len)` 取最大。
4. 多候选且所有证据均为空 → `Rejected(Ambiguous)`（保守只切换模式）；只有一个候选 → `OnlyCandidate`。

`RegionChoice` 保存 `segment_offset`、`prefix_len`、`input`（精确送入引擎的后缀）、`letters`、`evidence`；`segment_offset + prefix_len` 即选区在 `run_text` 中的起点。

## 4. 意图决策（`intent.rs`）

```rust
pub fn plan_shift_conversion(
    run_text: &str,
    timing_boundary: Option<usize>,
    features: &IntentFeatures,
    config: &IntentConfig,
) -> IntentDecision;
```

- `IntentConfig { blacklist, scoring }`，默认黑名单 `DEFAULT_BLACKLIST`（代码关键字/常见英文词，整段精确匹配）；
- 流程：词法选区 → 有选区才构造 `ConversionTarget { source_offset, source }` → 快速 Shift 硬门（`FastShift` → `SwitchOnly`）→ 线性评分阈值（`BelowThreshold` → `SwitchOnly`）→ `Convert`；
- `IntentDecision { action, target, region, reason, confidence }`，`reason` 为 `DecisionReason`（`Convert`、`EmptyInput`、`NonAscii`、`TrailingSymbol`、`Uppercase`、`Blacklisted`、`NoPinyin`、`AmbiguousRegion`、`FastShift`、`BelowThreshold`）；
- 无选区/歧义/快速 Shift/阈值不过都 `SwitchOnly` 且 `target = None`；`Convert` 时 `target.source_offset = segment_offset + prefix_len`、`target.source = region.input`。

## 5. 时序特征与边界证据（`timing.rs`、`token_ring.rs`、`clock.rs`）

- `token_ring.rs`：固定容量 32 的 keystroke ring，token 保留 Letter/Digit/Punct/Space/Enter/Tab 及 hard_break 标记；
- `timing.rs`：
  - `TimingConfig { min_letter_samples, min_log_variance, fallback_letters, min_segment_letters }`；
  - `breakpoints(log_delta, config)`：二分割 BIC，断点样本是两簇之间过渡，不参与左右 SSE；
  - `tail_cluster(tail, config)`：计算尾簇统计 `TailCluster { start_token, end_token, letters, reliable, split_igi, log_variance, median_igi_ns }`；样本不足/方差不足时不可信并退化到 `fallback_letters` 窗口；
  - 数字/标点不制造聚类断点；
  - `TriggerSnapshot { trigger_t_ns, last_key_t_ns, gap_ns, tail, run_text, timing_boundary }`；`timing_boundary` 只在可靠分裂存在时给出；
  - `trigger_gap`、`keystroke_variance`、`normalized_rhythm_vector` 等纯函数；
- 注意：时序聚类不再决定转换选区，只提供 `timing_boundary` 边界证据和意图特征。

## 6. 评分与硬门（`scoring.rs`）

```rust
pub struct ScoringConfig {
    pub base_gap_ms: u64,          // 默认 80；快速 Shift 硬门，必须 >=1
    pub pinyin_gap_ms: u64,        // 默认 600；gap 分档上界
    pub valid_pinyin_weight: f64,  // 默认 1.0
    pub reliable_weight: f64,      // 默认 0
    pub log_variance_weight: f64,  // 默认 0
    pub typing_gap_weight: f64,    // 默认 0
    pub long_gap_weight: f64,      // 默认 0
    pub convert_threshold: f64,    // 默认 1.0
    pub typing_reference_ms: f64,  // 默认 0；用户节奏参考值
    pub letter_gap_weight: f64,    // 默认 0.05；自适应模型固定值
}
```

- `is_fast_gap(gap_ns)`：`gap_ns < base_gap_ms * 1e6`；
- `score(features)`：`valid_pinyin_weight` 为基础；`reliable` 加 `reliable_weight`；`log_variance * log_variance_weight`；gap 在 `[base_gap_ms, pinyin_gap_ms]` 加 `typing_gap_weight`，超过 `pinyin_gap_ms` 加 `long_gap_weight`；`typing_reference_ms > 0` 时有 `letter_gap_median_ms` 则加 `letter_gap_weight * clamp(ln(median/reference), -1, 1)`；
- `allows_conversion(features)`：非快速 gap 且 `score >= convert_threshold`；
- `validate` 拒绝 `base_gap_ms == 0`、`base_gap_ms > pinyin_gap_ms`、非有限数、负参考值/负 letter 权重等；
- 默认配置等价于“通过完整拼音/词法选区与快速 Shift 硬门后即转换”；自适应模型在没有 KeepEnglish 负样本时保持这些权重不变。

## 7. 配置（`config.rs`）

- `Params { timing, scoring, blacklist }`；YAML 字段未知拒绝（`deny_unknown_fields`），缺省用默认；
- 加载优先级：显式 `RIME_SHIFT_IME_CONFIG` → `%APPDATA%\rime-shift-ime\params.yaml` → 内置默认值；
- 显式路径缺失/解析失败/校验失败返回错误；默认文件不存在不算错误；
- `to_tunable_yaml` 只输出 `timing`/`scoring`，不把黑名单固化到调参结果；
- 当前只在加载时读取一次；热重载见 [待办清单](../next-steps.md) 和 [operations](../guides/operations.md)。

## 8. 自适应模型（`adaptive.rs`）

- 数据模型 `AdaptiveModel { version=1, timing, scoring, trained_samples, scoring_samples, scoring_fitted }`；
- `LearningSample` 只含意图标签、`timing_eligible/scoring_eligible` 和时序特征（不保存原始键文本）；
- `AdaptiveModel::fit(samples, base)`：
  - 时序校准（`timing_eligible` 样本）：`base_gap_ms = clamp(p05(trigger_gap)-20, 40, 120)`、`pinyin_gap_ms = clamp(p95*1.2+50, base+100, 1200)`、`typing_reference_ms = clamp(median(letter_gaps), 20, 500)`、`min_log_variance = clamp(p75(log_variance), 0.005, 0.2)`、`fallback_letters = clamp(round(p95(letter_count)), 8, 24)`；
  - 存在 letter gap 时把 `convert_threshold` 下移 0.05（对应固定 `letter_gap_weight=0.05` 的最大负向幅度）；
  - 评分权重只在同时存在 Convert 与 KeepEnglish 的 `scoring_eligible` 样本时坐标更新（`typing_gap_weight`、`long_gap_weight`、`reliable_weight`、`log_variance_weight`、`convert_threshold`），否则 `scoring_fitted=false` 保持默认权重；
- `validate` 强制 `letter_gap_weight == 0.05` 和数值合法性；
- 文件路径：`%LOCALAPPDATA%\rime-shift-ime\adaptive.yaml`，`RIME_SHIFT_IME_ADAPTIVE` 可覆盖；写入采用临时文件 + rename；损坏/校验失败时调用方忽略并回退 `params`；
- 不学习黑名单、`valid_pinyin_weight`、完整拼音/词法选区规则，`base_gap_ms` 永不低于 40ms；
- 学习页交互与当前作用见 [learning](learning.md)。

## 9. 调试轨迹（`trace.rs`，仅 debug 构建）

JSONL 记录类型：`start / key / route / state / trigger / label / expect`。

- `Trigger` 字段：`t_ns, gap_ns, letters, reliable, ascii_mode, run_text, timing_boundary, log_variance`；`run_text` 反序列化时兼容别名 `cluster_text`；
- `Label { trigger_index, label: convert | keep_english }` 由人工标注写入；
- `route` 记录 `stage/vk/ascii_mode/eaten/outcome/composing/commit/session_present/ctrl/alt/shift/windows_key`；
- 轨迹只在 debug 构建编译；录制/回放/评估细节见 [cli](cli.md) 与 [轨迹指南](../guides/trace-recording.md)。
