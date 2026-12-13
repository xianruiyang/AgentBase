# 开发与发布

## 环境

- Rust 1.85.0，最小 profile；`rust-toolchain.toml` 固定版本及 rustfmt/clippy。
- ast-grep 0.44.1 是普通 AST、透传、协议、压力测试与 `srcq symbol` outline 关系验证的唯一基线。
- scc 3.7.0 用于 query gateway 的真实汇总、逐文件、json2、显式格式与输出副作用集成；fixture 另覆盖未来字段形状、协议变化和错误退出。
- Node/Python 不是构建或运行依赖。

## Workspace

```text
crates/srcq-core/       协议无关核心、进程、codec、profile、cache、processor
crates/srcq-cli/        CLI、adapter、doctor 与命令入口
tools/srcq-release/     确定性 ZIP、manifest、SBOM、第三方许可证
tests/                 契约、集成、协议与压力测试
scripts/               release、安装和安装生命周期测试
```

开发和测试构建保留工作区源码调试信息，省去外部依赖的调试符号，减少多个 Windows 测试程序重复生成的 PDB。调试依赖内部时可临时使用 `cargo --config 'profile.dev.package."*".debug=true' test`。发行构建不受影响。

常规门禁：

```powershell
cargo ci-build
cargo ci-test
cargo lint
cargo fmt-check
```

真实 ast-grep ignored 测试需要把 `SRCQ_AST_GREP` 指向原生 0.44.1 文件，并把 `SRCQ_AST_GREP_EXPECTED_VERSION` 设置为完整 `ast-grep 0.44.1`，再按 package 顺序运行。真实 scc 测试使用 PATH 或 `SRCQ_SCC_PATH`。不要并行执行共享 fixture 的全部 ignored 测试。

`cargo lint` 与 `cargo ci-test` 都包含 `--all-targets --all-features`；不要用缺少 `test-helper` feature 的普通 workspace test 替代正式门禁。真实引擎测试还需要显式传入 `-- --ignored`。

