---
name: codex-event-logger
description: 有界读取 Codex 对话记录。用于压缩后恢复当前轮、按用户要求追溯历史或审查子代理创建、复用与等待行为；初次了解项目且确需历史脉络时查看输入输出、活跃 goal 和文件操作。当前上下文充分且用户未要求追溯或审计时不使用。
---

# 用法

Hook 维护项目恢复记录。缺少当前轮上下文时读取最新一轮。追溯历史时仅列出指定会话的有限候选，再读取选中轮次。初次了解项目仅在需要历史脉络时查阅。

```powershell
$Reader = Join-Path '<skill_dir>' 'scripts\read_codex_turn_log.py'
python.exe $Reader --project-root (Get-Location).Path --thread-id $env:CODEX_THREAD_ID
```

用当前 skill 目录替换占位符。历史查询先附 `--list-turns 20`，再改为 `--turn-name "<返回的目录名>"`。线程 ID 缺失时从 Hook 输入、`/status` 或用户提供的信息确认。

默认视图在 2,048 Token 内提供输入、最终回复、活跃目标、文件净操作及异常，按需提高 `--model-token-budget`。恢复记录只供导航，缺失、截断或未识别不证明事件没发生。模型不直接读写原始日志。

- 调整读取预算、解释字段来源或处理保留策略时查[恢复记录边界](references/turn-records.md)。
- 统计子代理、核查等待与复用时按[会话审计](references/session-audit.md)读取指定原生记录。无需创建或唤醒代理。
- 诊断图片、请求大小与传输异常见[载荷诊断](references/payload-diagnostics.md)，区分实测和重建估算。
