# 交付产物公共合同

本文件定义工作区、稳定 ID 与条目格式；阶段专有语义见目标、规划和执行合同。

## 工作区与真源

沿用项目正式文档位置，按当前需求创建所需文件。完整交付链常用 `requirements.md`、`user-design.md`、`design.md`、`current-state.md`、`solution.md` 和 `deferred-changes.md`，不要求单阶段请求先创建全套文件。

阶段 Markdown 是语义真源；`workflow.json` 登记位置，`protected-baseline.json` 保存确认来源元数据。任务及结果格式归 `$task-table-manager`；缓存、`WORK_STATUS.md` 与 `TASK_TABLE.md` 可重建，不作为语义修改入口。

## 稳定 ID

| 前缀 | 所属产物 | 含义 |
| --- | --- | --- |
| `REQ-` | requirements | 用户可观察结果 |
| `AC-` | requirements | 验收条件 |
| `CON-` | requirements | 约束或非目标 |
| `UDES-` | user-design | 用户指定设计 |
| `DEC-` | 可修订阶段 | 待裁决或已裁决选择 |
| `DES-` | design | 模型设计 |
| `OBS-` | current-state | 有来源边界的观察 |
| `GAP-` | current-state | 目标与现状差距 |
| `SOL-` | solution | 解决动作与结果 |
| `DCR-` | deferred-changes | 需用户裁决的目标变化 |
| `T` | tasks | 可执行工作包 |

同一对象修订正文与状态，保留 ID；对象改变才新建。引用使用精确 ID。

## 通用条目

```markdown
## REQ-001 用户可以导出当前结果

- 状态: confirmed
- 来源: 用户请求
- 关联: AC-001, CON-002

正文只写本条职责内的内容。
```

索引只识别项目符号中的 `关联`、`关联需求`、`关联目标`、`满足`、`解决`、`依赖`、`后继证据`、`目标ID` 及其直接英文对应字段；标题、正文和示例里的 ID 不自动形成关系。

可修订条目常用 `confirmed/proposed/open/unknown/superseded`；状态是语义表达，不是工具许可。用户确认目标的变更按目标合同处理。更新所属条目并删除失效重复，原始日志和可重建摘要留在各自来源。
