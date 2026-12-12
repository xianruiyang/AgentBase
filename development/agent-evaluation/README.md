# AgentBase Windows 评测框架

本目录维护 Windows 主机上的评测框架：[Evo](evo/README.md) 负责指定组件组合、分组评测与自定义评分；原 SWE 入口负责真实仓库任务及独立 Verifier。真实题目、题库配置和题目专用 Windows patch 只保留在本机，不属于 Git 跟踪的框架资产。评测不是发布门禁、远程 CI 或官方 leaderboard，也不证明未运行的模型行为。

Evo 通过 `agent_eval.py evo <action>` 使用，实际接口与数据生命周期见其说明。以下章节维护原 SWE 合同，Evo 不继承其中仅针对 SWE 的全组件默认投影、关闭 hooks 和逐题资格要求；共享投影、启动与用量仍归原 owner。

补充只读取证能力使用 [EVO 混合取证题组](evo/README.md#使用本地混合只读取证题组)：项目内冻结 CLI、HTTP、网页、知识库和日志资料，按读取位置、范围或方法自动评分，可单独观察真实子代理完成后复用。题目与参考答案仍只在本地，不进入 Git 或部署内容。

已有本地 SWE corpus 可通过 [`evo swe-import`](evo/README.md#使用本地-windows-swe-题组) 生成独立题组目录，再由研究规格引用。题组不定义模型、组件或运行参数；Evo 真正执行 SWE 题目时仍须消费原 SWE qualification 与独立 Verifier。导入和静态检查不会运行题目。

## 职责与真源

- `corpus/schema.json`：本地 corpus 的结构合同；不定义真实题目集合。
- `tests/fixtures/synthetic-corpus.json`：只供框架基础验证的最小合成 corpus，不含真实题目、仓库或答案。
- `corpus/final-v1.json`：既有本机真实 corpus 的默认路径；文件缺失时可通过 `--corpus <local-json>` 显式选择另一份本地 corpus。
- `agent_eval.py`：CLI、逐题状态机、资格、尝试、恢复和报告。
- `evo/`：组合规格、队列、资源与恢复、评分和人工评审；真实数据和状态位于本机独立根目录。
- `evo/swe_catalog.py`：本地 SWE 题组目录的静态投影与研究引用展开；原 corpus 继续持有题目权威，运行选择归研究规格。
- `agentbase_codex.py` 与 `invoke_candidate.ps1`：候选题目提示和依赖运行时、工作区组件投影、Codex CLI 调用、JSONL 使用量和 API 等价成本收据。
- `windows_verifier.py`：依赖准备、Windows adapter、patch 应用、检查、报告转换和固定 grader。
- `dependency_workspace.py`：SWE 依赖环境的固定输入键、独占租用、完整性核对和复用；不持有题目评分或历史结果。
- `evaluation_core.py`：路径边界、身份、锁、不可变收据、Git 工作区和通用状态。
- `windows-adapters/`：本机 corpus 可引用的逐题、哈希固定 Windows fixture patch；真实 patch 不由 Git 分发。
- `test_agent_evaluation_infrastructure.ps1`：模型禁用时的确定性组件验证。

安装 Codex 根不是项目真源。原 SWE 执行仍由 Codex CLI 从指定安装根读取认证和 session 使用量账本；Evo 则为每个 attempt 建立独立最小 Codex home，只在启动期间以同卷硬链接提供安装根现有 `auth.json`，并从该 attempt home 采集用量与公开轨迹。候选配置、全局规则、自定义 agents 和 skills 每次从本仓库真源投影；两条路径都不复制凭据，也不维护宿主权限画像或后端状态。

默认 CLI 由 `agentbase_codex.resolve_codex_executable` 调用共享的 `development/common/codex_cli_runtime.ps1` 解析用户 npm 原生入口，SWE 预检与 Evo 执行共用此选择；不从桌面 PATH 猜测。Evo 可通过 `AGENTBASE_CODEX_EXECUTABLE_PATH` 显式选择运行文件，指定文件无效即拒绝。实际文件经预检后以绝对路径传入 launcher，版本和身份保留在原生收据中；对照运行应核对该身份，普通 `codex --version` 不替代它。

## 当前执行模型

候选和 Verifier 都作为受信任的本地开发进程运行，使用从同一固定 base 恢复、运行期间独占的独立工作区：

```text
固定 task/base/assets
├─ candidate workspace
│  ├─ .codex/config.toml       <- global/config.toml + global/AGENTS.md
│  ├─ .codex/agents/           <- global/agents/
│  ├─ .agents/skills/          <- skills/
│  ├─ 已准备的题目依赖
│  └─ 只输出受限 Git patch
└─ verifier workspace
   ├─ 独占使用经核对的同一题目依赖
   ├─ Windows adapter 基线
   ├─ candidate patch
   ├─ hidden tests
   └─ CTRF/reward/identity receipts
```

候选通过 `codex exec` 启动，显式使用 `--ignore-user-config`、`sandbox_mode=danger-full-access`、`approval_policy=never`、`--ignore-rules` 和当前 workspace 的 trusted project override。`danger-full-access` 在这里表示不再用 Codex Windows sandbox 模拟敌对租户；工作区、patch、状态与资源边界仍由 evaluator 自己的机械合同负责。

保留的边界均有当前消费者：

- 固定 corpus、上游提交、adapter 和依赖身份；
- candidate/verifier 工作区分离；
- patch 路径、文件数、大小和 Git mode 校验；
- attempt、qualification、framework、dependency 与 receipt 身份；
- per-case lock、compare-and-swap 状态更新和死进程锁回收；
- 命令超时、后代进程树终止和有界日志；
- `recover` 只复用已有 candidate patch/receipt 并重跑 Verifier，绝不重跑模型。

原 SWE 已退出且没有兼容入口的旧机制包括 elevated setup/status/check、permission profile、ACL/deny/canary 探针、认证 hardlink、model catalog projection、无模型 preflight、专用 sandbox runtime 与专用清理脚本。不要在 SWE 调用方重新实现这些机制；Evo 的 attempt 级白板隔离按其自身合同使用短期认证硬链接，不改变 SWE 执行模式。

## 候选投影与环境

候选 `.codex/config.toml` 是每次运行可重建的派生物。它嵌入 `global/AGENTS.md` 为 `developer_instructions`，复制 portable config 的适用键，强制关闭 hooks 和 web search，并保持 multi-agent/custom agents 可用。候选仓库若已经占用 `.codex` 或 `.agents/skills` 保留路径，运行在模型启动前失败，避免覆盖仓库自有内容。

模型 shell 使用 `development/common/codex_shell_environment_policy.json` 的共享过滤合同；连接环境和题目依赖环境由各自入口显式投影。认证只由 Codex CLI 从指定安装根读取，不进入仓库、prompt、patch 或结构化收据。Web search 被禁用不等于网络隔离；需要网络安全保证的任务必须由相应网络 owner 单独提供和验证，不能把本评测器当作网络沙箱。

以上 config 内嵌全局正文是既有 SWE 投影合同。EVO 的七组件装配使用独立 attempt home 的原生 `AGENTS.md` 层，避免自定义角色覆盖 config 开发者指令时丢失全局规则；只加载显式选中的仓库内容，具体来源、派生文件和恢复合同见 [EVO 说明](evo/README.md)。

## 本地语料与资格

本地 corpus 决定具体 Python/TypeScript 任务。每题包含精确上游提交、六个哈希固定资产、允许修改路径、工具链、Windows adapter（如需）、公开/隐藏检查和 grader 配置。框架不内置题目数量、题名、目标仓库或参考答案。

`oracle` 不运行模型。它在独立工作区至少重复两次验证：

- no-op 必须得到 reward `0`；
- reference patch 必须得到 reward `1`；
- 重复运行的 dependency 和 Verifier runtime identity 必须一致。

`run` 只消费与当前 corpus/framework/task/dependency 身份匹配的 qualification。没有当前资格属于前置条件，不是候选失败。候选越界或有效零分不自动重跑；没有可恢复产物的基础设施失败只允许按状态合同进行一次有理由重试。

## CLI

以下命令均从仓库根执行：

```powershell
python.exe -X utf8 development\agent-evaluation\agent_eval.py validate --corpus C:\path\to\local-corpus.json --view machine
python.exe -X utf8 development\agent-evaluation\agent_eval.py list --corpus C:\path\to\local-corpus.json --suite smoke --view machine
python.exe -X utf8 development\agent-evaluation\agent_eval.py next --corpus C:\path\to\local-corpus.json --suite smoke --view machine
python.exe -X utf8 development\agent-evaluation\agent_eval.py check --corpus C:\path\to\local-corpus.json --suite smoke --view machine
python.exe -X utf8 development\agent-evaluation\agent_eval.py report --corpus C:\path\to\local-corpus.json --suite smoke --view machine
```

这些只读入口不启动模型。外部动作必须逐题显式执行：

```powershell
python.exe -X utf8 development\agent-evaluation\agent_eval.py prepare --corpus C:\path\to\local-corpus.json --task <task-id>
python.exe -X utf8 development\agent-evaluation\agent_eval.py oracle --corpus C:\path\to\local-corpus.json --task <task-id>
python.exe -X utf8 development\agent-evaluation\agent_eval.py run --corpus C:\path\to\local-corpus.json --task <task-id> --profile <profile>
python.exe -X utf8 development\agent-evaluation\agent_eval.py recover --attempt-id <attempt-id>
```

省略 `--corpus` 时使用本机默认路径 `development\agent-evaluation\corpus\final-v1.json`。该文件不存在时，CLI 会提示恢复到默认路径或显式传入本地 corpus；不会下载、生成或运行题目。

`prepare` 可能克隆固定外部源码；`oracle` 和 `run` 可能安装题目依赖并执行 Verifier；只有 `run` 调用模型。`run` 的 `--installed-codex-root` 默认取 `CODEX_HOME`，未设置时取 `%USERPROFILE%\.codex`。使用非默认根时，相关 `run` 必须传入同一值；`recover` 不需要安装根，也不调用模型。

state root 保存准备好的源码、资产、资格、attempt 和不可变收据；work root 只保存可重建工作区。两者必须互不包含，也不得与项目仓库或安装 Codex 根重叠。`.codex/`、`.agents/skills/` 和 `.agentbase/` 投影被排除于候选 patch。

## 依赖环境复用

SWE、EVO SWE、oracle 和独立 Verifier 共用 `dependency_workspace.py`，在 `<work-root>/dependency-workspaces` 保留已准备的工作区。键包含固定题目配置、源码 base、setup/cleanup、工具链及当前 Node/npm 或 Python 的文件身份与版本；更换模型、规则或 skill 不重新安装题目依赖。环境保持原路径，避免移动 Python venv、pnpm 链接和带路径的运行文件。

改变隐式依赖准备语义时同步该 owner 的缓存协议版本，不能让旧缓存代替新准备；同一题目固定输入下，改变组合提示词、EVO 评分公式或仅刷新运行时资格不清空已准备依赖。

同一环境只租给一个运行。并发或候选尚未释放时，使用另一个独立环境；结束后先保存当次证据，再恢复源码并归还，不删除已安装依赖，也不在空闲 checkout 中遗留候选修改或隐藏测试。首次使用某个输入和所需并发容量时才建立 checkout、安装依赖，后续不复制整个 `node_modules`、venv 或工程。新建时指定 `--retain-workspace` 继续使用原来的一次性工作区，不加入复用池；恢复中明确保留的既有环境也不归还。

复用前恢复固定源码及 Git 配置，移除上一轮非依赖产物，核对 setup 产物的文件内容、类型、模式和链接目标，并重新计算原 `dependency_identity`。`npm ls` 漏报直接依赖的 `resolved` 时，只按同名同版本从已计入身份的 `node_modules/.package-lock.json` 补全，不覆盖实际返回的来源。依赖中仅新增的运行缓存在复用前移除；原安装文件缺失、变化、基线清单丢失或 inventory 不一致时重新准备，不以缓存问题制造额外资格门禁。资格仍须匹配当前 framework、dependency 和 Verifier runtime，不自动运行 oracle，也不伪造旧资格。

Node setup 在环境清理之后补入 `audit=false`、`fund=false`、`prefer_offline=true`，以减少确需安装时的额外工作；显式 setup 环境值优先。下载缓存与已安装环境是两层不同的复用，不能把前者当成后者。

每次准备在当次 artifact root 写 `dependency-reuse.json`，记录命中与否、耗时、完整依赖身份以及首次安装的 `setup_source`；真正安装的日志仍留在其原 artifact root。`setup-progress.json` 区分安装阶段与复用完成。缓存的 `environment.json` 和 `dependency-files.json` 是可重建的工作状态，机器维护，不作为评分真源或供模型整读。只读查看：

```powershell
python.exe development/agent-evaluation/agent_eval.py dependency-cache-status --work-root C:/local/swe-work --view machine
```

历史收据、原生会话、用量、评分、补丁和日志不移动、不改写。历史收据中的 workspace 路径不承诺永久保留原内容；追溯使用冻结输入、补丁和当次证据，不能用池中后来复用的内容代替。旧任务清理必须匹配原租用 owner，不能释放或删除新任务的环境。中断且尚待恢复的租用保持占用，不凭父进程退出自动抢用；由原恢复/清理入口归还。未知或损坏的缓存登记不作为可删除资产，状态查询显示异常，不自动回收历史数据。

## 评分与证据边界

Verifier 先准备独立依赖，再应用 Windows adapter、候选或 reference patch、hidden tests，执行 corpus 命令并转换报告，最后调用固定 grader。报告分别保留任务 reward、资格、覆盖、耗时、候选及子代理 token、按官方 API 单价计算的等价成本和基础设施健康；不合成整体质量分，不把 API 等价成本说成订阅实际账单。

共享用量 owner 将原生 Token 完整性与价格覆盖分开：费率快照未覆盖某个模型时，仍保留该模型全部请求和用量，将相关成本及包含它的成本总量留空，并在 `api_equivalent_cost.unpriced_models` 列明模型。`usage_complete` 不因此降级，`pricing_complete` 则保持 false；不按相邻模型推定价格，已知的其他代理成本仍可单独读取。

### 模型费率与 Codex 点数参考

[`api_pricing_snapshot.json`](api_pricing_snapshot.json) 是标准 API 文本费率真源，由维护者按官方来源更新，`agentbase_codex.py` 读取并供 SWE/Evo 的主代理、子代理成本汇总使用。各型号来源见快照，包含 Astra 6.3/6.2、Sol 6.2/6.1 和 Terra 6.1。按逐请求输入超过 272,000 Token 时输入及缓存费率 ×2、输出 ×1.5，30 分钟缓存写入按普通输入费率 ×1.25 计算。当前收据始终给标准 API 等价成本，不自动计入 Fast、Batch、Flex 或区域加价；费率更新不改写既有不可变收据，不能将历史报告视为已按新价格重算。

Windows SWE 和 Evo 按 `agents.enabled` 投影子代理能力，旧配置的 V1 回退开关不写入运行配置。Windows SWE 合并可移植开发者提示和全局规则，Evo 分开投影两者。启用 Hook 的隔离 Evo 尝试仅在候选进程设置 `CODEX_EVENT_LOGGER_SCOPE=codex-home`，日志随尝试的 `codex-runtime-home/codexRuntimeLogFile` 保留。补丁仍检查候选工作区中的所有原受检路径，不豁免同名目录。

以下是供后续测试分析使用的 **Codex 点数**，与 API 美元分开维护；当前收据尚不自动计算点数。核对日期为 2026-09-23，来源：[官方 Codex 计费说明](https://learn.chatgpt.com/docs/pricing#token-rates)。

| 模型 | 非缓存输入 / 百万 Token | 缓存输入 / 百万 Token | 输出 / 百万 Token |
| --- | ---: | ---: | ---: |
| GPT-6 Sol | 50 点 | 5 点 | 250 点 |
| GPT-6 Luna | 2.5 点 | 0.25 点 | 12.5 点 |

标准速度点数 = `(非缓存输入 × 输入单价 + 缓存输入 × 缓存单价 + 输出 × 输出单价) / 1,000,000`；缓存已含于输入，思考已含于输出，不重复相加。Codex 不另收缓存写入费，两者 Fast 点数均为标准的 **2.5 倍**；API Fast 为 **2 倍**，见 [API 价格](https://developers.openai.com/api/docs/pricing)。不要把 API 的缓存写入、长上下文或速度倍率直接套到 Codex 点数；点数估算也不等同订阅额度实际扣减。

配置和资产存在只证明静态投影。真实候选行为、子代理使用、检查结果和 reward 只有对应运行收据能够证明。没有运行本地 corpus 中的真实题目时，不得把确定性基础设施测试外推为真实评测完成。

## 确定性验证

最终评测合同或实现发生变化且候选稳定后运行一次：

```powershell
& (Join-Path (Get-Location).Path 'development\agent-evaluation\test_agent_evaluation_infrastructure.ps1') -ProjectRoot (Get-Location).Path
```

该入口设置 `AGENTBASE_AGENT_EVALUATOR_DISABLED=1`，只用 `tests/fixtures/synthetic-corpus.json` 做 PowerShell 语法、静态 schema/corpus 和单元测试验证；新克隆无需私有题库或题目 patch 即可执行。它不克隆源码、不安装题目依赖、不运行 oracle/Verifier/model，也不部署或发行。
