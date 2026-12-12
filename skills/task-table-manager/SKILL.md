---
name: task-table-manager
description: 维护需要跨轮恢复或多人协作的任务合同、真实依赖、状态、结果及执行来源；用于长期任务记录的设计、增删、更新、查询与完成复核上下文。需求或阶段设计修订配合 delivery-workflow；不需持久任务的单轮实现、普通分析与一次性诊断不触发。
---

# Task Table Manager

任务记录保存可恢复的执行事实，不裁决用户目标或计划。沿用现有任务工作区，按实际依赖维护合同、状态与结果。

## 按动作读取

- 设计或修改任务语义、真实依赖、结果字段：读 [task-contracts.md](references/task-contracts.md)。纯语义设计不预读 CLI 引用。
- 实际调用 `taskctl`：读 [tooling.md](references/tooling.md)，再只读所用命令族：查询用 [query-tooling.md](references/query-tooling.md)，`init/draft/add/update` 用 [authoring-tooling.md](references/authoring-tooling.md)，`context` 和状态写入用 [execution-tooling.md](references/execution-tooling.md)，`completion-context` 用 [completion-tooling.md](references/completion-tooling.md)。
- 需要选择实际工作、恢复执行或协调并行领取时读 [execution.md](references/execution.md)；仅执行已明确的查询或状态写入不因此加载它。

## 维护要点

1. 每项任务保持中小型，围绕一个可单独验收的结果限定改动和验证范围。同一结果的调查、实现和验证默认合在一项。拆分须有实际交接、并行或独立恢复价值。建项或重新划分时，记录可用公共内容的入口或原文定位及适用条件。接入公共实现时，写清接入点、交接数据和读回方式。任务引用直接支配它的上游 ID，独立任务可无交付链。
2. CLI 可用时，通过 PATH 中的 `taskctl` 和绝对 `--task-dir` 读写。模型提交语义正文；schema、revision、时间和来源映射由 CLI 维护，不直接编辑永久 JSON 或生成视图。
3. 写入使用刚读到的 revision；执行前用 `context --capture` 保存实际可见来源，完成时原样传回短收据，不在末尾重取新来源冒充执行输入。
4. 实施中发现任务过大时，保留已有效的产出，先重新划分剩余任务及真实依赖，更新合同后继续。普通进展在完成或交接时合并更新。范围、真实依赖、完成判断或恢复下一动作有实质变化时记录；局部试错不逐次写成检查点。
5. 需修订阶段文档时用 `$delivery-workflow`；执行顺序或职责需裁决时使用相应治理 skill，只保存结论及其影响。

## 完成标准

任务 `done` 表示结果记录已提交。独立任务对照用户要求和直接证据；已有交付链按其当前确认目标复核。状态、诊断和来源收据本身不证明目标成立。
