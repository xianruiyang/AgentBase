# AgentBase Evo

Evo 是 AgentBase 的 Windows 本地组合评测与迭代框架。正式入口为仓库根目录下的 `python.exe development/agent-evaluation/agent_eval.py evo <action>`。开发范围与完成证据见[子计划](../../../docs/work/20260909_agentbase_content_optimization/README.md)；本说明只维护实际接口、数据职责和恢复方法。

## 只评分

已有产物可直接计算分数，无需模型、队列或候选修改：

```powershell
python.exe development/agent-evaluation/agent_eval.py evo validate --spec development/agent-evaluation/tests/fixtures/evo/research-v1.json
python.exe development/agent-evaluation/agent_eval.py evo plan --spec development/agent-evaluation/tests/fixtures/evo/research-v1.json
python.exe development/agent-evaluation/agent_eval.py evo score --spec development/agent-evaluation/tests/fixtures/evo/research-v1.json --artifacts development/agent-evaluation/tests/fixtures/evo/artifacts-v1.json
```

`score --scoring <id>` 可重复选择评分配置。`--output <file>` 保存完整机器结果，随后 `report --results <file>` 生成可离线阅读的 Markdown。修改公式只重算已有数据，不自动补跑 subject、grader 或安装依赖。`--view model` 默认输出有界摘要；`--view machine` 返回完整结构，`--model-token-budget` 只影响模型读取摘要。

研究采用 `agentbase-evo-research/v1`，产物采用 `agentbase-evo-artifacts/v1`，完整合成例见[fixtures](../tests/fixtures/evo/research-v1.json)。研究包含：

- `components`：`agents_md/skills/hooks/mcp/tools/agents/codex_settings` 七个目录，各成员有稳定 `id` 和相对源码 `source`。
- `combinations`：按种类引用组件成员；空成员与当前宿主已安装内容分开，不隐式继承安装副本。
- `evaluations.items/groups`：项持有输入版本、协议与观察需求；组引用项，并由 `active` 或显式 `selection.groups` 激活。
- `selection`：选定组合、组和预声明重复次数。组重叠不重复执行，同一事实可用于不同组的分析。
- `fields`：字段声明类型、单位、粒度和来源；行内 `dimensions` 用于按组合、任务、模型、角色等筛选和分组。
- `scoring`：独立版本的计算配置；支持字段、四则运算、条件、比较、比例、权重和有界聚合。缺失默认传播为 unknown，零分母不补造分数。

输入总 Token 包含缓存子类，输出总 Token 包含推理输出，不能将总项与子项再次相加。不同粒度应先聚合；一条请求不能因关联多条工具事件被重复计费。旧 SWE 的 `reward` 和 `composite_score=null` 不变，Evo 分数是带来源的派生结果。

### 选择原始数据与重算

`fields[].extract` 从已采集的 `attempt/agent/request/event` 对象投影字段，`from` 必须等于字段的 `grain`。`path` 是点分对象路径，也可用字符串数组访问含点号的原始键；不执行表达式、数组下标或任意代码。例如：

```json
{"id":"agent_tokens","type":"integer","unit":"token","grain":"agent","source":"native usage","extract":{"from":"agent","path":"usage.total_tokens"}}
```

同一研究结束后，`results --study s1 --spec <analysis.json> --artifacts-only --output <facts.json>` 可从原收据重新投影字段，再用 `score` 计算。分析规格可以调整字段、评分和评测组选择；改变输入、组合或观察协议会被拒绝，需要另行评测。每个分数保存公式版本、字段目录和来源行。

事件字段按实际类别计数，例如 `events.tool_call_count`、`events.mcp_tool_call_count`、`events.wait_count`。`tools.attempts` 对应公开 `tool_call` 事件，不是工具内部全部动作的总数；命令与 MCP 完成事件另列，嵌套动作不要与外层调用不加区分地累计。未提供的类别或记录覆盖不足保持缺失，使用者应结合 trace coverage 选择计算口径。

`tools.attempts` 在对应代理的轨迹扫描完整且没有工具调用时为 `0`；attempt 汇总还要求所有已记录代理的轨迹齐全。缺失或不完整的轨迹不能据此推定零调用。该计数由原始公开轨迹投影，修正规则后可重新生成结果视图，不改写历史收据。

评分配置的 `select` 按行的 `dimensions` 过滤，例如 `{"role":"evidence"}` 或 `{"model":["gpt-5.6-sol","gpt-5.6-luna"]}`；`group_by` 按所选维度分组。聚合表达式也可带 `select` 和基于值的 `where`。同一指标应使用同一粒度的数据，不能把 attempt 总量与 agent 分量再次相加。原生记录没有逐请求证据时只保留已知代理汇总，不把按价格分组的汇总伪装成请求。

超出声明式公式的计算使用 `calculate --manifest <calculator.json> --spec <research.json> --artifacts <facts.json> --output <derived.json> --allow-local-code`。manifest 的 `agentbase-evo-calculator/v1` 合同固定 `id/version`、代码相对路径与 SHA-256、`argv`、超时和输出上限；只有一个完整参数 `{calculator}` 被替换为代码路径。程序从标准输入读取冻结 JSON，返回声明的派生字段和 `input_rows` 来源。该入口会执行用户明确选中的本地代码。

## 使用本地独立代码阅读题组

`code-reading-import` 读取代码查找题目真源与已经准备好的独立工程副本，生成冻结目录。新题采用 source/catalog 的 `v2` 位置覆盖合同；旧 `v1` 仍可读取并沿用原评分。导入不复制活跃项目、不排队、不调用模型，也不安装工程依赖。

```powershell
python.exe development/agent-evaluation/agent_eval.py evo code-reading-import --source C:/local/reading/questions.json --snapshot-root C:/local/reading/workspaces --output C:/local/reading/catalog.json
python.exe development/agent-evaluation/agent_eval.py evo validate --spec C:/local/reading/catalog.json
python.exe development/agent-evaluation/agent_eval.py evo plan --spec C:/local/reading/research.json
```

