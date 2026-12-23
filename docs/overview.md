# 系统总览：rime-shift-ime

## 1. 产品与范围

`rime-shift-ime` 是 Windows x64 的 TSF（Text Services Framework）输入法：

- 中文输入基于 librime 引擎（随包 `luna_pinyin_simp` schema）；
- 候选窗主路径为独立进程的 GPUI 助手 `rime-shift-ime-ui.exe`，不可用时回退到进程内 Win32 候选窗；
- 模式只有中文/英文两种；键盘只支持中文常用 QWERTY 布局，物理键到字符的映射使用固定表，不读取当前 HKL；
- 自适应学习页是独立 Win32 程序 `rime-shift-ime-learning.exe`；
- macOS 不在当前实现范围。

`Shift_L` 是“分段决策点”而不是单纯开关：按下并抬起时切换目标模式，并判断是否应对当前内容做转换；无法确认时绝不修改文档，只切换 `ascii_mode`。

## 2. 进程与线程模型

```text
宿主进程（记事本 / 浏览器 / 编辑器 / 终端等）
└── rime_shift_ime_tsf.dll
    ├── TSF 适配：TextService / KeySink / KeyTraceSink / CompositionSink / TextEditSink
    ├── 决策链：InputObserver → rime-core ↔ intent-core
    ├── EditSession：composition 更新、提交、转换启动、候选锚点探测
    ├── UiBridge：命名管道客户端 + message-only 窗口 + Win32 候选窗回退
    └── librime：进程级单例 Engine + 每 TextService 独立 Session

每用户会话
├── rime-shift-ime-ui.exe        GPUI 候选窗渲染与鼠标/滚轮事件回传
└── rime-shift-ime-learning.exe  显式学习会话的按键采集与模型文件生成
```

线程与进程约束：

- TSF 回调运行在宿主 UI 线程；按键热路径不阻塞在管道 I/O、进程启动或 GPUI 渲染上。
- UI 助手按会话共享，通过 `\\.\pipe\rime-shift-ime-ui-v2-<session-id>` 接收带版本的全量快照，并把选择/翻页/关闭事件回传。
- librime 在同一进程内只初始化一次，进程存活期间不 finalize；TSF 激活时不做部署/维护，部署由安装器或 CLI 完成。
- 提升权限的宿主不启动 GPUI 助手，直接使用 Win32 候选窗。
- UI 助手必须单例；失败或空闲退出，不留下空转进程。

## 3. 模块地图

| 模块 | 位置 | 职责 | 详细文档 |
| --- | --- | --- | --- |
| FFI 与引擎核心 | `crates/rime-ffi`、`crates/rime-core` | librime FFI、单例引擎/会话、键盘映射与符号、输入观察环、待决流、转换查询 | [rime-core.md](modules/rime-core.md) |
| 纯决策核心 | `crates/intent-core` | 拼音合法性、英文前缀词典、词法选区、意图与评分、时序特征、参数配置、自适应校准、轨迹 schema | [intent-core.md](modules/intent-core.md) |
| TSF 宿主接入 | `crates/tsf`、`crates/tsf-smoke` | TSF COM 服务、按键路由、composition/edit session、候选窗桥接、宿主兼容与退化 | [tsf.md](modules/tsf.md) |
| UI 协议与助手 | `crates/ui-protocol`、`crates/ime-ui` | 版本化管道协议、GPUI 候选窗、窗口定位、滚轮/hover/点击交互 | [ui.md](modules/ui.md) |
| 自适应学习页 | `crates/ime-learning` | 引导学习窗口、按键采集、模型训练入口 | [learning.md](modules/learning.md) |
| 命令行工具 | `crates/ime-cli` | 引擎自检、轨迹回放、评估、人工标注、离线调参 | [cli.md](modules/cli.md) |
| 运维与安装 | `scripts/`、`assets/` | 依赖下载、构建、安装/卸载、回归脚本与 Rime 覆盖配置 | [operations.md](guides/operations.md) |
| 回归与标注数据 | `traces/` | 回放与评估使用的固定轨迹夹具 | [cli.md](modules/cli.md)、[trace-recording.md](guides/trace-recording.md) |

## 4. 行为语义

### 4.1 英文 → 中文（已上屏英文转候选）

1. 从光标处向前，以空格/回车/Tab/换行为硬边界；只看硬边界内末尾的字母数字段。
2. 末尾是符号、段内含大写、整段字母部分命中黑名单（整段精确匹配，不做子串拦截）时，只切换模式。
3. 词法选区选择要送入 librime 的精确后缀：
   - 整段以小写字母开头且字母部分可完整切分为合法拼音时，整段选中（可含数字，音节间停顿不切短）；
   - 否则枚举合法后缀候选，丢弃“单字母元音 `a/e/o` 开头且前一个字符仍是字母”的候选，按前导纯数字、英文前缀词典（长度 ≥3 的最长后缀匹配）、时序边界命中、候选长度排序；
   - 多候选且没有任何边界证据时保守判为 `Ambiguous`，只切换模式。
