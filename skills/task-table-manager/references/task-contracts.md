# 任务合同

## 任务文件

模型交给 `add/update --file` 的 authoring 输入保留任务 ID 和语义正文，不含 schema/revision：

```json
{
  "id": "T001",
  "title": "实现导出入口",
  "outcome": "导出命令将选中记录和格式交给公共导出服务，返回已生成的文件路径",
  "source_ids": ["SOL-001", "AC-001"],
  "dependencies": [{"id": "T000", "type": "hard", "consumes": ["公共导出服务"]}],
  "mutation_scope": ["src/export/**"],
  "outputs": ["导出入口及后继可消费的行为摘要"],
  "verification": ["用 CLI 导出样本，确认调用公共服务，重新打开文件并核对记录"]
}
```

## 字段职责

- `id/title/outcome`：稳定身份、动作和实际成立的结果。ID 为 `T` 加字母、数字、点、下划线或连字符。接入公共实现时，在 `outcome` 写清消费者的接入点、传入的数据和返回的结果。
- `source_ids`：直接支配本任务的上游 ID，不复制正文；独立任务可为空但须有明确用户来源。
- `dependencies[].consumes`：真实消费的前置产出。`mutation_scope` 是预计修改路径或 glob，用于协调，不扩大授权。
- `metadata.reusable_resources` 用短列表记录本项已知可用的公共内容及其入口或原文定位和适用条件。前置任务交付的公共产出写入 `dependencies[].consumes`。
- `outputs/verification`：后继或用户需要的产出及同层级验证。公共接入经正式入口验证实际调用，写清从哪里读回、核对什么结果。`validation_dimensions` 仅在需要跨轮消费时记录改变机制或边界的维度，不机械扩成组合矩阵。
- `suggested_skills/reasoning_hint` 是兼容的非权威提示；执行按当前要求与适用 skill，不据此查询或改变线程设置。

`tasks/<ID>.json` 是永久合同，CLI 负责 schema/revision；`state/<ID>.json` 持有执行状态与时间。CLI 可用时用带 revision 的命令写入；不可用时按同一合同维护，不另建第二份权威清单。

## 依赖类型

- `hard`：实际执行需要前置产出；未完成时仍可做不消费它的分析或准备。
- `ordering`：顺序有助于减少返工，但不存在硬性消费。
- `informational`：仅提供上下文。

按真实消费记录依赖，不按任务编号或阶段制造硬依赖。顺序裁决使用 `$execution-governor`，任务表只保存其对现有依赖的影响。

## 任务准入

按正文的拆并条件建任务，写清范围和实际消费者或用户价值。已有任务的产出、必要验证和恢复状态可由同一任务承接时，合并重复项。原始日志、完整设计和逐轮对话留在原来源。

## 结果输入与永久文件

`complete --result-file` 只接收本次语义结果；空列表可省略：

```json
{
  "outcome": "实际完成的结果",
  "outputs": ["后继可直接消费的产出"],
  "changed_files": ["src/export/service.py"],
  "verification": ["实际调用并读回 - passed"],
  "evidence_for": ["AC-001"],
  "evidence_refs": [{"ref": "logs/export-readback", "kind": "test"}]
}
```

按需增加 `unresolved/invalidated_source_ids/validation_coverage`；覆盖只声明直接证明或有可复核等价依据的范围。CLI 注入任务身份、合同 revision 和实际执行来源，写入不可覆盖的 `results/<ID>.r<state-revision>.json`。

收据与 CAS 参数见 [执行命令合同](execution-tooling.md#完成写入)。后继复测提交自己的结果，不改写旧证据。旧完整 envelope 与内联快照输入仍由同一 CLI 规范化，新模型输入使用上述语义格式。