题目真源的顶层为 `schema/id/version/items/groups`。source `agentbase.code-reading-source/v2` 的每个 item 包含 `id/family/workspace/prompt/answer_max_lines/position_rubric`，可选 `supporting` 保存参考范围的人工复核依据；`workspace` 相对 `snapshot-root`，不保存活跃项目的绝对路径。分组只有 `id/items`，激活、模型、协作容量、组件、观察指标和预算由独立研究配置持有。

题目要求定位实体、来源、定义或调用范围，不要求 evidence 独立解释算法、推导行为或裁决实现正确性。短说明仅辅助导航，可以省略；确需分析能力的题另属分析任务，不能混入定位成绩。参考范围先按冻结源码人工核定，不能按某次模型的输出倒推答案。

`position_rubric` 使用 `agentbase.code-location-rubric/v1`：`units` 的每项包含唯一 `id`、正数 `weight`、布尔 `critical` 和 `alternatives`。一个 alternative 有非空 `core` 必要范围及可空 `context` 允许上下文；范围均为 `{path}`、`{path,line}` 或 `{path,start_line,end_line}`，行号从 1 开始且包含首尾。不包含 label 或解释答案。一个单元有多个合法实现位置时使用 alternatives；不得重复建单元使同一事实额外加权。仅要求发现文件时 core 才用无行号的 path。

定位题通常评判一组合理范围，而不是唯一的起止行。题目作者按冻结源码划定 `core` 的最小必要内容和 `context` 的允许外边界；返回范围覆盖全部 core、且没有越出允许范围时，不因起止行不同扣分。用于导航阅读的函数定义，core 保留声明、实际语句及必要内部结构；经逐项确认不影响身份或内容的纯末尾闭合行、相邻注释或声明可放入 context。省略这些边界仍可覆盖通过，遗漏 return、其他实际代码或内部控制流结构仍按缺失扣分。需要可编译代码摘录等严格边界的任务，应把相应闭合内容保留在 core。

合理边界在题目真源中维护并随目录版本冻结，不能按某次回答调整，也不采用统一的正负行数容差、全局忽略括号或模型现场猜测。程序仍按 core/context 自动评分；这里只改变 oracle 的语义划分，不改写受测回答。评分口径变化后通过离线入口统一重评比较样本，保留原作答与原始分数；题面与工程未变的样本可继续用于新评分，不计为新增模型运行。

```json
{"schema":"agentbase.code-location-rubric/v1","units":[
  {"id":"handler","weight":2,"critical":true,"alternatives":[
    {"core":[{"path":"src/example.py","start_line":4,"end_line":8}],
     "context":[{"path":"src/example.py","start_line":3,"end_line":9}]}
  ]}
]}
```

rubric 是题目作者维护的评分真源，目录导入器检查结构、路径、行界与非空证据，grader 消费它计算派生分数；它及 supporting 不传给受测模型。目录 `agentbase-evo-code-reading-catalog/v2`、评分结果和模型摘要均可由题目、冻结源码与原始回答重建，不反写题目或回答。

目录按每个工程冻结完整文件清单与内容指纹，同一工程供多题复用。修改题目在原 source 完成，修改工程形成新副本版本，再导入新目录；导入拒绝覆盖旧目录文件。真实题目、人工依据、工程与研究配置放在本地忽略目录，题面和答案不放入模型搜索的工程树。保留正常源码与工程上下文，排除构建缓存、宿主状态及历史题目/答案/评测材料；不能只挑出答案文件伪装成原工程搜索范围。

研究沿用 `evaluations.catalog={"source":"catalog.json","sha256":"<catalog SHA-256>"}`，通过 `selection.groups` 选择组；目录不默认激活任何组。只做 validate/plan/score 可省略 runtime。实际 submit/run 使用既有 Codex adapter，并在独立运行配置中提供 `runtime.code_reading={"snapshot_root":"C:/local/reading/workspaces"}`，模型、预算、并发等字段沿用下文运行合同。state/work/安装目录不得与快照工程互相覆盖。

模型在 Evo 独占槽位中运行，读取指定的冻结工程；快照根的规则文件作为题目数据，不由组合投影加载为运行配置。源工程不按每个作业复制，执行前后校验完整输入身份。该合同不声称对同一 Windows 用户下全部文件实施操作系统级隐藏；题目不得通过可见工程暴露答案，源码写入或身份漂移使结果无效，不能解释为模型零分。

作答协议为一个 JSON 对象：`locations` 保存定位项，可选简短导航放顶层 `explanation` 字符串。定位必须相对题目工程根，不能把 Evo 槽位当成相对基准。v2 题的自动评分 `agentbase.evo-code-reading-score/v3` 使用实际范围覆盖；同一文件的区间合并后覆盖计分，已经包含的内部调用无需重复列出。只给文件路径不能证明精确范围，文件发现题除外。空白行不参与覆盖或超范围扣分，路径按 Windows 文件身份归一化，越界和不存在的文件是无效位置。

默认格式为 `flat-v1`。研究可显式选择 `runtime.code_reading.answer_format="file-groups-v1"`，输出 `{"files":[{"path":"src/example.py","at":["file","2","4-8"]}],"explanation":""}`：同文件共享完整相对路径，`at` 的字符串分别表示仅文件、单行、包含首尾的范围；每组至少一个位置。格式由运行配置维护并随作业冻结，不进入题目、oracle 或角色提示。adapter 按所选格式生成提示/schema，并将原始回答严格解码后评分；不修正文件归属、行号或倒置范围。恢复沿用冻结格式，旧作业不会自动接受新格式。格式转换只证明表示等价，模型回答质量与 Token 收益仍须实测。

需要位置与简述相邻时，可选择 `file-notes-v1`：每个文件的 `at` 数组替换为 `entries:[{"at":"4-8","note":"可选导航"}]`；顶层 `explanation` 保留共享范围或不确定项。note 可以为空，其准确性由人工评审；位置评分不从 note 抽取漏填的位置。两种文件分组格式的生成 schema 均限制 `at` 为 `file`、正整数或范围字符串，不能放文件路径；范围顺序仍由 grader 检查。

`path-tree-v1` 以目录树共享前缀，文件叶节点列位置，必要简述放在叶下。CLI 的 JSON 包装为 `{"tree":"...","explanation":"共享范围或不确定项"}`；tree 解码后例如：