rg 资源调度的有界模块验证使用 `cargo test -p srcq-core --lib process::rg_resources -j 2` 和 `cargo test -p srcq-cli --test rg_resources -j 2`。前者用当次临时 profile 验证跨进程、跨 cwd、强制终止回收、等待取消及 stdin/help 豁免；其中 ignored worker 仅由该测试作为子进程调用。后者在小文件 fixture 上验证两条真实 rg 文件列表管道、线程参数和原生结果/错误语义，不扫描宿主大目录。测试 profile、锁文件和子进程均限定在当次作用域，不构成共享门禁。资源合同见[查询网关](query-gateway.md#rg-资源预算)。

原生搜索的强杀收尾依据固定依赖 `command-group 5.0.1` 的 Windows 实现：`src/stdlib/windows.rs::spawn` 先创建 Job，再以 `CREATE_SUSPENDED` 启动子进程，`src/winres.rs::assign_child` 在恢复执行前将其加入 Job。`src/winres.rs::job_object` 使用 `CreateJobObjectW(NULL, NULL)` 创建不可继承的匿名 Job，并在 `kill_on_drop(true)` 下设置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`；Job handle 保留在父进程 `GroupChild` 的 `JobPort`，没有交给 native 子进程。srcq runner 和 rg 透传均显式设置该选项，且不调用会泄漏 Job handle 的 `GroupChild::into_inner`。因此正在执行的搜索已受 Job 管理，父进程强杀后由 OS 关闭最后的 Job handle 并终止关联进程，不依赖 Rust 的 Drop 执行；仅证明 slot 文件锁释放的测试不能替代此依据。Win32 语义见 [CreateJobObjectW](https://learn.microsoft.com/en-us/windows/win32/api/jobapi2/nf-jobapi2-createjobobjectw)。

### command-group 本地补丁

`Cargo.toml` 的 `[patch.crates-io]` 将固定的 `command-group 5.0.1` 唯一解析到 `vendor/command-group/`。该目录是本地补丁真源，直接由 srcq 进程启动消费者编译使用；不是 Cargo registry 缓存或生成视图，不从安装目录反向同步。保留原包名、版本、运行源码、可选 feature、上游许可证和版权声明；上游测试、示例、CI 与发布资料不纳入本地依赖，manifest 相应移除这些开发目标。上游保留的条件编译源码不形成 srcq 的非 Windows 支持承诺。

相对 crates.io 5.0.1，Windows 私有恢复路径在进程已以 `CREATE_SUSPENDED` 创建并成功加入 Job 后，从已加载的系统 `ntdll.dll` 解析并调用 `NtResumeProcess`，避免逐次枚举所有系统线程。该导出采用 `NTAPI`/Rust `extern "system"` ABI，接收进程 `HANDLE`，返回有符号 32 位 `NTSTATUS`；按 `status >= 0` 判断成功并传播失败状态。仅导出不存在时使用 Toolhelp 后备，不按 PATH 加载 DLL，也不释放借用的模块句柄。依据：[phnt 声明](https://github.com/winsiderss/phnt/blob/master/ntpsapi.h)、[NTSTATUS 成功判定](https://learn.microsoft.com/en-us/windows-hardware/drivers/kernel/using-ntstatus-values)、[GetModuleHandleW 生命周期](https://learn.microsoft.com/en-us/windows/win32/api/libloaderapi/nf-libloaderapi-getmodulehandlew)。

补丁保留 Job 先创建、挂起创建、入 Job 后恢复、kill-on-close 和公共 `GroupChild` API。赋予 Job 或恢复失败时显式终止新建子进程并返回错误，终止失败也报告；不能依赖 `Child` 的 Drop 杀进程。局部 RAII 关闭创建/启动失败的 Job、completion port 及 Toolhelp 句柄；后备路径检查无效 snapshot、枚举错误和未找到子线程。FFI 与 unsafe 留在该外部依赖边界，workspace 自有代码仍禁止 unsafe。

仅被 Tokio 消费的 `ThreadSafeRawHandle` 及其 `Send`/`Sync` 实现同步受 `with-tokio` feature 条件编译，避免默认 feature 下本地依赖产生未使用类型警告。

维护或升级时，以原始 crates.io 包核对差异和完整许可证，重新检查 Windows 进程权限、先入 Job 再执行顺序与失败清理，并按实际影响运行正式本地验证。SBOM 与第三方许可证消费者读取该本地包的原始许可表达式及 `LICENSE-APACHE`、`LICENSE-MIT`、`COPYRIGHT`；第三方身份按工作区成员边界判定，不能因本地 path 依赖的 `source=null` 而遗漏。补丁保留至上游提供等价恢复与失败清理并经 Windows 验证；恢复上游时一起移除 Cargo patch 与 vendor 目录，刷新 Cargo.lock 身份及发布许可/SBOM，不手工编辑派生发布物。回退本次优化须整体恢复这些真源及对应 lock 身份。

rg 耗时与文件计数验证使用 `cargo test -p srcq-cli --lib rg_cost -j 2`、`cargo test -p srcq-cli --lib query_gateway::tests::cost_ -j 2` 和 `cargo test -p srcq-cli --features test-helper --test rg_cost -j 2 -- --test-threads=1`。隔离 fixture 覆盖 10/60 秒预检拒绝、限时运行、强制执行与输出隔离。`cargo test -p srcq-core --features test-helper --test process_runner timeout_terminates_the_descendant_tree -j 2` 用短时限验证捕获和透传的进程树回收。

## Release

```powershell
.\scripts\build-release.ps1 -Clean -SourceRevision <commit> -SourceDateEpoch <unix-seconds>
```

唯一目标见 `scripts/release-targets.json`。正式构建必须在 Windows x86_64 原生环境传入真实 commit 和对应时间戳，并验证 ZIP checksum、manifest version/target、SPDX、第三方许可证以及原生 smoke。

增加或升级依赖时必须重新生成并审查：

1. Cargo.lock 与 Windows target-filtered SBOM；
2. `THIRD_PARTY_LICENSES.txt` 中 package/文件映射和完整文本；
   Cargo 历史斜线写法在校验和 SPDX 中按 `OR` 归一化，许可证文本索引保留上游原始声明，不放宽已审查的许可集合。
3. 许可证表达式 allowlist；
4. `cargo audit` 及高风险 advisory 处置；
5. 两次 clean 构建的归档哈希。

发布生成物只进入 `dist/`，临时对象只进入 `target/release-build/<target>/`。不要把本机路径、临时 fixture 或验证用 source revision 写入正式文档/manifest。

GitHub Release 另外上传 `scripts/install-srcq.ps1` 与 `scripts/install-srcq-release.ps1`。前者是安装生命周期和归档验证的唯一 owner；后者只承担私有 Release 的认证下载，并用以下入口在候选归档上验证下载、安装、Status 读回和缺失资产拒绝：

```powershell
& '.\scripts\test-install-srcq-release.ps1' -Archive .\dist\srcq-<version>-x86_64-pc-windows-msvc.zip -ExpectedVersion <version>
```

正式发布逐项执行 [release checklist](release-checklist.md)。源码目录没有 Git metadata 时，先运行：

```powershell
.\scripts\new-source-snapshot.ps1
```

将输出的 `sha256:<digest>` 传给构建脚本的 `-SourceRevision`，并保留 `dist/srcq-source-snapshot.json`。后续任何源码或文档变化都会使该 revision 失效，必须重新生成并重建全部候选包。
