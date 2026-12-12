# rg/fd 查询合同

仅在必要正文无法按已返回定位恢复、续页异常、特殊原生模式或显式控制需要详细合同时读取；普通 `@more` 由 skill 主文直接续页。运行时为用户 PATH 中的 `srcq.exe`，只支持 Windows x86_64；普通入口保留原生 rg/fd 查询语义、不经 shell 重建，rg 的线程与并发预算由工具维护，不改变匹配范围。后端版本只界定已验证证据而不参与运行准入。

## 入口与选择

```text
srcq rg <rg argv...>
srcq fd <fd argv...>
srcq query <rg|fd> <exec|defaults> [wrapper options] -- <native argv...>
srcq query <rg|fd> doctor [--engine PATH] [--cwd PATH]
```

普通入口隐式使用 model/auto 和内部上下文预算，所有参数都属于原生工具；原生 help 直接使用 `srcq <rg|fd> --help`。只有确实需要定向投影、machine、native/artifact、诊断或程序化 cursor 时进入 `srcq query`；模型续页只执行 `srcq more q<number>`。显式控制面的 wrapper 选项包括 `--engine`、`--cwd`、`--output`、`--view`、`--limit`、`--max-text-chars`、`--model-token-budget`、`--receipt`、`--artifact-out`、`--snapshot` 和 `--after`，原生参数仍放在 `--` 后。

srcq 取得真实结果后比较逐行 locator、文件 heading、共享目录树及其位置/正文叶子；fd 同样只在可逆、顺序保持且实际更短时选择紧凑树。直接入口会把机械可证有界且在现有总预算内完整渲染的结果一次返回；单文件只能在总预算不增加时提高单行完整度，其他结果按完整证据单元分页。正常完整结果不带 schema、`_sgy` 或完成回执；query 分页以 `@more` 显示剩余数量，并在 `@next` 后给出 `srcq more q<number>` 短续页命令，正文截断追加 `@cut`。空 stdout 配合原生退出表达完整无匹配。parser、完整诊断或 round-trip 才使用显式 machine；`--receipt full` 和 `lossless` 保留既有 JSON/YAML 协议。

- 普通搜索不写 `auto`；只需文件、count、vimgrep 等对象时优先用原生命令语义表达。显式 view 只在调用方确实需要固定证据投影时使用；summary 对完整集合聚合且不续页。
- fd 普通发现不写 tree/flat；混合类型、重复项、顺序不能保持或路径不能消歧时自动退回最短可逆 flat。machine 仍保留根别名、类型和重复计数。
- `defaults` 只审查模式、处理类别和注入 argv，不发现或启动引擎；普通查询直接交给网关。只有引擎不可启动或身份不清楚时才运行 `srcq query <backend> doctor`，模式合同不清楚时才运行显式 defaults 或控制面 help；版本字符串不同本身不是故障。
- `raw` 或 `--artifact-out` 是完整原生字节逃生口。NUL、null-data、generate 等二进制模式必须通过显式控制面写 artifact；不把 artifact 正文读入模型上下文。
- fd exec/exec-batch 继承原生 stdin/stdout/stderr；rg preprocessor 和 search-zip 可启动外部程序。只有任务授权覆盖相应外部影响时执行。

rg 冷查询按实际候选文件数估时。`@cost` 写 stderr，`~` 表示按数量估算。`123` 表示预检拒绝启动，其中 `@cost ? timeout` 表示预估超时。正式搜索最多运行 60 秒，`124` 表示结果不完整，先缩小查询根。确需解除当次时限时用 `srcq query rg exec --force -- <原生参数>`。

## 文件筛选与读取

列文件和查正文共用字面量目录和 `--glob`。预计只匹配一个文件时，直接交给读取入口。

```powershell
srcq rg --files --glob '*handler*.rs' -- 'src'
srcq rg -n -e 'dispatch' --glob '*handler*.rs' -- 'src'
srcq read --dir 'src' --glob 'request-handler.rs' --start 1 --end 30
```

已知路径就按路径读。目录筛选仅在查询完整且命中唯一时读取。零匹配退出 1，多匹配退出 125 并列候选，查询失败按诊断处理。

## 完整性与续页

默认 model 依靠进程退出与固定协议表达正常完整结果，只在偏离默认时追加 `@more` 或 `@cut`。原生 rg 正常结束且 exit 1 才表示完整无匹配；仍有运行会话、取消、超时或 wrapper 失败不能解释为空集合。fd 无匹配仍可能 exit 0，结论必须同时绑定 pattern、path 和 ignore 范围。需要逐字段证明完整性或由程序解析时改用 machine，不从 model 文本反推内部字段。

全集、不存在或唯一结论必须由覆盖所声明权威范围的查询支持；查询调用、退出状态和固定协议已经明确的正常完整事实不在答案中重复。用户要求定位、范围或完整性时，只保留其判断所需的最小可复查文件、位置和范围限定；压缩不得删除用户要求的关系或证据边界。

首个未展示完的 query model 结果在 `@next` 后返回短句柄命令；直接执行该命令，不从 `@more` 自行拼接控制面或改写句柄。machine 使用 `query_snapshot` 与 `next_cursor`。srcq 内部必须重用同一 backend、cwd、原生 argv、引擎、cursor 和实际 view；缺少 `@next`、句柄过期、未知、损坏或跨查询续点时不得猜测或重扫。snapshot 已冻结原生结果和 fd 类型，续页不重新混入当前文件系统状态。完整默认结果不返回 snapshot，也不会留下不可续读的持久副本。

显式控制面中 wrapper 参数只放在 `--` 前，原生参数只放在 `--` 后；普通入口没有 wrapper 参数。srcq 先完成原生捕获再投影，分页、下游 `Select-Object -First` 和外层输出预算不会提前停止上游扫描；需缩小查询集合时用原生路径或过滤选项，并把范围限制计入结论。保持默认预算，只有证据确因分页或正文截断不足时才定向续页或覆盖，不为预防性放大输出。以 `-` 开头的 rg pattern 使用原生 `-e VALUE`，避免原生 `--` 把后续选项改释为路径。
