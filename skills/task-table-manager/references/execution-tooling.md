# taskctl 执行状态、结果与来源

用于 `context/claim/start/note/complete/reopen/release`。需要实际工作选择、执行恢复或多人协调时另读 [execution.md](execution.md)。

## 上下文与来源收据

`context` 返回任务、检查点、直接依赖结果、必要上游与相关 DCR。`context --capture` 只捕获最终模型实际可见的来源，返回 `{ref,count,complete}`；不完整时补所需来源或明确结果边界。短 `ref` 持久有效且原样回传，不猜测完整指纹。

## 状态命令

`claim/start/note/complete/reopen/release` 分别记录领取、开始、检查点、结果、结论失效和结束领取。所有状态写入携带刚读取的 `--expected-state-revision`。时间由 CLI 自动维护，模型不提供时间参数。

检查点按需保存 `evidence_frontier/active_consumer/validation_case/validated_coverage/uncovered_dimensions/latest_evidence/invalidated_source_ids`，下一动作放 `next_action`。只在范围、依赖、完成判断或恢复下一动作有实质变化时更新；局部试错合并记录。`--clear-execution-checkpoint` 清空检查点，不能与新值并用；`complete/reopen/release` 自动清除瞬时检查点，最终范围由结果保存。

写入后展示刷新失败时按共享 tooling 恢复，不原样重试已成功的状态写入。

## 完成写入

`complete --result-file` 只提交结果语义。新输入不维护 `schema/task_id/task_revision/source_snapshot/source_snapshot_ref`；空列表可省略。

- `evidence_for`：本次直接支持的上游 ID。
- `evidence_refs`：可读取的证据位置，至少含 `ref`，可附 `kind/note`。
- `validation_coverage`：直接验证的维度值或有可复核等价依据的范围。

model 使用 `--expected-task-revision <REV> --expected-state-revision <REV> --source-receipt <HANDLE>`。machine 可使用完整 `--source-snapshot-ref`；两种收据同时提供时须指向同一快照。

task revision 绑定实际执行合同，state revision 防止并发覆盖；任一缺失或冲突均不提交。显式收据不存在、不可读或身份不符时不写入；缺收据、覆盖不足或来源陈旧仅诊断。收据变化不独自决定产品结果是否有效。

## 完成恢复

`complete` 先保存不可覆盖的 result 再更新 state。若报告 `result_history_state_write_drift`，先核对既有 result 和合同 revision：仍适用且合同未变时，用原预期 state revision 与相同结果恢复；已失效或合同已变时，先 CAS `note` 记录旧尝试已越过，再以新 state revision 提交，不能覆盖旧 result。

旧内联来源与完整结果输入仍由同一 CLI 规范化；新输入使用语义正文和收据。后继复测提交自己的结果，保留历史诊断。

## 门禁与诊断

路径/覆盖、锁/revision、输入/收据身份、精确目标歧义或来源快照冲突只作用于当前命令。owner、状态流转、依赖未完成、上游未决、来源覆盖/时效和验证充分性只诊断，由模型按目标与证据判断。
