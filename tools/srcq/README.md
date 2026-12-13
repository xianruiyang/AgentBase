# srcq

`srcq` 是 Windows 本地源码查询与指标适配器。现有 ast-grep 命令、profile、cache、process、TTY/LSP 和 rewrite 合同保持不变；`srcq rg <native argv...>`、`srcq fd <native argv...>` 与 `srcq scc <native argv...>` 直接接受原生参数，并只在安全等价时压缩模型可见输出。

```text
完整事实源 → model 干净证据 / machine 稳定结构 / native 原生通道
```

## 当前状态

- `0.10.1` 减少目录预估、结果分页、范围读取和位置校验的重复工作。过期缓存清理失败时保留当前查询结果，续页期间保护正在使用的快照。详见[查询网关](docs/query-gateway.md)和[缓存与取回](docs/cache.md)。
- `0.10.0` 支持 `srcq read --dir <目录> --glob <模式>` 唯一匹配直读，补充 Windows 通配符诊断，并为 rg 搜索增加预估、执行时限和并发保护。
- `0.9.0` 新增 `srcq read` 按行范围或全文读取，默认显示原始行号，支持越过文件末尾及 UTF-8、带 BOM 的 UTF-16、GBK/CP936 文本。
- `0.8.0` 新增 `--source-manifest` 与双向 calls bundle，并修复 incoming 调用预算、缓存过期读取及空位置选择的源码校验。
- `0.7.0` 改进无 LSP 的 C++ 限定成员关系：统一解析常见头文件与内联实现，区分类内声明、类内/类外定义、namespace 自由函数和 `friend` 函数，支持由显式字段/参数/局部类型证明的简单成员链 incoming 候选；同时支持 UTF-8、带 BOM 的 UTF-16 和严格可解码的 GBK/CP936 源码。复杂链、模板实例化、别名和运行时分派仍保持未知。
- `0.6.0` 在不依赖 LSP 的前提下增加 C# 词法作用域内的显式类型调用、partial 成员/短属性链、源码静态类型和 `.sln`/`.csproj` Compile 范围解析；Go、Python、Rust、JavaScript、TypeScript/TSX 复用一套 typed relation 中间层，从显式类型、构造、当前接收者、字段和静态限定形成类型候选，并只读恢复本地项目引用范围。当前源码还会为 JavaScript、TypeScript/TSX 类方法的 incoming 调用者保留由 AST 外层 class 直接证明的可选限定身份；动态分派、函数值、宏/生成代码和不能唯一证明的类型仍保持 unknown。
- 当前固定验证引擎：`ast-grep 0.44.1`；`srcq symbol` 的 outline 关系能力以该版本为正式开发基线。
- 当前 AST、透传、协议、压力与发布验证统一使用 ast-grep `0.44.1`；不再维护较早版本的现行兼容矩阵。
- rg/fd 候选命令域已在 `ripgrep 15.1.0`、Codex PATH 中的 `ripgrep 15.2.0` 与 `fd 10.4.2` 上验证；29 个公开主模式均有持久分类，版本只标识证据范围，不参与运行准入。
- scc 查询域已在 `scc 3.7.0` 上验证，覆盖语言汇总、逐文件记录、json2、显式文本格式、输出文件、分页、快照、协议变化回退与非零退出；版本只标识证据范围，不参与运行准入。
- 唯一维护平台是 Windows x86_64 MSVC，已完成真实引擎、协议、release 和安装生命周期。
- `srcq` 不包含 ast-grep、ripgrep、fd 或 scc，也不安装语言运行时；必须另行提供可启动的原生引擎。hyperfine 是 AgentBase 独立的命令基准工具，不是 srcq backend 或运行依赖。
- 为保持迁移前 AST 结果与缓存可读，版本化数据合同继续使用既有 `_sgy` 字段和 `sgy.*` schema 命名；它们是协议兼容标识，不是可执行文件、安装目录或第二运行时入口。
- 发布生成的 `THIRD_PARTY_LICENSES.txt` 使用 `SRCQ THIRD-PARTY LICENSES` 产品标题；兼容协议标识不得重新成为发布产物品牌。

## 快速开始

从 GitHub Release 下载正式版本并安装，不需要 Rust 或本仓库工作区；目标账号必须有仓库读取权限，且本机 `gh` 已完成认证：

```powershell
gh release download srcq-v0.10.1 --repo xianruiyang/AgentBase --pattern install-srcq-release.ps1
.\install-srcq-release.ps1 Install -Version 0.10.1
& (Join-Path $env:LOCALAPPDATA 'Programs\srcq\current\srcq.exe') doctor
```

