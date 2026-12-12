# 请求传输、图片与体积的只读诊断

`scripts/read_codex_payload_diagnostics.py` 是 Windows Codex 本机图像上下文和请求字节诊断入口。唯一事实来源是所选 Codex 根目录的状态库、原生 rollout 与传输日志；工具只读消费，默认只向 stdout 输出，不发起网络或模型请求，不修改会话、图片、配置或传输状态。

状态库按 `agent_role` 发现实例，默认包含所有未归档的 `view-evidence`；未归档不等于正在运行。不以模型名、任务标题或图片路径猜角色。每次查询重新取得来源，不维护第二份状态账本。

fork 记录的首条 `session_meta` 确定实例身份；继承区间中的父代理 metadata 不覆盖它。`subagent_history_start_ordinal` 区分继承记录与本代理记录：任务开始次数只统计本代理，图片总量保留继承内容并另列继承图片计数。显式历史替换后无法确认每项继承来源时，不猜测归属。

## 快速查询指定子代理的传输方式

`--transport-only` 用 `--thread-id` 直接查询 `logs_2.sqlite`，也可用 `--agent-path` 按当前 `CODEX_THREAD_ID` 下的直接子代理任务路径查找线程。任务路径有多个匹配时改用线程 ID。两种方式只读必要状态和日志。默认输出协议、UTC 时间和来源，`--view machine` 另附原始传输值、日志行 ID 和查询覆盖。

```powershell
python.exe '<skill_dir>\scripts\read_codex_payload_diagnostics.py' --transport-only --thread-id '<子代理线程 ID>'
python.exe '<skill_dir>\scripts\read_codex_payload_diagnostics.py' --transport-only --agent-path '/root/<task-name>'
```

传输判断采用请求日志和 `feedback_tags` 中的显式 `transport` 字段，跳过 WebSocket 预热与单独的回退提示。`responses_websocket` 显示为 WebSocket。`responses_http` 显示为 HTTP(S)，日志同时记录端点协议时显示 HTTP 或 HTTPS。证据不足时显示 `unknown`。结果表示最近一次可辨识的请求尝试，实时连接状态须另有证据。

最近请求走 HTTP(S)，且这一段 HTTP 请求之前有同线程的明确 WebSocket 回退日志时，追加 `fallback`。机器视图以 `http_fallback_observation` 定位该事件，证据不足时该字段为 `null`。日志按时间倒序检查，找到回退事件、遇到更早的 WebSocket 请求或达到上限即结束回查。

## 完整报告

```powershell
python.exe '<skill_dir>\scripts\read_codex_payload_diagnostics.py' --codex-root '<CodexRoot>'
python.exe '<skill_dir>\scripts\read_codex_payload_diagnostics.py' --codex-root '<CodexRoot>' --thread-id '<thread-id>'
python.exe '<skill_dir>\scripts\read_codex_payload_diagnostics.py' --codex-root '<CodexRoot>' --output '<本机报告目录>\payload.json'
```

`--include-archived` 包含归档实例；`--role` 可精确选择其他角色。默认模型视图只返回短别名和计数。显式 `--view machine` 输出同一报告的来源路径、线程映射、字节字段和日志定位，不包含提示词、推理正文、图片或 Base64。`--output` 独立保存完整机器报告，必须在 Codex 根目录外且文件不存在；真实诊断报告仅放本机，不提交 Git。报告可丢弃，重新查询现存来源恢复；来源被清理后无法补造历史。

## 数值含义与结论边界

- **记录中图片的实测值**：结构化图片输入的出现次数、内联 data URL 的 UTF-8 字节、Base64 字节及能严格解码的图片字节。重复使用的图片按每次输入计数。工具返回 `output` 数组中的图片也计入。此处实测的是持久记录中的编码字符串，不证明它们全部仍在当前模型上下文。只留 URL/file ID 等引用、没有图像数据时，图片字节标为未知；不读取当前磁盘图片来假装历史编码大小。
- **请求日志中的实测值**：只接纳明确的 `pre_compression_bytes` / `post_compression_bytes` 数字计数，保留时间、来源行 ID 和传输方式。最新值、最大值均是单条日志观察，不累加成一个请求。它们可能属于 HTTP 或较早时刻，不能自动对应当前上下文。日志里的 `estimated_bytes` 是日志记录体积，不是请求体积，不纳入请求计量。
- **完整重发输入的估算值**：对记录中的 `response_item` 内容作紧凑 JSON 重序列化，给出 UTF-8 和 ASCII 转义两种本地表示体积。显式 `compacted.replacement_history` 替换此前历史；只有压缩通知、未知回滚、跳过记录或读取期间变化时保留覆盖问题。此值没有证明运行时实际保留与发送的全部内容，可能遗漏请求选项、工具或动态指令，也可能包含运行时不发送的字段。增量 WebSocket 请求可能仅发送新内容，因此不能把估算值当作实际网络请求、确定下界或确定上界。`thread_history_*.sqlite` 中 UI item 与 rollout 消费游标也不等于模型 active history；工具不以它们证明上下文起点。
- 完整报告的 `latest_transport_observation` 采用快速查询的传输判定。Close 1009、心跳超时、TLS 握手 EOF 和 HTTP 回退分别统计，覆盖范围以报告所列的扫描结果为准。

16 MiB = 16,777,216 字节，参考 [Codex Issue #55317](https://github.com/openai/codex/issues/55317) 对特定连接路径的控制实验；不是工具认定的本机门禁。验证边界需要同一路径上、同次尝试的完整未压缩请求实测值和成功/拒绝结果，最好有参考线两侧的可比样本。历史 JSON 估算越线、HTTP 请求成功、重连或日志中出现 1009，都不能单独确定精确 WebSocket 上限。工具不会为补齐证据发起探测。

## 有界读取

默认最多 256 个实例，每个原生文件 512 MiB、单行 64 MiB，每实例最近 10,000 条日志；状态库匹配数和未扫描数保留。可用 `--max-agents`（最高 10,000）、`--max-scan-bytes`、`--max-line-bytes`（单文件最高 2 GiB）和 `--log-limit`（最高 100,000）显式调整。文件只读到开始时的大小，结束时复核快照；超限、源变化、无法读取和未支持事件都保留为覆盖限制，不以零值掩盖。日志按线程索引查找，只投影有限的诊断片段，不把完整请求或图片带进模型上下文。
