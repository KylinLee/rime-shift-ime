# 指南：构建、安装、测试与诊断

适用对象：开发、安装、排障和日常维护。模块实现见 [系统总览](../overview.md) 与各模块文档。

## 1. 环境与依赖

- Windows x64 + Rust 1.85+（workspace `rust-version = "1.85"`）+ PowerShell；
- `pwsh scripts/fetch-deps.ps1` 下载 librime 1.18.0 MSVC x64 与 Rime preset 数据到 `third_party/`（`third_party/` 不入库）；
- GPUI 固定 `=0.2.2`，升级必须单独验证（见 [ui](../modules/ui.md)）；
- `assets/rime-data/` 是项目对 Rime schema/default 配置的覆盖，构建/安装时复制到运行时 `rime-data`。

## 2. 构建与测试命令

```powershell
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
pwsh scripts/test-replay.ps1
cargo check --release --workspace --all-targets
pwsh scripts/build.ps1
```

- `scripts/build.ps1`：执行 fmt/clippy/test/release build，并把 DLL、CLI、UI、learning、tsf-smoke、`rime.dll`、部署器、Rime 数据和 OpenCC 复制到 `dist/`；
- `scripts/test-replay.ps1`：构建 debug CLI，回放 `traces/input`、`traces/conversion`（`--intent`）并执行 `--eval traces/intent_eval --strict`；夹具说明见 [cli](../modules/cli.md)；
- 手动 UI smoke（不激活 TSF）：

```powershell
cargo run -p rime-shift-ime-ui -- --pipe \\.\pipe\rime-shift-ime-demo
cargo run -p rime-shift-ime-ui --example demo_client -- \\.\pipe\rime-shift-ime-demo
```

## 3. 安装与卸载（需要管理员）

```powershell
# 安装/注册（debug 开发安装，包含调试能力）
pwsh scripts/install.ps1

# 卸载/注销
pwsh scripts/uninstall.ps1
# 如需同时删除用户数据
pwsh scripts/uninstall.ps1 -RemoveUserData
```

- `install.ps1` 验证管理员权限后构建并复制到 `%ProgramFiles%\RimeShiftIME`，通过 `regsvr32` 注册 DLL，运行 `rime-shift-ime-cli --deploy` 完成 Rime 部署，并创建开始菜单快捷方式“Rime Shift IME > 自适应学习”；
- 更新 DLL/数据后必须完全退出并重开宿主应用（资源管理器/记事本/浏览器/终端等），否则旧进程仍持有旧 DLL；
- `build.ps1` 产出 release `dist` 包，不包含轨迹录制/回放/评估/调参；`install.ps1` 安装的是含调试能力的 debug 构建；
- TSF 不在宿主激活时部署；修改 `rime-data` 后需重新运行安装脚本或显式用 CLI 部署；
- `scripts/uninstall.ps1` 会停止 UI helper、注销 DLL、删除安装目录；`-RemoveUserData` 才会清理 `%LOCALAPPDATA%\rime-shift-ime`。

## 4. 路径与环境变量

| 内容 | 路径/变量 |
| --- | --- |
| 安装目录 | `%ProgramFiles%\RimeShiftIME` |
| 共享 Rime 数据 | DLL 同目录 `rime-data`；可用 `RIME_SHIFT_IME_SHARED_DATA` 覆盖 |
| 用户 Rime 数据 | `%LOCALAPPDATA%\rime-shift-ime`；CLI 可用 `--user-data` 覆盖 |
| 参数配置 | `%APPDATA%\rime-shift-ime\params.yaml`；`RIME_SHIFT_IME_CONFIG` 优先；当前启动/激活时读取一次 |
| 自适应模型 | `%LOCALAPPDATA%\rime-shift-ime\adaptive.yaml`；`RIME_SHIFT_IME_ADAPTIVE` 可覆盖；250ms mtime 轮询 |
| TSF 调试日志 | `%LOCALAPPDATA%\rime-shift-ime\tsf-debug.log`；需存在 `tsf-debug.enabled` |
| UI 助手日志 | `%LOCALAPPDATA%\rime-shift-ime\ui.log` |
| 学习页日志 | `%LOCALAPPDATA%\rime-shift-ime\learning.log`（仅计数/参数，无原始按键文本） |
| 轨迹录制 | 宿主环境变量 `RIME_SHIFT_IME_TRACE_PATH`（绝对路径；仅 debug） |
| UI helper 覆盖 | `RIME_SHIFT_IME_UI_EXE`、`RIME_SHIFT_IME_UI_PIPE` |
| CLI 默认用户数据 | `%LOCALAPPDATA%\rime-shift-ime\m1-cli` |

## 5. 输入法行为与调试入口

- `Win+Space` 选择 “Rime Shift IME”；独立按左 `Shift_L` 切换模式并按当前状态决定转换/定形；右 Shift 是普通修饰键；
- 英文模式普通输入直接透传宿主，输入法只通过 `ITfKeyTraceEventSink` 观察时序；
- 中文模式下空格为“上屏第一候选”，不是英文转中文硬边界；
- 轨迹录制/回放/标注/评估/调参流程见 [轨迹指南](trace-recording.md)；
- 调试日志字段（`pre selection`/`post selection`/`composition`/`final anchor`、`intent action=...`、`trigger gap=...`）用于定位候选锚点、选区/意图和宿主兼容问题。

## 6. 常见问题

| 现象 | 检查点 |
| --- | --- |
| 安装后行为未变化 | 完全退出并重开宿主；确认 `%ProgramFiles%\RimeShiftIME` 下 DLL/exe/数据已更新 |
| 激活时报 Rime 初始化失败 | 是否已运行 `--deploy`/安装脚本；`rime-data` 和 `rime.dll` 是否与 DLL 同目录；查看 `tsf-debug.log` |
| 有候选但窗口不显示 | `ui.log` 是否有连接/update/apply window；管道名是否匹配；UI helper 是否因提权宿主被禁用 |
| 候选窗回退到 Win32 | 查看 `tsf-debug.log` 的 `ui bridge disabled/connected`；管理员宿主按设计走 Win32 |
| 英文转中文只切模式 | 查看日志中 `intent action/reason`、`start_conversion` 结果；确认是否黑名单/大写/无选区/歧义/快速 Shift 硬门/宿主 `ShiftStart=0` 回退 |
| 网页候选窗位置偏移 | 检查 `tsf-debug.log` 的锚点日志（selection/composition/last/final）；参见 [tsf 候选锚点](../modules/tsf.md) |
| 学习页不记录样本 | 学习窗口是否在前台、`learning.log` 是否 ready、Caps Lock 是否关闭、是否处于 Recording |
| 控制台/终端无法转换 | 终端上下文可能走 `UnsupportedRange` 通用 Backspace 回退；查看日志和 [tsf 宿主兼容](../modules/tsf.md) |
| 修改参数后未生效 | `params.yaml` 当前启动/激活读取一次，重启宿主；`adaptive.yaml` 模型每 250ms 轮询但新会话首个样本会覆盖旧模型 |

## 7. 开发约定

- 保持 [系统总览](../overview.md) 第 5 节的安全不变量；改动选区/意图时同步更新 [intent-core](../modules/intent-core.md)、[tsf](../modules/tsf.md) 和固定夹具；
- 改动候选窗交互时同步检查 [ui](../modules/ui.md) 与 [tsf](../modules/tsf.md) 的 generation/线程约束；
- 调试能力保持 `cfg(debug_assertions)` 隔离；文档只记录当前状态，待办只写在 [next-steps](../next-steps.md)。
