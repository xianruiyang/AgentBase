---
name: codex-qq-hook
description: 管理 QQ 完成提醒、机器人、主动直发和通知 Hook。排查 QQ 未送达且原因未明时同时用 change-governance。普通插件或 Hook 警告不触发。仅已开启主动直发且延迟会实质影响安全、正确性、恢复或必要裁决时可直发。
---

# Codex QQ 通知

用中文先说结果。工作区完成提醒与全局主动直发独立授权，默认关闭。主动直发不用于普通进度、完成或可在对话中等待的沟通。

## 路由

- 开启、关闭或查看工作区/对话开关：直接按本文件执行；`status` 始终只读。
- 开启、关闭、查看或执行主动直发：完整读取 [direct-message.md](references/direct-message.md)；模型不得自行开启或更换目标。
- 安装、刷新或迁移 QQ 通知 Hook：完整读取 [setup.md](references/setup.md)。
- 设置或更换机器人、目标 QQ 用户、OpenID、AppID 或 AppSecret：完整读取 [global-bot.md](references/global-bot.md)。
- 任务或已有证据关联到 QQ 通知，需要排查未收到提醒、QQ Hook 链路或日志：完整读取 [troubleshooting.md](references/troubleshooting.md)；QQ 未发送原因未确认时，同时使用 `$change-governance` 并读取其 `causal-analysis.md`。仅解释已确认原因或核对已知状态时不因此进入根因分析。

## 当前对话

定位当前 skill 目录，用脚本执行用户要求的一项操作。缺少对话 ID 时向用户确认，或只说明工作区配置，不猜 ID。

```powershell
$Switch = Join-Path '<skill_dir>' 'scripts\qq_hook_switch.ps1'
& $Switch status -ProjectRoot (Get-Location) -Id $env:CODEX_THREAD_ID
```

- `status` 只读，报告配置是否存在、当前 ID 在启用与禁用列表中的状态及 `default_enabled`。
- 明确要求开启或关闭时将 `status` 换成 `enable` 或 `disable`。脚本按需创建配置，将当前 ID 加入目标列表并移出相反列表。按实际结果告知当前工作区这个对话的开关状态。
- 配置路径、模板与字段见[工作区设置](references/workspace-settings.md)。
