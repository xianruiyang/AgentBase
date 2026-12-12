# workctl 辅助合同

入口为 PATH 中的 `workctl <command> --work-dir <AbsoluteWorkDir>`。文件少时直接维护 Markdown；工具不可用不另找私有脚本。

## 输出面

默认 `--view model` 返回当前动作所需内容和定位。程序或完整结构检查用 `--view machine`；`--pretty` 只用于 machine。两种视图均为 UTF-8。

model 用 `--model-token-budget` 控制 Token 预算；machine `context --budget` 是字符预算。内容不足按返回 ID、文档和行号补读，不为放大模型输出切换 machine。

## 常用命令

```text
init      建立完整交付链模板、任务表与目录
protect   保存用户确认来源的快照元数据
outline   查询阶段的实际文档路径与建议字段
index     显式重建索引缓存
status    查询文档与可读取任务状态
coverage  查询 ID、未决项和显式关联分布
context   有界取得条目及必要关联
impact    查询显式下游及依赖路径
render    重建 WORK_STATUS.md
```

只在需要新的完整长期工作区时使用 `init`；单阶段请求直接维护该文档。`init` 已包含任务表，不重复 `taskctl init`。

查询和 `protect/render` 从当前 Markdown 取得事实，无需先 `index`。文档位置以 `workflow.json` 登记为准。`impact/coverage` 只覆盖显式关系，实际消费者仍按系统证据判断。

`protect` 可带确认来源与周期；开始新周期用 `--new-cycle`。快照只保留确认元数据，模型提供短语义来源，完整身份由工具维护。`render` 是派生视图，不作为语义修改入口。

## 快照、索引与诊断

目标、状态、覆盖或快照漂移属于诊断。查询快照变化按 `WORK-SNAPSHOT-RACE` 恢复，避免混用两版条目。任务摘要局部不可读时保留未知，不报告为零。

## 允许的局部门禁

既有局部错误包括路径/覆盖、锁/快照变化、输入不可读或超限、精确 ID 歧义（`WORK-PATH/OVERWRITE/LOCK/SNAPSHOT-RACE/LIMIT/INPUT-UNREADABLE/AMBIGUOUS-TARGET`）。按返回的 scope/recovery 处理当前命令，不扩大为任务门禁。
