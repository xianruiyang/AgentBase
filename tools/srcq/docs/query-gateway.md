# rg/fd/scc 查询网关

## 命令边界

```text
srcq <rg|fd|scc> <native argv...>
srcq more <HANDLE>
srcq query <rg|fd|scc> <exec|defaults> [wrapper options] -- <native argv...>
srcq query <rg|fd|scc> doctor [--engine PATH] [--cwd PATH]
```

普通入口把 backend 后全部 token 原样视为原生 argv；因此 `srcq rg --help`、`srcq fd exec` 或与 wrapper 同名的 pattern 都不会被 srcq 抢占。默认先执行并取得完整事实，再由内部 planner 选择输出；模型不需要预判结果格式或数量。

显式控制面中 `exec/defaults` 的 wrapper 选项是 `--engine PATH`、`--cwd PATH`、`--output model|machine`、`--view VIEW`、`--limit N`、`--max-text-chars N`、`--model-token-budget N`、`--receipt auto|full`、`--artifact-out PATH`、`--snapshot SHA256` 和 `--after CURSOR`；`rg exec` 另支持覆盖耗时拒绝的 `--force`。rg view 为 `auto|grouped|records|locations|files|summary|lossless|raw`；fd view 为 `auto|tree|flat|summary|lossless|raw`；scc view 为 `auto|summary|languages|files|hotspots|lossless|raw`。`--max-items` 与 `--max-line-length` 是迁移别名。控制面 help 使用 `srcq query <backend> exec --help`；原生 help 直接使用 `srcq <backend> --help`。

`--` 后的值、顺序、重复项和空参数原样交给对应原生引擎；srcq 不用 shell 重建命令。为取得机器表示而增加的参数插在原生参数终止符之前，不能把负号开头的 pattern 或 path 重新解释成选项。`defaults` 只返回用户 argv、注入项、最终 argv、模式和处理类别，不查找或启动引擎。`exec` 按实际输出能力处理可启动后端，`doctor` 只读回当前身份；版本字符串只界定测试证据，不形成运行许可。

普通文件发现只需 `srcq fd <fd argv...>`，普通文本查询只需 `srcq rg <rg argv...>`，普通语言和代码量统计只需 `srcq scc <scc argv...>`；backend 后的 `exec`、`--view`、`--help`、`--files` 等同名 token 全部属于原生 argv。根级 `srcq files` / `srcq --files` 只返回 `srcq fd` 的一行修正，根级 AST 子命令或遗漏分隔符只返回 `srcq exec -- <ast-grep argv...>`；这些修正不执行查询、不猜 backend，也不建立兼容别名。

默认 model 只写 planner 选择的证据文本；正常成功和完整不写 schema、统计或完成回执。缺省首页面严格使用 80 个当前视图证据单元、每个正文 240 字符和 2048 个估算 Token 软预算，单个不可拆证据单元可以越过软预算。普通直接入口先用同一总预算评估；若完整结果不超过 512 个证据单元且完整渲染仍落在 2048 预算内，则越过初始 80 项上限一次返回。rg 的完整结果只有一个来源文件时，可把单行正文提高到 1024 字符重新评估，但只有整个结果仍落在同一 2048 总预算内才采用；多文件或更大结果保持原预算分页。调用方确有需要时才通过显式控制面覆盖，显式值不被上述直接入口策略改写。`--output machine` 使用单行紧凑 JSON，仍可由现有安全 YAML 读取器解析。`--receipt full` 和 `lossless` 隐含 machine。特殊模式的原生透传、产物或有界文本合同不改变。

## 处理类别