4. 快速 Shift 硬门：`gap_ns < base_gap_ms` 时强制只切换模式，不删除字符；任何评分权重都不能覆盖。
5. 通过硬门后由评分阈值决定转换；默认 `valid_pinyin_weight=1.0`、`convert_threshold=1.0`，其余权重默认 0，即通过硬门就转换。
6. 转换采用交互式 TSF composition：先接管选区并显示拼音查询/候选，可继续编辑、选词；Esc 恢复原英文；上屏后保持中文模式。
7. 选区与文档尾部不一致、TSF 编辑会话失败、无候选或引擎错误时，不改文档，退化为仅切换中文模式。
8. 若宿主 TSF 上下文无法向后扩展选区（`ShiftStart` 返回 0），走通用 Backspace 回退：合成 Backspace 删除选区文本，再由透传按键的 `KeyTraceSink` 计数并在最后抬起后启动普通 composition；Esc 仍恢复原文。该判定只依赖 TSF 能力，不按宿主进程/窗口类分支。

### 4.2 中文 → 英文（中文预编辑流 → 英文）

1. 不做拼音合法性判断、不把拼音转成中文；预编辑流中的字母保持英文，标点按半角/全角/定形规则处理。
2. 中文模式下，字母/数字先在 Rime/待决流中显示；空格是上屏第一候选，不是硬边界。
3. 输入符号时：
   - 当前存在活动中文 composition（预编辑/候选会话）时，符号进入待决流，不提前上屏；
   - 没有活动 composition 时（包括首字符就是符号），符号按中文标点规则直接上屏，不建立 composition。
4. 待决流支持字母/数字/符号、左右/Home/End、Backspace、翻页和空格/回车提交；`Shift_L` 将整个待决流按 raw English + 标点定形提交并切回英文。

## 5. 核心不变量与安全约束

- **禁止修改 librime 内核**：只通过 `rime_api.h` 与自建 FFI 调用。
- **成功路径删除字符数严格等于送入引擎的选区长度**；选区前缀（英文/前导数字）保留在文档；数字是中性 payload，不参与拼音判定，可随选区整体送入引擎并原样保留。
- **英文模式硬边界**：空格/回车/Tab/换行绝不跨越；中文模式空格不是 E→C 硬边界。
- **黑名单是硬门**：整段字母部分精确匹配、大小写不敏感，先于拼音合法性/选区判定；不做子串拦截。
- **完整拼音门是硬门**：必须是 424 音节表的完整切分，不是前缀匹配；`v` 只作 `ü` 的拼写别名，单字母 `v` 不合法。
- **快速 Shift 硬门**：`base_gap_ms` 下限由学习/配置约束（默认 80ms，自适应模型 clamp 到 40–120ms）；调参搜索从 40ms 起，不能关闭硬门。
- **异常路径零丢字**：无选区、歧义、快速 Shift、引擎/TSF 失败都只切换模式，不修改文档。
- **UI 失败不阻塞按键**：GPUI → Win32 候选窗 → 无候选窗；按键线程不做管道 I/O 或进程启动。
- **配置与模型**：阈值/权重/黑名单/时序参数来自 YAML；`adaptive.yaml` 只保存数值和计数，不保存原始键文本；学习样本仅在学习页内存中。
- **调试能力隔离**：轨迹录制、回放、标注、评估、调参只在 debug 构建编译；release 包保留输入链路但不包含调试 CLI 功能。

## 6. 术语

- **已上屏文本**：已写入宿主文档的字符。
- **预编辑流 / composition**：输入法尚未写入文档、由 IME 持有并显示的字符序列。
- **英文转中文**：切换前英文模式，目标是撤回末尾合法选区并转换为中文候选。
- **中文转英文**：切换前中文模式，把预编辑流按英文和标点定形规则提交。
- **合法拼音**：字符串能完整切分为一个或多个合法拼音音节；数字/标点不参与判断。
- **拼音选区（region）**：英文转中文时最终送入引擎的精确后缀；选区左侧为前缀。
- **英文前缀词典**：仅用于选区边界消歧的常用英文词表（≥3 字母匹配）。
- **时序边界证据**：对 log(IGI) 做 BIC 聚类得到的可靠分裂位置，只作为选区候选排序证据，不裁剪完整拼音段。
- **IGI**：相邻两次击键间隔；`gap_ns` 是触发键按下与上一次按键的时间差。
- **ascii_mode**：librime 模式开关；`true` 英文，`false` 中文。
- **中性字符（payload）**：数字和标点；不参与拼音判定，最终必须原样保留。
- **事务 / undo unit**：一次 `Shift_L` 引起的转换与提交作为整体；undo 语义受宿主 composition 规则约束。

## 7. 配置、数据与当前限制

- 配置、日志、安装目录与调试入口见 [操作指南](guides/operations.md)。
- 参数默认值与校验见 [intent-core](modules/intent-core.md) 的配置章节。
- 当前尚未实现或待确认的项（确认浮层、暗色/皮肤、多宿主焦点 token、UI helper 懒启动、PendingStream 超时/外部变化、配置热重载、P99 测量、学习公式确认、真实轨迹验证等）统一记录在 [待办清单](next-steps.md)，不要在模块文档中扩散为历史说明。
- 候选顺序依赖本机 `%LOCALAPPDATA%\rime-shift-ime\luna_pinyin.userdb`，与普通 Rime 输入一致。
- 真实轨迹录制与调参是可选的正式验收手段；合成轨迹夹具用于固定决策层回归。