已有同一发布批次的本地归档、校验和与安装脚本时可离线安装：

```powershell
.\scripts\install-srcq.ps1 Install -Archive .\dist\srcq-<version>-x86_64-pc-windows-msvc.zip
srcq doctor
```

安装器直接输出默认是最小模型回执；程序需要完整安装、完整性和 PATH 合同时显式传入 `-View Machine`。两种视图来自同一检查结果，详见[安装、升级与卸载](docs/installation.md)。

结构搜索时不必手写 JSON 参数；缺省 batch `run`/`scan` 会由 wrapper 补 `--json=stream`：

```powershell
srcq exec -- run -p 'console.log($A)' -l ts src
srcq exec -- scan --rule rules/no-console.yml src
```

rewrite 先预览，不传 `-U`：

```powershell
srcq exec -- run -p 'console.log($A)' -r 'logger.info($A)' -l ts src
```

确认范围后，只有显式传入 `-U` 才写文件：

```powershell
srcq exec -- run -p 'console.log($A)' -r 'logger.info($A)' -l ts -U src
```

wrapper 参数必须位于 `--` 前，原生 ast-grep 参数位于 `--` 后：

```powershell
srcq exec --profile lossless --cache off -- run -p 'foo($A)' -l ts src
```

普通文本与文件查询直接沿用原生命令直觉，不需要 `exec`、分隔符、view 或预算：

```powershell
srcq rg -n -F 'needle' -g '*.cpp' .
srcq fd -t f 'CommandDispatch' .
srcq scc --exclude-dir target,node_modules .
```