- 普通 rg 搜索追加原生 `--json --color=never`，完整事实保留 path、match/context、行、绝对偏移、submatch 和正文；model 在相同证据单元和顺序下比较逐行 locator、文件 heading、共享目录路径树与其位置/正文叶子，只选择实际更短者。投影先形成所选 view 的证据单元，再按上述有界完整闭环或分页策略处理：files 按去重匹配文件，locations 按匹配位置，grouped/records 按 match/context 记录，summary 对完整集合聚合且不产生续页。
- rg 文件列表和 fd 普通路径追加 NUL 输出，完整解析后选择 flat/tree 或 files；model 只有在类型一致、路径可逆且实际文本更短时使用合并单子链的树，混合类型回退为带最小类型标记的 flat。machine tree 为每个显式根建立稳定别名，并保留类型、内部目录结果、重复计数和无法归根的 flat 项。
- scc 常规统计在没有显式输出格式时追加 `--format=json`；原生 `--by-file` 决定 auto 使用文件记录，否则使用语言记录。summary 对完整捕获聚合，languages 保持原生语言顺序，files 按稳定路径分页，并在同一证据页内比较扁平标注、单表头扁平表和可逆保序目录树，严格更小时才使用合并单子链的树；hotspots 按复杂度、代码行和路径稳定排序并保持扁平排名。默认 model 与规范化 machine 只保留文件、行数、代码、注释、空行、复杂度和字节等直接指标，并省略 COCOMO、estimated cost、schedule 和 people；这些估算字段只在 lossless/raw/artifact 中保留。复杂度是词法启发式指标，不等于缺陷或质量结论。
- scc 的显式非 JSON `--format`、help/version/languages 使用有界文本；显式 JSON、json2 与 `--by-file` 使用结构化投影。`--output`/`-o` 和 `--format-multi` 可能写文件，只透传一次且不创建写入授权。结构化协议变化只允许从同一次捕获形成有界回退，不为期待不同结果重跑扫描。
- count、JSON、vimgrep 使用各自机器或稳定结构；`lossless` 保留完整原生 JSON 事件，其他 view 只投影声明的证据。显式 view 不适用于当前模式时局部拒绝，不静默换 view。
- help/version/list-details/format/hyperlink/replace/passthru/pre/stats/quiet 等文本模式返回有界行；`--view raw` 或 `--artifact-out` 请求完整原生 stdout，stderr 在显式原生通道中保持，否则只转发有界诊断。
- rg NUL/null-data/generate 与 fd print0 要求 `--artifact-out`，避免二进制进入模型或 YAML。
- fd exec/exec-batch 使用继承 stdin/stdout/stderr 的原生透传；包装器不创建副作用授权。

## rg 耗时预估与扫描时限

新搜索先复用五分钟内同一查询的完整实测。身份绑定引擎、工作目录、有效原生参数与配置、CPU 容量和根入口元数据。冷查询在独立预估名额从搜索根计数，正式扫描占满时仍可先行。

- 显式文件只检查自身元数据，不加载上级忽略规则。目录逐层复用 ignore 规则，按原生范围解释隐藏项、glob、类型、深度和文件大小。`-S` 与 `--smart-case` 等价，`--vimgrep`、`--column`、`--no-column` 也参与预估。默认跳过点号开头的子目录和文件，显式路径与 `--hidden` 按原生规则处理。读取 ignore 文件用于判定过滤条件。单线程初始预算为 50 ms、4,096 条目、64 目录，已进入目录且触顶可原地扩展一次，累计最多 350 ms、96 目录。扩展后的条目上限取首次超过 60 秒的候选数的两倍（正文 29,876、列文件 119,502），给被过滤的条目留出空间。每个条目都计数，深度上限 32 层。达到任一限制就停止探查，不能保证每次都能在正式扫描前判明规模。
- 冷查询用 250 ms 启动基数加实际候选文件数估时。内容搜索每文件计 4 ms，`rg --files` 每文件计 1 ms。系数取本机小范围实测的宽松近似。完整遍历使用精确计数，未完成只保留已访问文件的下界。数到下界足以超过 60 秒就停止计数。`--max-count` 等内容早停参数照常执行范围计数，整个估时阶段仅枚举元数据与读取必要过滤规则。
- 预估严格大于 10 秒会先提示。`~` 表示按文件数估算。严格大于 60 秒或预估自开始计时达到 60 秒时，返回 `123`，正式搜索未启动。预估超时提示 `@cost ? timeout`。这个计时包含等待预估名额。
- 探查结束仍缺可用估值时允许有界执行。目录探查触限提示 `@cost scan<=60s`，其他未知提示 `@cost unknown (continuing)`。help/version、纯 stdin 过滤和已有 snapshot/continuation 免预检。
- 每次实际 rg 搜索在取得正式名额后，从启动进程起最多运行 60 秒。到限终止并回收 Windows Job 中的进程，返回 `124` 和 `@cost scan timeout`。输出已捕获时放弃未完成结果、快照、artifact 和耗时记录。原生透传已流出的内容以退出码为准。格式降级重跑只使用当次剩余扫描时长。内部 symbol 的 rg 进程也受 60 秒单进程上限及 symbol 整体预算约束。
- 确需扫描原范围时，用 `srcq query rg exec --force -- <rg argv...>`。`--force` 位于 wrapper 的 `--` 前，解除本次预估拒绝和正式扫描时限。线程、并发和捕获预算继续适用。提示写 stderr，正常查询的有匹配与无匹配继续分别返回 `0` 和 `1`。

完整执行且原生退出 0/1 后，只用取得名额后运行原生进程及同步捕获的 `seconds` 预估扫描耗时。排队 `queue_seconds` 和其余包装工作 `wrapper_seconds`（包括投影、持久化与输出）只供诊断。预检、取消、捕获失败、重放和续页不进入学习。查询身份已换代，旧版混入排队的样本自然到期。

