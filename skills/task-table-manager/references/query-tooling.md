# taskctl 查询与导航

用于 `show/list/deps/dependents/impact/next/status/render`。

```text
show/list                   返回任务、状态、结果和局部诊断
deps/dependents/impact       查询真实登记关系、路径与消费内容
next                        返回候选与建议排序
status/render               查询或生成执行摘要
```

`show --view model` 保留 task/state revision、当前结果、语义与异常，机器 envelope 不重复。`next` 不替模型选择工作；需要查看尚有前置的候选时用 `--include-blocked`。

列表截断时原样传回 `after_id`；普通分页游标失效从首页重读。精确查询 ID 不唯一、路径错误或输入无法解释时，按本次局部错误恢复。

`status/render` 的 `referenced_result_count` 统计当前状态引用的结果；`task_revision_stale_result_count` 指合同 revision 不同；`source_snapshot_issue_result_count` 指来源收据、覆盖或时效问题。它们与验证数、诊断数互不替代，不代表整体完成。

`active_frontiers` 是当前检查点的派生摘要，必要时按真源路径补读。`result_history_state_write_drift` 表示已有下一 revision 结果尚未被 state 引用；仅在发生此问题时按 [完成恢复](execution-tooling.md#完成恢复) 核对，不自动晋升结果。
