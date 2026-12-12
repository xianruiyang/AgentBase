# taskctl 最终复核上下文

只用于 `completion-context`。命令提供证据，不返回整体通过值。

## 目标与候选证据

从当前 Markdown 分页取得 `REQ/AC/UDES`、`CON`、全部 DCR 和关联任务结果。每页 `candidate_tasks` 只展开一次任务，目标用 `candidate_task_ids` 引用；候选关联不等于验证覆盖，按 `evidence_for` 与直接证据判断。

来源或读取异常保留诊断；DCR 保留原状态与完整文档路径，不按状态名过滤。需要的目标或候选被截断时，用对应流游标补齐。

## 分页与快照

model 首页返回 `review_receipt`，续页用 `--review-receipt` 原样传回；machine 使用完整 `snapshot_id` 与 `--snapshot-id`。

一次只选择一个结果流，并原样传回该流上一页的 `target_next_after_id/constraint_next_after_id/deferred_next_after_id/candidate_next_after_id`。不自行生成、解析收据或猜测游标。

任务、文档或复核快照变化，收据缓存失效，或续页无法核对首页版本时，丢弃旧收据与游标，从首页重取；不影响任务与历史结果。首页索引不可重建时可据诊断直接检查 Markdown。

## 门禁与恢复

输入限制、精确目标歧义或分页快照冲突只影响该次读取。DCR 是否影响目标、证据是否充分和整体是否完成，仍按当前确认目标判断。