`rg_cost` 管理 `%LOCALAPPDATA%/srcq/rg-cost-v1/`。`history.json` 保留 `srcq.rg-cost/v1` 格式、64 条及 128 KiB 上限。`last-probe.json`（`srcq.rg-scope-probe/v3`）保存最近一次探查的精确性、已观察规模、计数系数、预测与预估计时，并发时以最后写入者为准。模型使用 stderr 的短提示。缓存可以重建，普通查询不依赖缓存成功写入。

## rg 资源预算

`srcq_core::process::RgResources` 是 rg 资源预算的唯一 owner。普通 `srcq rg`、`srcq query rg exec` 的结构化、文本、raw、artifact、原生透传和已有投影回退路径，以及 `srcq symbol` 内部 rg 候选文件扫描均接入该 owner；其他程序直接启动的原生 rg 不受此预算管理。分页继续读取同一快照，不重新取得扫描名额。

总 worker 预算为 `max(2, floor(可用逻辑 CPU / 2))`。预估校准和正式 rg 的线程上限相同，为 `min(2, floor(worker 预算 / 2))`。预留一份线程上限给预估，其余容纳至多两个正式扫描。4 核为 1 线程 × 1 正式扫描，6 核为 1 × 2，8 核为 2 × 1，12 核和 16 核为 2 × 2。1 至 3 核的预估与正式扫描各可占一个 worker。原生 `-j N`、`-jN`、短选项组合和 `--threads=N` 的有效较小值保留，0（自动）或过大值被最后注入的线程参数约束。解析跳过 `-e`、`-f` 等选项的值，并尊重实际原生 `--`，不把 pattern/path 当作线程设置；原生无效参数仍由 rg 报错。预算也考虑 `RIPGREP_CONFIG_PATH` 中的参数，`--no-config` 保持原生含义；配置自身含实际 `--` 时，将同一配置展开一次并禁用二次加载，把线程覆盖放在该终止符之前，避免将覆盖项变成额外文件名。`defaults` 的现有 injected/effective argv 字段包含当次环境下的资源参数预览，不等待扫描名额或启动引擎。

同一 Windows 用户的所有 cwd 共用上述文件系统扫描名额。名额由 `%USERPROFILE%/AppData/Local/srcq/rg-budget-v1/` 内的 OS 排他锁表示。`estimate.lock` 在探查与校准期间持有，`slot-*.lock` 在正式扫描期间持有。等候预估名额受预估截止时间约束。正式扫描排队可取消，symbol 的原有时间预算包含排队。进程退出或被强制终止时 OS 回收锁，runner 的 Job Object 同时负责原生子进程组收尾。锁文件仅是可重建的空机器状态，不是配置、缓存或查询证据；不由模型读取或编辑，没有派生事实，不需删除来恢复名额。所有 srcq 扫描停止后可删除该目录，下一次执行自动重建；运行期间不得删除或替换锁文件。

只在原生参数证明没有文件系统搜索路径，且 Windows stdin 是 pipe/disk 输入时，普通内容过滤固定为 1 线程并免占扫描名额；stdin 句柄直接继承，不预读、不落盘、不替换。显式 `-` 输入也适用；`--files`、混合文件系统路径、`-f -`（从 stdin 读取 pattern 后仍扫描文件）和无法确认的配置不享有该豁免。这样两个 `srcq rg --files ... | srcq rg PATTERN` 的消费者不会占满生产者所需名额。help、version、type-list、pcre2-version 和 generate 等轻量路径免排队。预算不限制已明确请求的额外预处理程序，也不以重复查询判定、缓存复用或结果上限改变匹配集合；多线程原生输出顺序仍沿用 rg 的保证。

## 完整性与快照

结构化执行对 stdout 设置 256 MiB、stderr 设置 16 MiB 的硬捕获上限；超过上限会终止整个原生进程组并返回 wrapper 错误。成功捕获先保留在当前进程内；只有需要续页、machine full 或显式 full receipt 时才计算快照身份并持久化，最多保存 32 份。model 正常完整结果只写证据；query 分页追加 `@more shown=<N> omitted=<N>` 与 `@next srcq more q<number>`。短句柄记录最多保存 128 份；新编号从不补零的 `q1` 至 `q999999` 环形分配，只复用已经不在现存 registry 中的编号。模型只传递当前输出的临时句柄；句柄记录淘汰后不再承诺旧命令可用，也不为其保存永久 tombstone 或无限计数。正文或不可续读的结果/行省略追加 `@cut text|results|lines=<N>`。machine auto 保留 `sgy.query.result/v2`，full 保留 `sgy.query.result/v1`。rg 无匹配继续返回原生 exit 1 和空 stdout，原生错误不能伪装成完整空结果。raw、artifact 与 passthrough 保持原生或清单合同。