```text
src/lib/
  a.py  2,4-8
    > 必要简述
  b.py  6
tests/c.py  file
  > 无需凑出目录层级的独立来源
```

每层缩进两个空格，目录行以 `/` 结尾，可将目录链合并为一行。不适合树形合并的文件可直接以完整快照相对路径作顶层叶，与目录树混排，下一层放简述。文件路径与位置之间两个空格，位置以逗号分隔，语义同前述 `at`；可选描述在文件下一级，以 `> ` 开头。路径使用相对 `/` 分隔符，每个文件只建一个叶节点。decoder 拒绝绝对/逃逸路径、反斜杠、跳层、tab、空行/尾空白、空目录、文件与目录身份冲突、重复文件和非法坐标；不推断缺失层级或修正行号。描述不新增定位项，正确性与覆盖仍由人工检查。schema 约束 JSON 字段类型，树内语法由 grader 独立验证；格式错误不代表搜索结果全错。原始 tree 是模型生成与人工读取的真源，定位元组只是可由它重建的机器评分视图，不反写 tree。这些可选格式共用冻结与恢复链，默认格式不因某次研究改变。

说明的位置由所选格式统一投影：`flat-v1`/`file-groups-v1` 使用顶层 `explanation`；`file-notes-v1`/`path-tree-v1` 将可选文件导航放在相邻描述中，顶层只留共享范围或不确定项。v2 题不强制分析；旧 v1 题仍保持其冻结的说明要求，不以新协议追溯宣称旧运行使用了新题面。

v2 位置分为 `max(0,100−缺失罚分−多余罚分−无效/重复罚分)`；完全没有命中或传输格式失败为 0。每单元选择覆盖率最高的 alternative，再以已返回的允许上下文交集和声明顺序确定平局。必要行与文件身份按权重计算覆盖率 R，缺失罚分为 `70×(1−R)`；多余罚分为 `20×min(1,允许范围外非空行数/必要证据并集大小)`；无效/重复罚分为 `10×min(1,无效位置数/提交位置数+重复覆盖量/提交覆盖量)`，空分母按 1 处理。无行号的文件身份按一个单位计数。允许上下文不扣分，重复范围不增加覆盖且会扣分。

`passed` 表示所有单元完整覆盖且无无效位置；它不表示无冗余或说明正确，精度另看 `position_score`、多余与重复量。`critical_missing` 单独报告关键缺失，不能由高平均分或分析加分抵消。机器结果含逐单元覆盖、扣分分解及无效位置原因；默认模型视图只显示分数、缺失单元和计数，详细结果用 `--output` 保存或 `--view machine` 读取。可选分析通过现有 review/自定义评分链单列主观分，不写为位置事实：空说明为 0，正确且有用可加分，错误应扣分；其权重由研究配置决定，不自动改变位置通过结论。

旧 source/catalog v1 保留 `required_locations` 与原精确匹配评分 v2：`reward=max(0,命中项数−未匹配项数)/必需项数`，重复相同位置去重，全部命中且无额外项才通过。既有目录、作答与收据不覆盖；新旧题面和评分版本不可混合比较。发现未登记但正确的替代范围时，先按源码审查并更新题目版本，再统一离线重评相关答案，不只修正某个候选的成绩。

离线重评入口如下，只读校验冻结工程并消费已有答案，不启动模型；输出必须位于快照之外且不能覆盖输入。改题后重评旧答案仅证明新评分口径下的位置表现，不证明旧模型执行过新题面。

```powershell
python.exe development/agent-evaluation/agent_eval.py evo code-reading-score --catalog C:/local/reading/catalog.json --snapshot-root C:/local/reading/workspaces --item find-handler --answer C:/local/results/answer.json --output C:/local/results/location-score.json
```

Codex 执行此题型时，`code_reading_adapter.answer_schema` 将所选格式投影为 attempt 内 `candidate-output-schema.json`，由 `codex_adapter` 经共享 launcher 的 `--output-schema` 交给 CLI。该派生物只包含位置容器与解释字符串，不包含答案、路径枚举或参考语义；CLI 严格结构要求解释字段存在，无需说明时使用空字符串。launcher 收据保存 schema 路径与执行前指纹，随 attempt 留存，按相同框架版本可重建；模型不维护该文件。离线 grader 仍独立校验原始回答，不自动补括号、抽取片段或修写失败作答。SWE 和其他未选择答案 schema 的执行保持原输出方式。

结果复用 Evo 原有用量、公开轨迹、队列、恢复和自定义计算链，记录定位命中/分母、额外位置、通过情况与 reward。修改评分配置只重算已有事实，不重新调用模型。恢复只处理已经存在的作答及评分；没有可恢复作答时保留不确定状态，不自动补跑。

## 使用本地混合只读取证题组

`mixed-evidence-import` 将本地题目与项目内自包含的 CLI、HTTP、网页、知识库和日志资料冻结为独立 catalog；不调用模型、不排队、不安装软件。题干和答案仍只放本地忽略目录，Git 只维护通用协议、runner、评分器及合成框架测试。

```powershell
python.exe development/agent-evaluation/agent_eval.py evo mixed-evidence-import --source <本地题目.json> --asset-root <项目内资料根> --project-root (Get-Location).Path --output <新目录.json>
python.exe development/agent-evaluation/agent_eval.py evo mixed-evidence-oracle --catalog <目录.json> --asset-root <资料根> --item <题目ID> --work-root <独立临时工作目录>
python.exe development/agent-evaluation/agent_eval.py evo mixed-evidence-score --catalog <目录.json> --asset-root <资料根> --item <题目ID> --answer <原始回答.json> --attempt-root <当次收据目录>
```

题目 source `agentbase.mixed-evidence-source/v1` 的顶层为 `schema/id/version/items/groups`。item 只含 `id/family/environment/prompt/rubric`，可附 `supporting`；模型、组件、档位、并发、预算和激活分组由研究规格选择。catalog `agentbase-evo-mixed-evidence-catalog/v1` 增加来源与环境身份，可由题目真源和固定资料重建。研究通过 `evaluations.catalog={source,sha256}` 引用目录，`runtime.mixed_evidence={asset_root}` 选择项目内冻结资料；只能使用 Codex adapter，不能与 SWE/代码阅读运行绑定混用。

