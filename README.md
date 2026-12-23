# rime-shift-ime

基于 Rust、librime 和 TSF 的 Windows 输入法，**当前处于开发原型阶段**：核心输入、转换、候选窗和自适应校准链路已经可用，但交互细节、配置热重载、暗色主题和真机回归仍在持续迭代。未完成项见 [docs/next-steps.md](docs/next-steps.md)。

## 解决的问题

1. 英文模式下已经输入英文/拼音后才发现要打中文，只能删掉重打。
2. 自动转中文或误触左 Shift 时，英文词、歧义输入会被误转，导致已上屏文本被误删。
3. 中文输入和中英混输缺少完整的预编辑、编辑与候选窗交互：符号处理、候选选词、鼠标操作之间体验割裂。

## 解决方式

- 按左 Shift 时不只切换模式，还由词法规则选出末尾可转换的拼音选区并进入中文候选；完整合法拼音整段转换、英文前缀保留，避免删除重打。
- 转换前经过完整拼音切分、整段黑名单、大写/硬边界、选区歧义拒绝和快速 Shift 硬门；任一条件不满足或引擎失败时只切换模式，不修改文档。
- 中文模式用预编辑流处理字母、数字、符号和标点规则；转换使用交互式 composition，可继续编辑、选词或按 Esc 恢复原文；候选窗支持点击选词、滚轮翻页和 hover 清理，异常时回退 Win32 候选窗。

## 快速开始

```powershell
# 1. 下载 librime 与 Rime 数据（首次）
pwsh ./scripts/fetch-deps.ps1

# 2. 检查、测试并构建 release 包到 dist/
pwsh ./scripts/build.ps1

# 3. 安装/注册（需要管理员权限，debug 开发安装）
pwsh ./scripts/install.ps1
```

安装后使用 `Win+Space` 选择 **Rime Shift IME**。替换 DLL 或 Rime 数据后需完全退出并重开宿主应用。

## 文档

- [文档导航](docs/README.md)
- [系统总览](docs/overview.md)
- [模块文档](docs/modules/)
- [构建、安装与诊断](docs/guides/operations.md)
- [待办清单](docs/next-steps.md)
