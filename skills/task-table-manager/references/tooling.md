# taskctl 共享入口

入口为 PATH 中的 `taskctl <command> --task-dir <AbsoluteTaskDir>`。只在能降低持久记录、查询或恢复成本时使用；不可用时沿用文档合同。

## 按命令加载

只读当前动作对应的引用：

```text
init/draft/add/update                     authoring-tooling.md
show/list/deps/dependents/impact/next/
status/render                            query-tooling.md
context/claim/start/note/complete/
reopen/release                            execution-tooling.md
completion-context                       completion-tooling.md
```

设计或修改合同、依赖时另读任务合同；仅运行已明确的查询或状态写入无需执行恢复文档。

## 消费者视图

默认 `--view model` 保留当前动作所需语义、revision、短收据和定位；程序及完整结构检查使用 `--view machine`。两种视图均为 UTF-8，`--pretty` 只用于 machine。

model 用 `--model-token-budget`；machine 的 `--budget` 是字符预算。短收据原样传回，不解析完整身份。`TASK_TABLE.md` 和缓存是可重建视图，不作为修改入口。

## 共享失败边界

按本次错误返回的 scope/recovery 处理路径、身份、锁、CAS、输入限制或分页快照问题。语义诊断不自动成为执行门禁；细则随命令族说明。

写入成功后自动刷新 `TASK_TABLE.md`。仅返回 `task_table_refresh_failed` 或 `table_view.status: stale` 时修复生成路径并 `render`；已提交真源仍有效，不原样重复状态写入。