rubric 的 `units` 各含唯一 `id`，可选 `critical`；每项以 `alternatives[{kind,source,locator,context?}]` 定义可替代的有效证据，或以 `unconfirmed{source,status}` 定义明确缺口。kind 为 `file/url/command/kb`；文件 locator 是包含首尾的行号或区间，网页/help/KB 是章节 ID，JSON 是字段路径。help 允许原文的方括号章节名；KB 允许 `sections.` 前缀；JSON 支持点分路径、JSON Pointer 和可选的 `$` 根前缀。非成功 HTTP 响应中实际存在的 JSON 错误字段也可定位，不因此取得缺失的业务数据。`context` 指定允许的额外上下文，默认只允许目标位置。文件按非空行覆盖，其他来源按章节或叶字段覆盖；缺失、多余、无效与重复分别计量。`position_score` 采用缺失 70%、多余 20%、无效/重复 10% 的扣分权重；完整位置和必要只读观察满足时才记 passed，额外上下文仍扣位置分。可选 `observations[{path,minimum}]` 核对实际 GET 请求；`handoff:true` 要求公开轨迹中的真实父子关系、两次子代理最终交付、完成间的同子代理 followup 及之后的父代理活动。完成事件兼容 `final`/`final_answer`；followup 无 outcome 字段时仍须由同子代理后续完成及事件顺序证明实际续派，显式失败不通过。轨迹缺失保留未知，不计为零或通过。

模型只取得题干、本次入口与统一回答 schema：`evidence[{kind,source,locator,note}]`、`unconfirmed[{source,status,note}]` 和顶层 `note`。note 可空，只作短导航；它不要求分析，非空描述须另行人工复核，自动位置分不证明文字事实正确。参考答案、rubric 和 backing manifest 不投影到模型工作区。

`mixed_evidence_fixture.py` 定义 `agentbase.evidence-fixture/v1` 的只读数据与查询接口：`public/` 保存文件资料，manifest 提供 CLI help、HTTP routes、登记 KB 来源及公开入口；每次 attempt 使用独占 loopback 服务、生成两个只读命令包装器并在固定资料上执行 SQLite FTS5 检索。题目作者维护唯一原始资料；输入直接复用，不复制外部工程，不提供生产 kbCli 或开放互联网的兼容承诺。

adapter 管理自己创建的服务、入口、请求 JSONL 和回收收据；正常、失败、取消均回收，服务同时观察其 Windows 父进程，避免控制器结束后遗留运行。回答、公开轨迹、请求与原绑定由 attempt owner 保存；score/recover 只读这些原结果并重建评分，不重启模型。资料身份改变需新建目录/研究，不反写旧结果。`oracle` 显式复核单题参考定位、索引可检索性、只读请求和全/空答案区分，不制造 native handoff，也不作为部署或其他任务的门禁。用量、时长与多代理审计继续复用既有 owner。

## 使用本地 Windows SWE 题组

题组与评测配置分开维护。`swe-import` 只把既有 Windows SWE corpus 的题目身份、任务家族、固定输入版本、作答协议和 suite 映射生成独立的 `agentbase-evo-swe-catalog/v1` 目录。目录不包含模型、推理参数、组件选择、观察指标、激活状态、并发、预算或环境路径，也不复制题面、答案和补丁。

```powershell
python.exe development/agent-evaluation/agent_eval.py evo swe-import --corpus C:/local/corpus.json --output C:/local/swe-catalog.json
python.exe development/agent-evaluation/agent_eval.py evo validate --spec C:/local/swe-catalog.json
```

导入不排队、不准备源码或依赖、不运行 qualification、Verifier 或模型。输出必须是新文件；真实目录与原 corpus 一样只留本机。目录只保存 corpus 身份，不绑定生成机的绝对路径；单独 validate 检查目录结构，研究引用时再对照其环境映射的原 corpus。目录是 corpus 的派生产物，修改题目或组在原 corpus 完成，再重新导入；不把生成目录当成第二个题库维护入口。

独立的研究规格保留自己的七类组件、评分、`selection`、预算与运行参数，使用下列字段引用目录。`sha256` 填入目录文件的实际 SHA-256；相对 `source` 以研究规格所在目录为基准。只规划或对已有产物评分可省略整个 `runtime`，无需模型或本机环境映射；实际提交执行才要求完整运行配置。

```json
{
  "evaluations": {
    "catalog": {"source": "swe-catalog.json", "sha256": "<catalog SHA-256>"},
    "observations": ["quality", "usage", "timing", "public-trace"]
  },
  "selection": {"combinations": ["chosen-combination"], "groups": ["chosen-suite"], "replicates": 1},
  "runtime": {
    "adapter": "codex", "model": "<chosen model>", "reasoning_effort": "<chosen effort>",
    "max_agents": 1, "token_reservation": 1000000, "timeout_seconds": 3600,
    "swe": {
      "corpus": "C:/local/corpus.json",
      "state_root": "C:/local/swe-state", "work_root": "C:/local/swe-work",
      "work_reservation_mb": 2048
    }
  }
}
```

这是已有研究规格的字段片段；组合 ID、组 ID、模型与容量应按该次评测选择，示例数值不是所有题目的资源保证。省略 `selection.groups` 时目录没有默认激活组。`load_spec` 只读展开题目绑定，submit 再冻结完整执行身份；目录或 corpus 变化需显式更新绑定并新建研究，旧作业不追随变化。inline `items/groups` 与目录引用不能同时作为题组真源。