rg 每次搜索最多使用 2 个线程。同一 Windows 用户跨 srcq 进程和工作目录，最多同时运行 2 个正式文件系统扫描与 1 次预估。按可用逻辑 CPU 的一半分配总 worker 预算，最低给预估和正式搜索各保留 1 个 worker。显式较小线程数保留，`-j0` 和较大值也受上限约束。超额扫描等待名额，取消或强制结束会释放名额。确认只过滤 stdin 的 rg 固定为 1 线程且不占扫描名额，避免文件列表管道的消费者阻塞生产者；help/version 等轻量模式不等待。普通 rg、query rg 的原生通道和 symbol 内部候选扫描共享同一资源 owner，symbol 已有时间预算仍生效。具体范围和状态恢复见[rg 资源预算](docs/query-gateway.md#rg-资源预算)。

用 `srcq read 'src/Client.cs' 58 108` 读取从 1 开始的闭区间，止行超过文件末尾时读到末尾；省略起止行，如 `srcq read 'src/Client.cs'`，读取全文。相对路径基于当前工作目录，也支持绝对路径。默认显示原始行号，末尾加 `--NoNumber` 返回纯原文，`--Number` 可显式开启编号（两个选项均不区分大小写）；不压缩或分页。也可用 `srcq read --dir 'src' --glob 'Client.cs' --start 58 --end 108` 在目录内唯一匹配后直接读取。详见 [按行读取文件](docs/usage.md#按行读取文件)。

需要定义、引用或有界调用关系时，`srcq symbol` 在一次只读调用中组合 rg 与 AST；优先使用 0-based 源码位置，目录可省略：

```powershell
srcq symbol definition --at 'Source/Module/File.cpp:41:9'
srcq symbol references --at 'Source/Module/File.cpp:41:9'
srcq symbol calls --at 'Source/Module/File.cpp:41:9' --direction outgoing --depth 2
srcq symbol calls 'Namespace::Type::Method' --source-manifest '.\Project.vcxproj' --direction both --depth 1
```

它返回带范围与歧义边界的候选，不冒充编译器或 LSP 精确语义。语言能力、外部源码根和输出合同见[快速源码关系](docs/symbol-relations.md)。

关系查询每次调用使用新的 srcq、rg 与 ast-grep 进程。默认共享 7500 ms 扫描预算，单个内部 rg 进程最多运行 60 秒。达到预算退出 `124` 并报告结果不完整。优先传入源码位置或限定名，宽范围超时时先用 `--only-root` 收窄模块。确需更宽证据时可提高 `--time-budget-ms`。

若把 `files`、`--files` 或 AST 原生命令误写到根级，srcq 只返回上述唯一入口的一行修正，不创建别名或猜测执行。分页结果的下一页只需执行页尾短命令，例如 `srcq more q17`；不要重组控制面、cursor 或原生 argv。

只有调用方明确需要 machine、native/artifact、定向投影、诊断或续页时进入独立控制面：

```powershell
srcq query rg exec --output machine --receipt full -- -n -F 'needle' .
srcq query rg defaults --view grouped -- -n -F 'needle' .
srcq query fd doctor
srcq query scc doctor
```

普通 rg、fd、scc 与 AST 查询默认使用 model 输出：只输出干净证据，正常成功、完整和空结果不附 envelope 或回执；rg/fd 在取得真实结果后比较单行、文件 heading、路径树及组合表示，scc 从同一次完整捕获投影语言或逐文件指标并省略成本估算，files 还会在同一证据页上按实际成本选择扁平行、单表头表格或可逆目录树表格。直接入口会在完整结果机械可证有界且整体表示足够小时一次闭环，其他结果才按内部预算和完整证据单元分页；使用默认分页参数的 model 首页面为 80 个证据单元和 2048 Token 软预算，第一次续页增至 160/4096，第二次及以后以 320/8192 为上限。显式传入的 `--limit` 或 `--model-token-budget` 分别保持固定，不随另一维的默认值扩张。query 分页用 `@more` 表达剩余数量，并在 `@next` 后提供 `srcq more q<number>` 短续页命令。新句柄只使用不补零的 `q1` 至 `q999999`，在上限后循环选择当前 128 条记录窗口之外的空闲编号；它是临时游标，不是持久身份。其他截断、歧义或写入事实同样只追加必要 `@` 记录。完整 cursor、snapshot 与 argv 绑定保留在同一 query owner 内；parser、round-trip、完整诊断或旧结构化消费者仍通过 `srcq query` 或 AST 显式 `--output machine`，`--receipt full`、`--yaml-out`、`lossless` 和 `custom` 也保持机器合同。二进制、TTY、LSP 与完整原生字节走 native/artifact 通道。详见 [模型可见输出合同](docs/model-output.md) 和 [rg/fd/scc 查询网关](docs/query-gateway.md)。

rg 先参考近期真实耗时。冷查询按过滤后的候选文件数估时，默认跳过隐藏子树，计数只探查元数据和必要的过滤规则。预估超过 10 秒时提示，超过 60 秒或预估超时返回 `123`。正式搜索从进程启动起最多运行 60 秒。超时终止并回收进程，返回 `124`。确需解除本次预检与运行时限时用 `srcq query rg exec --force -- <rg argv...>`。详见[耗时预估与扫描时限](docs/query-gateway.md#rg-耗时预估与扫描时限)。

## Profile

| Profile | 用途 | 模型上下文建议 |
| --- | --- | --- |
| `token-safe` | 默认；model 输出文件、范围与源码，machine 保留既有完整性合同 | 默认使用 |
| `locations` | 仅保留每条命中的 0-based 文件与起止位置 | 已知只需定位、不需正文或捕获 |
| `lossless` | JSON value 与 YAML value 等价，保留未知字段 | 机器 round-trip 或完整审计 |
| `files` | 只关注命中文件与计数 | 先收窄范围 |
| `custom` | 显式 `--keep-fields`/`--prune-fields` | 已知字段需求 |

默认 Token-Safe 基线是 40 条详情、每个文本字段 400 字符、24 KiB 机器投影软预算。它们只影响输出；不会向 ast-grep 注入结果上限。model 在同一完整事实源之上移除机器 envelope 和重复捕获，machine 仍可用于解析与审计。

`locations` 的 model 项格式为 `file:start_line:start_column-end_line:end_column`；machine 沿用 `_sgy.total/shown/omitted/files/complete/cache` 和安全 YAML 合同。不要在仍需正文、捕获、rule 或 severity 时使用该 profile。

## 文档

- [CLI 使用](docs/usage.md)
- [安装、升级与卸载](docs/installation.md)
- [配置与诊断](docs/configuration.md)
- [缓存与取回](docs/cache.md)
- [安全边界](docs/security.md)
- [命令兼容](docs/compatibility.md)
- [rg/fd/scc 查询网关](docs/query-gateway.md)
- [快速源码关系](docs/symbol-relations.md)
- [模型可见输出合同](docs/model-output.md)
- [排障](docs/troubleshooting.md)
- [开发与发布](docs/development.md)
- [第一版发布门禁](docs/release-checklist.md)
- [许可证与第三方组件](docs/licensing.md)
- [Benchmark 复现](benches/README.md)

## 开发门禁

```powershell
cargo ci-test
cargo ci-build
cargo lint
cargo fmt-check
& '.\scripts\test-install-srcq-views.ps1'
& '.\scripts\test-install-srcq-release.ps1' -Archive <release-zip> -ExpectedVersion <version>
```
