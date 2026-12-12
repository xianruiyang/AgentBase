# taskctl 任务合同写入

用于 `init/draft/add/update`；输入语义见 [任务合同](task-contracts.md)。

```text
init        建立任务目录和登记文件
draft       返回候选任务，不写文件
add/update  从模型语义输入维护永久合同
```

`init` 仅在工作区尚无任务数据时使用；`workctl init` 已创建任务表，不重复初始化。恢复既有交付链的缺失任务表还需匹配 workflow ID。

`draft --dependency` 可重复，格式为 `TASK_ID:type[:consumed-output]`。按实际消费填写 consumed-output；model draft 省略 schema/revision，machine 可返回完整格式。

`add/update --file` 接收稳定 ID 和语义字段，CLI 负责 schema/revision。`update` 使用刚读取的 `--expected-task-revision`；不直接编辑永久 JSON 绕过写入职责。

成功写入后自动刷新展示；刷新失败按共享 tooling 的 `render` 恢复，不重复合同写入。上一版完整 task envelope 继续由同一入口规范化，新 authoring 输入只写语义字段。

路径/覆盖、锁/revision、输入限制或目标歧义只影响当前命令；依赖环、状态、owner、上游未决和验证不足只报告诊断。
