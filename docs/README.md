# 文档导航

本仓库文档按 **系统总览 → 模块实现 → 操作/专项指南** 组织，只描述当前实现、约束和注意事项。维护文档时不要记录开发阶段、日期或“以前如何实现、后来改成什么”；行为变化直接更新对应模块文档，并保持交叉引用有效。

## 阅读顺序

1. [系统总览](overview.md)：产品范围、进程/线程模型、模块地图、核心不变量与术语
2. 按需要阅读模块文档：
   - [rime-ffi / rime-core](modules/rime-core.md)
   - [intent-core](modules/intent-core.md)
   - [tsf](modules/tsf.md)
   - [ui-protocol / ime-ui](modules/ui.md)
   - [ime-learning](modules/learning.md)
   - [ime-cli](modules/cli.md)
3. 操作与专项指南：
   - [构建、安装、测试与诊断](guides/operations.md)
   - [轨迹录制、标注、评估与调参](guides/trace-recording.md)
4. [待办清单](next-steps.md)：只保留未完成事项

## 按任务查找

| 任务 | 入口 |
| --- | --- |
| 修改英文转中文选区或意图判定 | [intent-core](modules/intent-core.md) → [tsf](modules/tsf.md) |
| 修改按键路由、composition、候选锚点、宿主兼容 | [tsf](modules/tsf.md) |
| 修改 librime 会话、输入法映射、待决流或转换查询 | [rime-core](modules/rime-core.md) |
| 修改候选窗渲染、管道协议、点击/滚轮/hover | [ui](modules/ui.md) + [rime-core::conversion](modules/rime-core.md) + [tsf::ui_actions](modules/tsf.md) |
| 修改自适应学习或运行时校准 | [learning](modules/learning.md) + [intent-core::adaptive](modules/intent-core.md) |
| 修改回放、评估、标注或调参 | [cli](modules/cli.md) + [轨迹指南](guides/trace-recording.md) |
| 构建、安装、查看日志/配置路径 | [操作指南](guides/operations.md) |

## 目录结构

```text
docs/
├── README.md
├── overview.md
├── next-steps.md
├── modules/
│   ├── rime-core.md
│   ├── intent-core.md
│   ├── tsf.md
│   ├── ui.md
│   ├── learning.md
│   └── cli.md
└── guides/
    ├── operations.md
    └── trace-recording.md
```