查询网关直接捕获原生字节，逐条校验 rg JSON。普通正文、汇总和文件视图跳过行内匹配明细的对象构建，位置和机器视图按需展开当前页，lossless 保留原始事件。`--count`、`--count-matches` 和 `--vimgrep` 逐行验证完整输出，只为当前窗口构建记录，summary 仅累积统计。续页重用原始快照。仅在需要保存或核对快照身份时探测引擎版本，`doctor` 仍显式查询版本。

fd 新快照使用 `sgy.query.snapshot/v2`，按原生 NUL 路径流中非空记录的顺序，将类型冻结到 `fd-types.bin`，每项一字节（0 未知、1 文件、2 目录、3 链接、4 其他）。类型表参与快照身份校验，续页按当前窗口还原，保留重复路径且不重新查文件系统。原有可读的 v1 路径类型表继续按原身份读取，其他后端沿用 v1。

新快照在锁外写入临时目录，在锁内发布并按时间回收，目标上限为 32 份、合计 1 GiB。当前快照从读取或发布到交付期间持有共享锁，回收跳过正在使用的快照。清理失败时 stderr 提示 `cache maintenance deferred`，允许暂时超额，后续写入时重试。当前结果的身份校验、持久化和续页签发错误仍按原契约返回。

`query-spool-v1/.spool.lock` 的前 8 字节提示下一编号，缺失时从现存句柄恢复。其后是可重建的回收索引，含校验和的锁文件合计最多 32 KiB。索引复用未变快照的大小和有效句柄的归属，损坏或缺失时按目录和原记录重建。删除过期句柄前重新核对原记录与快照是否存在。续页只认原始句柄和快照，丢失后重跑原查询。

model 首个可续页结果在 `@next` 后返回短命令；使用默认分页参数时，第一次 `srcq more` 把证据单元和 Token 软预算增至 160/4096，第二次及以后固定为 320/8192。调用方显式传入的 `--limit` 或 `--model-token-budget` 各自保持原值；旧 continuation 记录没有自适应字段时也保持原有固定页大小。machine 继续返回 `query_snapshot` 与 `next_cursor`，不采用 model continuation 的自适应策略。model 直接执行 `@next` 后的命令，例如：

```powershell
srcq more q17
```

同一 query owner 的不可变句柄记录保存完整 cursor、backend、已解析 engine/cwd、分页参数、自适应深度和原生 argv；每个后继页分配新句柄，因此并发读取不会共享可变的“最后一页”状态。句柄目录和 snapshot 目录共用进程间 spool lock，分配原子且不会覆盖现存记录；写入后以最新编号为原点按环形年龄淘汰最旧记录，保证回卷后的新 `q1` 不会因数值较小而被误删。0.4.2 可能生成的七位以上记录在仍存在时保持可读，新记录写入后优先自然淘汰。记录损坏、过期或引用的 snapshot 已淘汰时以 wrapper code 125 明确拒绝，并要求重跑原查询，不重扫或猜测恢复。`auto` 的首个实际 view 仍写入 cursor，后续页固定复用，避免页形状变化导致表示切换。snapshot 身份绑定 backend、引擎路径与版本、cwd、原生 argv、退出、stdout、stderr 和 backend 所需的稳定补充状态；fd 另绑定类型快照，目录、文件、reparse point、大小与哈希均读回校验。machine 消费者仍可显式使用长 cursor；其未知、损坏、跨查询或跨 view 续点继续局部拒绝。

## 失败与安全

Windows 的原生 `rg` 因路径末段含通配符而返回 `os error 123` 时，有界诊断会补充 `--glob '<文件模式>' -- '<目录>'` 参数。提示使用原生报错确认的路径，保留原退出码。`--view raw` 和产物通道保留原生 stderr。

原生 stderr 不混入结构化 stdout。原生退出码原样返回；wrapper 输入/转换、进程/资源和原子产物错误使用独立错误路径。显式产物在启动引擎前固定目标指纹，完成后原子提交，防止并发覆盖。非 UTF-8 路径或正文不会伪装为空结果，而会要求显式原生产物路径。

普通 model 查询的结构化投影若不能解释实际输出，会在已有 UTF-8 文本足够时直接返回同一捕获的有界原生证据；只有 rg/fd 注入格式导致文本不可读、且命令属于已确认只读模式时才以原始 argv 重放一次。scc 的协议变化始终使用同一次捕获回退，不自动重扫；machine、续页和可能启动外部程序、写入或改变状态的模式不自动降级或重放。转换失败使用 wrapper code 124，不得伪装成无匹配。
