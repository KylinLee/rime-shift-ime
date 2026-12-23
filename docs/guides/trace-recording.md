# 指南：轨迹录制、标注、评估与调参

用途：在真实宿主上录制英文→中文切换样本，人工标注、评估当前意图决策并可选离线调参。工具实现与评估口径见 [cli](../modules/cli.md)、[intent-core](../modules/intent-core.md)。此流程是可选的正式验证手段，不影响日常输入。

## 1. 前置条件

1. 安装 debug 构建（管理员）：

   ```powershell
   pwsh scripts/install.ps1
   ```

2. 关闭所有正在运行的记事本/VS Code/浏览器/终端窗口；录制器在输入法激活时创建文件，复用已有进程不会读取新环境变量。
3. 只有 debug 构建包含轨迹录制；release 包无录制代码。

## 2. 录制

每条轨迹对应一次宿主启动、一个场景。轨迹是 JSONL，录制器激活时用 `File::create` 创建文件并持续追加。

```powershell
# 1. 设置本次轨迹绝对路径；目录必须先存在
$env:RIME_SHIFT_IME_TRACE_PATH = 'C:\Users\Kylin\Project\ime\traces\real\raw\coding\session01.jsonl'

# 2. 从当前 shell 启动宿主，让子进程继承环境变量
notepad.exe

# 3. 按场景真实输入；结束时关闭宿主，等待落盘
```

注意事项：

- 使用新启动的宿主进程；VS Code 等若复用已有窗口，先退出再从该 shell 启动；
- 路径必须是绝对路径，目录不存在时不记录；同名文件会被覆盖，每次录制用新文件名；
- 一次录制只做一类场景；不要输入密码、密钥或隐私内容；
- 推荐目录：`traces/real/{raw,labeled}/{coding,mixed,fast}/sessionNN.jsonl`；`traces/real/` 已加入 `.gitignore`，不入库。

### 场景覆盖

- **coding**：英文标识符、关键字、括号/点号/下划线、Shift 大写/符号、偶尔 Shift 切中文写注释；包含 `void`/`map`/`and`/`axios`/`data`/`help`/`hello` 等黑名单或易误判词，以及 `printnihao`/`ni2026hao` 这类前缀混合输入；
- **mixed**：英文句子和中文句子交替；中文模式输入后用 Shift 切英文；包含数字、标点、空格硬边界；
- **fast**：快速输入 `nihao`/`daima`/`map` 后在 80ms 内点一下左 Shift（模拟误触）；同时混合正常速度下的真实转换，不要只造一种。

正式规模参考：三类各 ≥20 条轨迹；每条轨迹可包含多次 Shift 触发。

## 3. 人工标注

```powershell
cargo run -p ime-cli -- --annotate `
  traces/real/raw/coding/session01.jsonl `
  --out traces/real/labeled/coding/session01.jsonl
```

标注器逐条显示 `run`、`boundary`、`letters`、`gap`、`reliable`、`variance`，输入：

- `c`（convert）：希望刚输入的英文/拼音后缀变成中文；允许只转换末尾选区；
- `k`（keep_english）：只想切换模式或属于误触，文档一个字符都不应改；
- `s`（skip）：不是英文→中文决策，或无法判断；不要用 `s` 逃避困难样本；
- `q`：保存已答部分并退出；
- 回车保留已有标签。

标签是逐触发的，同一文件可同时有 `convert` 和 `keep_english`。`label` 记录由标注器单独追加，录制器不猜标签。

## 4. 评估与调参

```powershell
# 基线（只统计有标签的英文→中文触发）
cargo run -p ime-cli -- --eval traces/real/labeled

# 严格回归（存在 labeled mismatch 时非零退出）
cargo run -p ime-cli -- --eval traces/real/labeled --strict

# 可选调参
cargo run -p ime-cli -- --tune traces/real/labeled --out out/real
```

调参输出：

```text
out/real/params.yaml   # timing/scoring，不含 blacklist
out/real/report.md     # 基线与调参后的 Precision/Recall/误删率对比
```

指标定义：

- `FalseDeleteRate = 误删触发数 / 有标签的英文→中文触发数`（主口径）；
- `FalseDeleteCharRate = 误删字符数 / 总删除字符数`（辅口径）；
- 一个 `keep_english` 标签只要预测产生 ≥1 个删除字符即计误删触发；
- `Precision = true_conversions / predicted_conversions`，`Recall = true_conversions / convert_labels`。

调参器只搜索 `ScoringConfig` 的有限参数轴，带双重误删护栏（误删触发数和误删字符数都不得高于当前最优），固定 `TimingConfig`，不重跑时序聚类。报告若为 “No accepted step”，表示基线已满足护栏；此时应优先补黑名单/英文前缀词典/词法证据，而不是绕过护栏。

`params.yaml` 刻意不写黑名单：黑名单是安全数据，不要把一次调参结果整文件覆盖；只合并 `timing:` 与 `scoring:`。

## 5. 应用调参结果

临时验证（只影响从该 shell 启动的宿主）：

```powershell
$env:RIME_SHIFT_IME_CONFIG = 'C:\Users\Kylin\Project\ime\out\m4-real\params.yaml'
notepad.exe
```

持久验证：

```powershell
$configDir = Join-Path $env:APPDATA 'rime-shift-ime'
New-Item -ItemType Directory -Force $configDir | Out-Null
Copy-Item out\m4-real\params.yaml (Join-Path $configDir 'params.yaml')
```

TSF 在激活时读取 `params.yaml` 一次；修改后需重启宿主（热重载属于 [待办](../next-steps.md)）。已有自定义黑名单时只合并 `timing:` 与 `scoring:`。

## 6. 常见问题

- **没有轨迹文件**：确认 `RIME_SHIFT_IME_TRACE_PATH` 在宿主进程环境里、目录存在、安装的是 debug 构建；
- **轨迹里有中文模式触发**：属于中文→英文，评估器只统计 `ascii_mode=true` 的英文→中文触发，标注时用 `s` 跳过；
- **候选顺序与录制时不同**：评估器不启动 librime，不受候选顺序影响；完整回放依赖 shared/user data；
- **标注错了**：重新运行 `--annotate` 指向原轨迹和同一输出路径即可，标注器会过滤已有 `label` 后重写；
- **对比不同参数**：用 `--config FILE --eval ...`，不要改代码默认值。
