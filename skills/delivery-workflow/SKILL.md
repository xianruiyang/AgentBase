---
name: delivery-workflow
description: 维护跨阶段交付文档及其目标、设计、现状、方案、反馈和最终复核。用于编写阶段文档、修订受影响上游或按已有交付链核对完成；涉及持久任务记录时配合 task-table-manager。单轮实现、独立任务执行和不涉及交付文档的既定 taskctl 操作不触发。
---

# Delivery Workflow

阶段 Markdown 持有交付语义：用户目标与指定设计、模型方案、现状事实分别维护。沿用项目已有位置；新长期交付链默认放在 `docs/work/<YYYYMMDD>_<NAME>/`。单阶段请求只维护该阶段及必要输入。

## 按动作读取

- 新建条目或需要 ID、关联和真源格式时读 [artifact-contracts.md](references/artifact-contracts.md)。
- 需求、用户设计、确认来源、目标变化或 DCR：读 [target-contracts.md](references/target-contracts.md)。
- 设计、现状与方案：读 [planning-contracts.md](references/planning-contracts.md)。
- 方案投影为任务、结果回写或完成判定：读 [execution-contracts.md](references/execution-contracts.md)；修改任务合同或状态再用 `$task-table-manager`。
- 阶段推进、证据回流、恢复或最终复核：读 [iteration.md](references/iteration.md)。最终复核同时按目标与执行合同取得必要证据。
- 实际调用 `workctl` 才读 [tooling.md](references/tooling.md)。只读消费稳定上游时直接取所需条目。

## 维护边界

- 明确要求沿用已有确认来源；用户给出的实现猜测与明确设计约束分开记录。
- 方案按当前要交付的结果组织，写清做法、影响范围、关键依赖和验收。已有目标、设计和证据直接引用。
- 新事实合入所属条目；只修订受影响的目标关系、方案和任务，不复制阶段摘要或逐轮日志。
- 模型设计可随证据修订。需改变用户确认目标时按目标合同保留 DCR，继续不依赖该决定的工作。
- 执行顺序需裁决时用 `$execution-governor`；职责、入口或验收依据需重裁时用 `$change-governance`，只把结论写回所属条目。
- 文件少时直接维护 Markdown。`workctl` 是可选辅助，CLI 状态与生成视图不代替目标判断。