只有随后显式 `run` 才执行题目。SWE 扩展仍使用 Codex 组合投影、用量与公开轨迹 owner，复用原 SWE 固定来源、qualification、补丁限制与独立 Verifier；`quality.reward` 来自原固定 grader。已有源码和资格从 SWE state 复用；缺少当前资格会报前置条件，不自动执行 `prepare/oracle`。SWE state/work 与 Evo project/state/work、安装根互相分离。`work_reservation_mb` 计入每个作业的磁盘预留；candidate/Verifier 按[原 SWE 依赖环境合同](../README.md#依赖环境复用)独占租用工作区，未变输入复用 checkout 与已安装依赖，不按模型或组件组合重复安装。依赖池计入 SWE work root 占用，不属于下述 Codex runtime cache。

SWE 的题面、允许补丁路径、公开检查和 grader 由原题目合同提供；不能用通用 `runtime.files/verifier/answer_contains` 替换，额外行为配置通过所选组件维护。模型完成后的恢复只处理已有 patch 与 Verifier 阶段，不重新调用模型。题目执行的中间状态与收据归当前 Evo attempt，历史 SWE 结果和资格不被覆盖；公开事实继续由 Evo `results/trace` 读取，分数可离线重算。实际运行兼容性须由后续明确授权的题目运行证明，静态导入和合成检查不作此保证。

## 本地队列

默认状态根沿用系统的 Evo 工作目录。使用自定义状态根提交研究或启动优化时，默认工作目录为其同级的 `<状态目录名>-work`，也可显式指定独占的 `--work-root`。历史研究沿用已登记路径。

`init` 建立共享状态根的本机上限；`submit` 只冻结和排队；`run` 才执行作业。单研究 `budget.concurrency` 不得突破共享上限。`runtime.max_agents` 预留主代理与后代总容量，必须与选中 Codex 设置兼容，不能静默降低受测配置满足限额。

```powershell
$EvoState = Join-Path $env:LOCALAPPDATA 'AgentBase\evo\state'
$EvoWork = Join-Path $env:LOCALAPPDATA 'AgentBase\evo\work'
python.exe development/agent-evaluation/agent_eval.py evo init --state-root $EvoState --max-concurrency 1 --model-capacity 2
# 将 <research.json> 替换为需要运行的本地研究规格。
python.exe development/agent-evaluation/agent_eval.py evo submit --state-root $EvoState --work-root $EvoWork --project-root (Get-Location).Path --spec '<research.json>'
python.exe development/agent-evaluation/agent_eval.py evo status --state-root $EvoState --study s1
python.exe development/agent-evaluation/agent_eval.py evo run --state-root $EvoState --study s1 --installed-codex-root (Join-Path $env:USERPROFILE '.codex')
python.exe development/agent-evaluation/agent_eval.py evo results --state-root $EvoState --study s1
```

研究可选择 `command` 或 `codex` runtime。前者使用显式 `argv` 并返回结构化事实；后者要求显式 `model`、`reasoning_effort` 与 prompt，仅作用于该评测进程，不操作当前对话设置。`runtime.files` 按 `{source,target}` 投影选定输入；运行前重新核对冻结来源。`evaluate` 是同一 submit/run/results 链的便捷入口，不另建执行器。

### 固定输入复测与集中汇总

已有研究再次采样时，使用研究和作业短编号，不重新复制题库、组件或工程，不逐轮编写准备、哈希对比和汇总脚本：

```powershell
# 示例编号来自前次 submit/status；replicate 显式选择比来源作业更大的样本编号。
python.exe development/agent-evaluation/agent_eval.py evo prepare-repeat --state-root $EvoState --study s1 --job j1 --replicate 2
# 仅在需要排队时加 --enqueue；随后显式 run 才执行模型。
python.exe development/agent-evaluation/agent_eval.py evo prepare-repeat --state-root $EvoState --study s1 --job j1 --replicate 2 --enqueue
# 将编号替换为入口实际返回的研究编号。
python.exe development/agent-evaluation/agent_eval.py evo summary --state-root $EvoState --study s2
```

`prepare-repeat` 默认只核查并预览，不排队、不启动模型。它消费 SQLite 中的冻结 spec 和指定作业 plan，由原 owner 核对组件内容、执行 recipe、题目绑定及 Codex 来源收据记录的实际 CLI。哈希计算、比较和完整清单留在程序及机器存储中；模型只读匹配结果、变更组件名、短编号和必要恢复信息。CLI 漂移或来源变化拒绝冻结复测，按新输入另行 submit；不会自动安装、升级或重新生成旧输入。

`--enqueue` 只准备指定作业的一个 replicate，不补跑 `1..N` 的旧作业。来源 spec 保留基线合同，实际单样本选择、`repeat_source` 与 CLI 约束在新作业 plan 中维护；排队沿用 Store 的预算和状态合同。相同执行身份已有样本时直接返回其短编号，包括排队、失败或未结算样本，不把重发准备指令当成再次付费授权。指定的样本编号不会自动递增；需要另一次采样时显式选择新编号。执行前再次核对 CLI，准备通过不保证之后环境不会变化，也不证明题目语义已通过。

`summary` 只消费已有收据，集中返回逐题自动质量字段、原执行与新增消耗的区别、六类 Token、请求数、各代理/模型用量及 API 等价成本、受测时长和运行器生命周期、最终输出 Token 与证据位置。自动定位通过不替代语义评审。研究自定义评分复用 `results` 所属的事实、人工/模型评分和公式 owner，不触发新评分模型；`--job` 只筛选执行明细，`study_scores` 始终明确对应整个研究。模型视图按预算保留评分项并列出省略数量，完整指标可用 `results` 或 `--output` 读取。

工具调用和已执行命令分别统计，不能直接相加。公开工具信封的明确失败单独列出源行，覆盖进程尚未创建就失败的情况；外层 Script completed 不证明内部命令全部成功。缺失、未知返回类型和不完整轨迹保持可见，不能据“命令退出码都为 0”宣称所有工具无异常。最终输出 Token 在本机已有 `tiktoken` 时用 `o200k_base` 计算，否则返回未知，不自行安装依赖。

汇总是可重建派生视图：收据、原生会话和用量 owner 仍是真源，模型不修改它们。旧 trace 缺少工具返回状态时，通过现有会话审计 owner 重建 attempt 内的 `codex-trace.json`，随后复用；原始收据保持不变。完整结果用 `--output <本地文件>` 留机器侧，默认 `--view model` 输出有界摘要，非必要不让模型展开机器 JSON、哈希或 UUID。准备与汇总分别记录自身耗时；它们不包含主代理派发、阅读与回复时间，不能当作整个对话的端到端耗时。

### 七类组件投影

Codex 组合的可运行示例见[七组件合成规格](../tests/fixtures/evo/components/seven-component-research.json)。AGENTS 指令选择单个文本文件，skill 选择包含 `SKILL.md` 的目录，agent 选择 TOML 文件或含 profile 的目录，Codex 设置选择 TOML 文件。多个配置声明冲突时拒绝运行，不用覆盖次序决定结果。评测进程固定无人值守与受管可写工作区。每个 attempt 的独立最小 Codex home 是实际运行与原生会话用量来源，启动时只从安装根的普通 `auth.json` 建立同卷硬链接；不读取、打印或复制认证内容，完成或异常后解除链接并保留会话证据。白板组合不会继承安装根的全局 AGENTS、config、skills 或 agents。

选中的 `agents_md` 经工作区 `.agentbase/components/agents-md/AGENTS.md` 生成唯一受管派生内容，再写入 attempt 的 `codex-runtime-home/AGENTS.md`，由 Codex 原生全局用户指令层供主、子代理加载。portable config 的 `developer_instructions` 与角色 TOML 保持各自职责；全局正文不覆盖或重复拼入它们。派生文件、身份和实际消费者由投影清单及 runtime-home 收据绑定，重新装配可恢复；没有选中 `agents_md` 时不生成该文件。旧收据仍按原承载方式恢复，不把旧测试结果当作新装配的行为证据。`--ignore-rules` 只隔离 execpolicy `.rules`，不会关闭 `AGENTS.md` 加载。

hook、MCP、工具选择带 `component.json` 的源码或已准备产物目录，schema 为 `agentbase-evo-component/v1`，`kind` 与组件种类一致：

| 种类 | descriptor 内容 | 实际消费者 |
| --- | --- | --- |
| `hooks` | `hooks` 指向同目录内原生 hooks JSON；命令可引用 `{component_root}`、`{workspace}` | 受测项目 `.codex/hooks.json`；仅所选受控 hooks 获得本次进程信任 |
| `mcp` | `servers[]` 包含唯一 `id`、运行时 `command`、组件内 `entry` 与可选 `args` | 受测项目的 stdio MCP 配置；模型进程拥有 server 生命周期 |
| `tools` | `bins[]` 声明 `name` 与组件内可执行文件/脚本 `path` | 仅将选中候选的 bin 目录前置到本次进程 PATH |

路径与依赖必须属于选中组件；不复制整个安装目录、不自动安装依赖。原生产组件的编译仍走其正式入口，Evo 接收已准备、可运行的产物或脚本。投影按源码和产物身份校验；同一槽位中未变且未被污染的内容复用，变化时仅替换受管投影，必要运行产物在重置前归档。

槽位复用时，普通变更保存在原作业的 `workspace-diff`，同卷直接移动，跨卷复制成功后移除源文件；仍用于验证 skill 引用的投影清单保留原位并归档。原作业收据、变更证据与冻结来源支持恢复，未变输入和共享 skill 继续复用。归档容量由状态根总磁盘预算与卷空闲空间管理，不另以固定单批大小拒绝正常构建产物；归档证据仍留机器侧，模型按需读取位置和摘要。

`runtime.max_agents` 包含 root。为 1 时设置 `agents.enabled=false`，拒绝选入自定义 agent profile 或显式启用 `features.multi_agent_v2`；大于 1 时启用 agents 并用后代容量配合队列总预留。所选 Codex 设置中的 `agents.enabled` 或容量与该限制冲突时拒绝投影，不能靠覆盖次序改变受测组合。配置文件存在只能证明投影，实际加载由本机真实场景的命令、MCP 结果、hook 产物和子代理事件证明。

`status/watch` 不启动模型，关闭监控不取消作业。`pause` 停止新派发；`cancel` 只取消本次拥有的工作。`recover` 以已持久化的执行证据对账，已完成 subject 不重跑；新 attempt 按 `codex-runtime-home.json` 中的固定相对目录恢复原生会话与用量，旧收据仍按既有安装根解释，结果不明保持未结算。若 completed 或 awaiting-human 作业已有最终收据但用量未结算，恢复只从绑定同一执行身份的 `codex-result.json` 用量 owner 补齐原生用量并更新数据库总量；最终 subject `receipt.json`、质量、Verifier 结果保持不变，facts 读取时明确投影当前完整用量和逐代理事实。认证链接在恢复时也会清理，原生刷新若在 runtime home 内替换认证文件只作为临时状态保留到清理，不反写安装根。人工待评释放执行资源，必要证据与评分归档继续保留。预算预留控制作业级派发，不承诺对模型内部每个请求实施 Token 硬限。

失败进程缺少 exec 最终用量时，`recover` 可从同一 attempt 已终止的原生会话恢复完整用量，标记 `root_usage_source`；已观察到的 exec 数值仍须一致，子代理缺失或生命周期未结束仍保留未知。仅刷新可重建的用量 owner 与队列结算，失败状态、原始 exec 字段和日志保留，不运行模型或 Verifier，不产生质量通过结论。

若槽位复用在模型启动前失败，且状态已明确记录 `usage=0`、`usage_complete=true`，先用 `recover --confirm-not-invoked <job> --evidence '<直接证据>'` 固化人工核对，再用 `recover --retry-not-invoked <job> --evidence '<重试依据>'` 排回原研究。重试入口会在需要时从同一槽位已归档的 `workspace-diff` 候选中恢复与当前引用身份一致的投影清单，但仅在最终收据、工作区身份、skill-cache 登记、真实 junction 目标和内容全部一致时恢复；未知链接、不一致或多个不同身份的匹配候选仍拒绝。多个失败题逐题完成这两步，最后再执行一次 `run`。

取消中断了 launcher、未生成最终收据时，作业可能保持 `uncertain`。确认该作业全部自有进程已停止后，用 `recover --confirm-stopped <job> --evidence '<停止的直接依据>'` 释放执行槽位；仅接受已取消研究中的 uncertain 作业。此显式核对记录由队列事件持有，不替代进程检查，不生成作答或质量收据，不把未知用量改为零或完整，也不重新运行模型。原生记录和工作区证据保留，后续用量分析须标明未结算边界。

`resources --state-root <state>` 按需查询受管 state/work 实际占用、预留、磁盘预算、卷空闲空间及 job/model 容量，`--study s1` 可限定复用统计。status/watch 只展示数据库可计算的轻量容量摘要，不每轮扫描磁盘。Evo 原生 Codex 会话账本位于 attempt 的独立 runtime home，属于受管工作证据并计入 state 占用；安装根会话账本只供旧收据兼容恢复，不是新 attempt 的用量来源。

### Skill 的固定版本与共享引用

Skill 的运行文件范围继承 `development/common/payload_contract.ps1`，测试、benchmark 和缓存等开发材料不参与运行投影及其内容版本。Evo 消费公共 owner 生成的清单，不另写一套过滤条件。题目与组合仍分开：组合显式选择 skill 成员，不因使用共享缓存而自动加入其他 skill。

提交时固定选中来源的内容身份；首次运行才为选中的 skill 集合生成受管共享版本，后续工作区通过 `.agents/skills/<目录名>` 的 Windows 目录联接（junction）引用其中的成员目录。版本内保持 `payload/<skill-name>/...` 的相邻关系，Codex 返回真实路径后，已有跨 skill 相对引用仍能访问同集合成员。每个 skill 保持自己的正文、引用文件和脚本结构，不拼成一个提示词，也不改写链接来适配缓存。

共享键只包含所选 skill 的稳定目录名和过滤后的内容；集合相同而模型、hook 等其他配置不同的评测也可复用。不同 skill 集合各自保存版本，不承诺跨集合单文件去重。缓存使用独立内容副本，不链接正在维护的源目录。提交后、运行前源码变化会要求创建新研究；新研究或优化候选生成新版本，已有版本不会被覆盖。

共享 payload 通过 Windows ACL 阻止当前用户的普通写入、新增、删除和改名，同时允许读取；缓存 owner 保留原权限及当前用户可执行的维护恢复方式。该保护不承诺抵御同一账户主动修改权限；共享目标内容或绑定不符时结果无效，不能当作任务零分。脚本应把运行产物写到自己的工作区，不写回固定 skill 内容。

链接位置、固定目标和内容身份由投影清单维护；来源、缓存和清单不形成双向同步。槽位重置只解除受管链接，不沿链接复制证据或删除共享内容；未知链接仍报错，异常列出额外与缺失名称。全局磁盘检查、槽位准备和 Codex 投影更替共用状态根的生命周期锁，避免校验其他槽位的中间状态；模型调用在锁外并行。共享文件在受管磁盘统计中只计算一次，不按工作区数量重复累计。已有复制式投影由同一装配入口迁移，清理共享版本必须确认使用关系并通过缓存 owner 恢复权限。

缓存位于 `<state-root>/skill-cache`，由 Evo 生成清单、恢复权限记录和引用登记。查看和回收使用正式入口，`--version` 采用查询返回的短版本别名：

```powershell
python.exe development/agent-evaluation/agent_eval.py evo skill-cache-status --project-root (Get-Location).Path --state-root $EvoState
python.exe development/agent-evaluation/agent_eval.py evo skill-cache-prune --project-root (Get-Location).Path --state-root $EvoState --version '<查询返回的版本别名>'
```

`skill-cache-status` 的 `used_bytes` 汇总已发布版本文件，`staging` 列出未完成物化；包含暂存、队列和工作区的总占用仍由 `resources` 查询。`skill-cache-prune` 只处理显式指定且没有受管引用的版本，也可按暂存别名恢复中断的物化；与正在准备同一版本的过程互斥，工作区仍在使用时拒绝删除。缓存清单和恢复记录由入口维护，不手工修改 ACL、链接或登记文件。

### Codex 运行缓存收敛

`runtime_cache.py` 管理 attempt 中的 `codex-runtime-home/plugins/cache` 和 `codex-runtime-home/cache/remote_plugin_catalog`，不处理其他目录。收据、原生会话、轨迹、用量、评分、来源及工作区修改证据继续由原 owner 保存。仅在 `receipt.json` 与 `codex-result.json` 均可读取且证明执行已结束、SQLite 作业状态也已结束、临时认证已移除后归档；运行中、待恢复及证据不齐的目录保持原样。`awaiting_human` 不单独阻止已结束评测的缓存归档。

`runtime-cache-preview` 只读扫描固定目录并估算可回收空间。`runtime-cache-apply` 在根目录的 `runtime-cache-archive/files/<sha256>/<part>.bin` 登记原始内容；首份直接建立硬链接，不复制数据，后续相同内容复用它，并按 NTFS 链接上限分片。原路径与归档均只读，内容和普通读取方式保持不变；逐文件映射追加到 journal，可据内容身份恢复。运行中的 attempt 不引用该归档作为可变缓存，正式恢复只读消费旧证据，不以已封存的 runtime home 重新启动 CLI。

仅对较大的 remote catalog 归档尝试透明 NTFS 压缩，保留原文字节。报告区分逻辑大小、按文件身份去重后的存储大小、已回收字节与压缩诊断；`resources` 同样按文件身份与压缩后的大小统计。压缩失败不影响原评测结果。

```powershell
python.exe development/agent-evaluation/agent_eval.py evo runtime-cache-preview --root $EvoState --view machine --output C:/local/reports/runtime-cache-preview.json
python.exe development/agent-evaluation/agent_eval.py evo runtime-cache-apply --root $EvoState --view machine --output C:/local/reports/runtime-cache-apply.json
```

`--root` 可指向 state 或旧实验总根；入口按每个 attempt 最近的 SQLite 只读判断状态，并复用对应生命周期锁。输出文件须位于治理根之外。后续运行在收据落盘、结算结束后自动处理当前 attempt，不反复扫描全部历史；治理失败只留诊断，不修改结果、评分或作业状态。旧数据可显式 preview/apply，重复执行跳过已登记文件。

执行后若观察到共享输入或引用被污染，attempt 中的 `skill-cache-invalid.json` 由 Codex adapter 保存当次无效事实，恢复入口继续保留该判断和已知用量。后来恢复文件或解除链接不能倒推原评测输入有效；该记录随本次证据归档，不手工删除以恢复评分。

## 人工与模型评分

人工评审字段声明为 `assessment` 粒度。`review-export --spec <research.json> --artifacts <facts.json> --state-root <state> --scoring <id> --field <field-id> --output <review.json>` 导出可编辑评审包；可用 `--blind` 隐去组合绑定，`--grain/--row` 缩小待评对象。盲比只隐去框架身份，内容本身仍可能透露来源。

填写评审包中的评分后，用 `review-import --state-root <state> --submission <review.json>` 显式导入。空白保留为未评，更正通过 `supersedes` 指向当前记录，重复导入不重复累计。`review-status --package-id <review-alias>` 查看缺项，`review-merge --package-id <review-alias> --artifacts <facts.json> --output <reviewed.json>` 生成可直接评分的派生结果。

运行项可声明 `runtime.rubric={"scoring":"<id>","fields":["<assessment-field>"],"blind":true}`。完成 subject 后进入 `awaiting_human`，`review-prepare --study s1` 提供待评文件；导入后 `review-sync --study s1` 对账。恢复只推进尚缺评分阶段。

模型 grader 由独立的 `grading[]` 配置定义 `id/version/rubric/select/outputs/controller`。`select` 显式选择输入行粒度与字段，`outputs` 引用 assessment 字段并可限定数值范围；controller 固定模型、推理参数、Token 预留和超时，不继承被测候选规则。`grade-start --study s1 --grading <id>` 只冻结与排队；已有产物也可用 `--spec/--artifacts/--project-root/--work-root` 准备评分。`grade-run --study <grader-study>` 才调用 grader，要求严格结构化、完整的评分矩阵。解析失败或证据缺失不会变成零分，原 subject reward 与收据不变。

`grade-merge --state-root <state> --study <grader-study> --artifacts <original-facts.json> --output <graded.json>` 合并为标准 artifacts，随后使用原 `score`。原始版本不匹配时拒绝合并。研究的 `results` 只消费已完成且仍匹配输入身份的模型评分；调用它不会启动 grader。模型评分独立记录用量，研究预算同时结算 subject 和全部关联 grader；已有同输入结果直接复用，未知费用先对账。

## 有界自动迭代

`optimization` 必须显式声明固定 `controller`、可改 `mutable` 文件、`rounds`、总量及 controller `budget`、`splits` 和 `promotion`；需要模型评分时再列出 `grading` ID。多初始组合必须明确 `baseline_combination`。开发、选优、最终验收按任务 `family` 隔离，最终集只用于结束验收，不反馈给 controller。

`optimize-start --spec <research.json> --state-root <state> --project-root <project> --work-root <work>` 冻结基线而不调用模型。随后 `optimize-run --optimization <opt-alias> --installed-codex-root <codex>` 执行有界循环；`optimize` 合并这两步。`optimize-status` 只读状态，`optimize-resume` 接续已有工作，`optimize-export` 返回当前 champion 的候选位置与证据引用。

controller 只取得当前允许文件与开发反馈，返回 `agentbase-evo-proposal/v1` 的 `hypothesis` 和 `edits[{kind,id,path,content}]`。框架验证范围后在 state root 下冻结候选，源仓库不被改写。command 评测可用完整 argv 参数 `{component_source:<kind>/<id>}` 引用该轮实际组件。修改假设与候选身份、实际执行、评分版本和晋升理由均可追溯。

晋升先满足显式质量非退化要求和任务家族覆盖，再比较 `objectives` 的方向与值；失败、未评分、缺少可比成本的候选不晋升。达到轮次、重复假设、无改善或预算上限就停止。人工等待保留阶段并释放执行资源，恢复不重跑已经结算的 controller/subject/grader。研究总账包含三者及失败尝试；优化导出不会触发 Deploy、Release 或 Git 写入。

最终验收可声明 `optimization.final_acceptance.thresholds`，每项指定 `scoring`、`metric` 与 `minimum/maximum`。明确门槛通过或失败分别记为 `accepted/rejected`；未声明门槛则只记 `observed`。循环状态 `completed` 表示流程结束，不能单独证明质量验收通过。当前的[单轮模型合成示例](../tests/fixtures/evo/optimization/research-codex-controller.json)展示了这些字段；示例只证明框架执行能力，不是内容效果基准。

## 存储与可追溯边界

源码、state root、work root、真实 Codex 根必须彼此分离。Git 只接收框架、schema、通用说明和合成测试；真实题目、答案、复制工程、实际研究/运行/评分配置、模型轨迹、评分结果和账户数据都只在本地。仓库内实际研究资产放在整体忽略的 `development/agent-evaluation/local/`，也可放仓库外；合成 fixture 不承载实际题目或本机配置。state/work 仍使用独立的仓库外路径，不能把被 Git 忽略解释为允许与受测工程或安装目录混用。

| 内容 | 权威来源与生命周期 |
| --- | --- |
| 用户研究规格 | 用户按稳定 ID 维护；submit 冻结所选规格，后改不改变旧研究 |
| 调度状态 | `store.py` 的 SQLite 事务；CLI 和控制器只通过正式接口改变状态 |
| subject/Verifier 收据 | 原执行 owner 写入；恢复引用原始结果，评分不能反向修改它 |
| 用量与原生动作 | 既有 Codex 用量 owner 与仓库会话审计器；Evo 只建立当前研究关联和有界查询 |
| 人工裁决 | 不可变评审绑定与更正链；派生视图可重建，最新链头参与评分 |
| 分数与报告 | 从固定事实和评分版本重建，完整机器身份留结果文件，模型读取短别名与摘要 |
| 可写环境 | 有界独占槽位，必要差异先归档；不从真实安装反向同步源码 |

实际采集覆盖与运行完成分开报告。私有推理、工具内部未暴露动作和未取得的事件不能还原；缺失不能统计为零。使用 `trace --help` 选择调度或原生事件，先摘要再按作业、代理与事件类别展开。证据导出不等于外部上传授权，候选结果不会自动 Deploy 或 Release。
