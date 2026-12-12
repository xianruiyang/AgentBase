param(
    [ValidateSet("Validate", "Status", "Deploy", "Rollback", "PreviewRestore", "RestoreOriginal")]
    [string]$Action = "Validate",
    [string]$ProjectRoot,
    [string]$CodexRoot,
    [string]$BackupPath,
    [switch]$AllowInstalledDrift,
    [switch]$InstallPortableSettings,
    [ValidateSet('Auto', 'Skip')]
    [string]$OriginalStatePolicy = 'Auto',
    [switch]$PluginDisabled,
    [ValidateSet("DirectCompatibility", "Plugin")]
    [string]$SkillDeliveryMode = "DirectCompatibility",
    [string[]]$ManagedAssetId
)

$ErrorActionPreference = "Stop"
$ManagedAssetId = @($ManagedAssetId | Sort-Object -Unique)
if ($PSBoundParameters.ContainsKey('ManagedAssetId') -and
    ($Action -notin @('Deploy', 'Status') -or @($ManagedAssetId).Count -eq 0)) {
    throw 'ManagedAssetId requires a nonempty selection and Action Deploy or Status'
}

$formatDataPath = Join-Path $PSScriptRoot "manage_agentbase.format.ps1xml"
Update-FormatData -PrependPath $formatDataPath -ErrorAction Stop

$payloadContractPath = Join-Path (Split-Path -Parent $PSScriptRoot) "common\payload_contract.ps1"
. $payloadContractPath
$portableConfigContractPath = Join-Path $PSScriptRoot "portable_config.ps1"
. $portableConfigContractPath
$managedAssetLifecycleScriptPath = Join-Path $PSScriptRoot "managed_asset_lifecycle.ps1"
. $managedAssetLifecycleScriptPath
$portableAgentContractPath = Join-Path $PSScriptRoot "portable_agents.ps1"
. $portableAgentContractPath
. (Join-Path $PSScriptRoot 'original_config.ps1')
. (Join-Path $PSScriptRoot 'original_state.ps1')

if ([string]::IsNullOrWhiteSpace($ProjectRoot)) {
    $ProjectRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
}
$ProjectRoot = (Resolve-Path -LiteralPath $ProjectRoot).Path

if ($InstallPortableSettings -and @("Deploy", "Status") -notcontains $Action) {
    throw "InstallPortableSettings is valid only with Action Deploy or Status"
}
if ($PSBoundParameters.ContainsKey('OriginalStatePolicy') -and $Action -ne 'Deploy') {
    throw 'OriginalStatePolicy is valid only with Action Deploy'
}
if ($PluginDisabled -and $Action -notin @('PreviewRestore', 'RestoreOriginal')) {
    throw 'PluginDisabled is valid only for original configuration recovery'
}

function Set-AgentBaseResultType {
    param(
        [psobject]$Result,
        [ValidateSet("Validate", "Status", "Deploy", "Rollback", "Restore")]
        [string]$Kind
    )

    $Result.PSObject.TypeNames.Insert(0, "AgentBase.Deployment.${Kind}Result")
    return $Result
}

function Assert-ChildPath {
    param(
        [string]$Root,
        [string]$Path,
        [string]$Label
    )

    $rootFull = [IO.Path]::GetFullPath($Root).TrimEnd('\') + '\'
    $pathFull = [IO.Path]::GetFullPath($Path)
    if (-not $pathFull.StartsWith($rootFull, [StringComparison]::OrdinalIgnoreCase)) {
        throw "$Label is outside the approved root: $pathFull"
    }
}

function Get-TextSha256 {
    param(
        [string]$Text
    )

    $algorithm = [Security.Cryptography.SHA256]::Create()
    try {
        $bytes = [Text.Encoding]::UTF8.GetBytes($Text)
        return ([BitConverter]::ToString($algorithm.ComputeHash($bytes))).Replace("-", "")
    }
    finally {
        $algorithm.Dispose()
    }
}

function Get-PathFingerprint {
    param(
        [string]$Path,
        [switch]$IncludeProjectOnlyArtifacts
    )

    if (-not (Test-Path -LiteralPath $Path)) {
        return "MISSING"
    }

    $item = Get-Item -LiteralPath $Path -Force
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Refusing to fingerprint a reparse point: $Path"
    }
    if (-not $item.PSIsContainer) {
        return "FILE|$($item.Length)|$((Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256).Hash)"
    }

    $root = $item.FullName.TrimEnd('\')
    $records = @(Get-AgentBasePayloadFiles -Root $root -IncludeProjectOnlyArtifacts:$IncludeProjectOnlyArtifacts | ForEach-Object {
        $relativePath = $_.FullName.Substring($root.Length + 1).Replace('\', '/')
        "$relativePath|$($_.Length)|$((Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash)"
    })
    return Get-TextSha256 ("DIRECTORY" + [Environment]::NewLine + ($records -join [Environment]::NewLine))
}

function Get-TextFileFingerprint {
    param(
        [string]$Text
    )

    $encoding = New-Object System.Text.UTF8Encoding($false)
    $bytes = $encoding.GetBytes($Text)
    return "FILE|$($bytes.Length)|$(Get-TextSha256 $Text)"
}

function Get-TargetSourceFingerprint {
    param(
        [object]$Target
    )

    if ($Target.PSObject.Properties.Name -contains "fingerprint_mode" -and [string]$Target.fingerprint_mode -eq "portable_config") {
        $retiredConfigKeys = if ($Target.PSObject.Properties.Name -contains 'retired_config_keys') { @($Target.retired_config_keys) } else { @() }
        return Get-PortableConfigContractFingerprint -Path ([string]$Target.source_path) -PortableSourcePath ([string]$Target.source_path) -RetiredConfigKeys $retiredConfigKeys
    }
    if ($Target.PSObject.Properties.Name -contains "source_text" -and $null -ne $Target.source_text) {
        return Get-TextFileFingerprint ([string]$Target.source_text)
    }
    return Get-PathFingerprint ([string]$Target.source_path)
}

function Get-TargetInstalledContractFingerprint {
    param(
        [object]$Target
    )

    if ($Target.PSObject.Properties.Name -contains "fingerprint_mode" -and [string]$Target.fingerprint_mode -eq "portable_config") {
        $retiredConfigKeys = if ($Target.PSObject.Properties.Name -contains 'retired_config_keys') { @($Target.retired_config_keys) } else { @() }
        return Get-PortableConfigContractFingerprint -Path ([string]$Target.installed_path) -PortableSourcePath ([string]$Target.source_path) -RetiredConfigKeys $retiredConfigKeys
    }
    return Get-PathFingerprint ([string]$Target.installed_path) -IncludeProjectOnlyArtifacts
}

function Get-ExpectedStagedFingerprint {
    param(
        [object]$Target
    )

    if ($Target.PSObject.Properties.Name -contains "source_text" -and $null -ne $Target.source_text) {
        return Get-TextFileFingerprint ([string]$Target.source_text)
    }
    return Get-TargetSourceFingerprint $Target
}

function Get-BundleFingerprint {
    param(
        [object[]]$Targets,
        [ValidateSet("source", "installed")]
        [string]$Side
    )

    $records = @($Targets | Sort-Object relative_path | ForEach-Object {
        $fingerprint = if ($Side -eq "source") {
            Get-TargetSourceFingerprint $_
        }
        else {
            Get-TargetInstalledContractFingerprint $_
        }
        "$($_.relative_path)|$fingerprint"
    })
    return Get-TextSha256 ($records -join [Environment]::NewLine)
}

function Get-FullInstalledBundleFingerprint {
    param(
        [object[]]$Targets
    )

    $records = @($Targets | Sort-Object relative_path | ForEach-Object {
        "$($_.relative_path)|$(Get-PathFingerprint $_.installed_path -IncludeProjectOnlyArtifacts)"
    })
    return Get-TextSha256 ($records -join [Environment]::NewLine)
}

function Get-RetiredManagedChangeTargets {
    param(
        [object[]]$Targets
    )

    $changes = New-Object 'System.Collections.Generic.List[object]'
    foreach ($target in @($Targets)) {
        if (-not (Test-Path -LiteralPath $target.installed_path)) {
            continue
        }
        $item = Get-Item -LiteralPath $target.installed_path -Force
        if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw "Refusing to retire a managed reparse point: $($target.relative_path)"
        }
        $actualKind = if ($item.PSIsContainer) { 'directory' } else { 'file' }
        if ($actualKind -ne [string]$target.kind) {
            throw "Retired managed path has unexpected kind: $($target.relative_path) (expected $($target.kind), found $actualKind)"
        }
        $null = Get-PathFingerprint -Path $item.FullName -IncludeProjectOnlyArtifacts
        $changes.Add([pscustomobject]@{
            relative_path = [string]$target.relative_path
            source_path = $null
            source_text = $null
            installed_path = [string]$target.installed_path
            kind = [string]$target.kind
            desired_state = "absent"
        })
    }
    return $changes.ToArray()
}

function Get-IncrementalChangeTargets {
    param(
        [object[]]$Targets
    )

    $changes = New-Object 'System.Collections.Generic.List[object]'
    foreach ($target in @($Targets)) {
        if ([string]$target.kind -eq "file") {
            if (Test-Path -LiteralPath $target.installed_path -PathType Container) {
                throw "Managed file target is occupied by a directory: $($target.relative_path)"
            }
            if ((Get-TargetInstalledContractFingerprint $target) -eq (Get-TargetSourceFingerprint $target)) {
                continue
            }
            $change = [ordered]@{
                relative_path = [string]$target.relative_path
                source_path = [string]$target.source_path
                source_text = if ($target.PSObject.Properties.Name -contains "source_text") { $target.source_text } else { $null }
                installed_path = [string]$target.installed_path
                kind = "file"
                desired_state = "present"
            }
            if ($target.PSObject.Properties.Name -contains "fingerprint_mode") {
                $change.fingerprint_mode = [string]$target.fingerprint_mode
            }
            $changes.Add([pscustomobject]$change)
            continue
        }

        if ([string]$target.kind -ne "directory") {
            throw "Unsupported incremental target kind: $($target.kind)"
        }
        if (Test-Path -LiteralPath $target.installed_path -PathType Leaf) {
            throw "Managed directory target is occupied by a file: $($target.relative_path)"
        }

        $sourceRoot = (Get-Item -LiteralPath $target.source_path -Force).FullName.TrimEnd('\')
        $sourceFiles = @{}
        foreach ($file in @(Get-AgentBasePayloadFiles -Root $sourceRoot)) {
            $relativeFile = $file.FullName.Substring($sourceRoot.Length + 1).Replace('\', '/')
            $sourceFiles[$relativeFile] = $file
        }

        $installedRoot = [IO.Path]::GetFullPath([string]$target.installed_path).TrimEnd('\')
        $installedFiles = @{}
        if (Test-Path -LiteralPath $installedRoot -PathType Container) {
            foreach ($file in @(Get-AgentBasePayloadFiles -Root $installedRoot -IncludeProjectOnlyArtifacts)) {
                $relativeFile = $file.FullName.Substring($installedRoot.Length + 1).Replace('\', '/')
                $installedFiles[$relativeFile] = $file
            }
        }

        $relativeFiles = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
        foreach ($relativeFile in @($sourceFiles.Keys)) { $null = $relativeFiles.Add([string]$relativeFile) }
        foreach ($relativeFile in @($installedFiles.Keys)) { $null = $relativeFiles.Add([string]$relativeFile) }
        foreach ($relativeFile in @($relativeFiles | Sort-Object)) {
            $hasSource = $sourceFiles.ContainsKey($relativeFile)
            $hasInstalled = $installedFiles.ContainsKey($relativeFile)
            if ($hasSource -and $hasInstalled -and
                (Get-PathFingerprint $sourceFiles[$relativeFile].FullName) -eq (Get-PathFingerprint $installedFiles[$relativeFile].FullName)) {
                continue
            }

            $relativePath = (([string]$target.relative_path).TrimEnd([char[]]@('\', '/')) + '\' + $relativeFile.Replace('/', '\'))
            $installedPath = Join-Path $installedRoot $relativeFile.Replace('/', '\')
            Assert-ChildPath -Root $installedRoot -Path $installedPath -Label "Incremental managed file"
            $changes.Add([pscustomobject]@{
                relative_path = $relativePath
                source_path = if ($hasSource) { [string]$sourceFiles[$relativeFile].FullName } else { $null }
                source_text = $null
                installed_path = $installedPath
                kind = "file"
                desired_state = if ($hasSource) { "present" } else { "absent" }
            })
        }
    }
    return $changes.ToArray()
}

function Remove-EmptyManagedProjectOnlyDirectories {
    param(
        [object[]]$Targets
    )

    foreach ($target in @($Targets | Where-Object { [string]$_.kind -eq "directory" })) {
        $installedRoot = [IO.Path]::GetFullPath([string]$target.installed_path).TrimEnd('\')
        if (-not (Test-Path -LiteralPath $installedRoot -PathType Container)) {
            continue
        }
        $directories = @(Get-ChildItem -LiteralPath $installedRoot -Recurse -Force -Directory | Sort-Object { $_.FullName.Length } -Descending)
        foreach ($directory in $directories) {
            $relativeDirectory = $directory.FullName.Substring($installedRoot.Length + 1).Replace('\', '/')
            if (-not (Test-AgentBaseProjectOnlyArtifact -RelativePath ($relativeDirectory + "/.agentbase-directory-probe"))) {
                continue
            }
            if ($null -ne (Get-ChildItem -LiteralPath $directory.FullName -Force | Select-Object -First 1)) {
                continue
            }
            Assert-ChildPath -Root $installedRoot -Path $directory.FullName -Label "Empty project-only payload directory"
            Remove-Item -LiteralPath $directory.FullName -Force
        }
    }
}

function Write-Utf8NoBomFile {
    param(
        [string]$Path,
        [string]$Text
    )

    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [IO.File]::WriteAllText($Path, $Text, $utf8NoBom)
}

function Write-JsonFile {
    param(
        [string]$Path,
        [object]$Value
    )

    $json = $Value | ConvertTo-Json -Depth 10
    Write-Utf8NoBomFile -Path $Path -Text ($json + [Environment]::NewLine)
}

function Get-LatestDeploymentManifest {
    param(
        [string]$InstallRoot,
        [ValidateSet("DirectCompatibility", "Plugin")]
        [string]$DeliveryMode = "DirectCompatibility",
        [bool]$PortableSettingsInstalled = $false,
        [switch]$IgnoreDeploymentScope,
        [int]$MinimumSchemaVersion = 1,
        [string[]]$SelectedAssetIds
    )

    $backupsRoot = Join-Path $InstallRoot "backups"
    if (-not (Test-Path -LiteralPath $backupsRoot -PathType Container)) {
        return $null
    }

    foreach ($backupDirectory in @(Get-ChildItem -LiteralPath $backupsRoot -Directory -Filter "AgentBase-*" -Force | Sort-Object Name -Descending | Select-Object -First 200)) {
        if (($backupDirectory.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            continue
        }
        $manifestPath = Join-Path $backupDirectory.FullName "manifest.json"
        if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
            continue
        }
        $manifestItem = Get-Item -LiteralPath $manifestPath -Force
        if (($manifestItem.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            continue
        }
        try {
            $manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
        }
        catch {
            continue
        }
        $schemaVersion = [int]$manifest.schema_version
        $manifestState = [string]$manifest.state
        $isLegacyPublishedManifest = @(1, 2, 3, 4, 5, 6, 7) -contains $schemaVersion -and $manifestState -eq 'published'
        $isDeploymentManifest = @(8, 9) -contains $schemaVersion -and $manifestState -eq 'deployed'
        if (-not $isLegacyPublishedManifest -and -not $isDeploymentManifest) {
            continue
        }
        if ([int]$manifest.schema_version -lt $MinimumSchemaVersion) {
            continue
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath([string]$manifest.codex_root), [IO.Path]::GetFullPath($InstallRoot), [StringComparison]::OrdinalIgnoreCase)) {
            continue
        }
        $manifestMode = if ($manifest.PSObject.Properties.Name -contains "skill_delivery_mode") {
            [string]$manifest.skill_delivery_mode
        }
        else {
            "DirectCompatibility"
        }
        if (-not $IgnoreDeploymentScope -and
            ($manifestMode -ne $DeliveryMode -or [bool]$manifest.portable_settings_installed -ne $PortableSettingsInstalled)) {
            continue
        }
        if (-not $IgnoreDeploymentScope) {
            $manifestIds = if ($manifest.PSObject.Properties.Name -contains 'managed_asset_ids') { @($manifest.managed_asset_ids) } else { @() }
            if ((@($manifestIds | Sort-Object) -join '|') -cne (@($SelectedAssetIds | Sort-Object) -join '|')) { continue }
        }
        return [pscustomobject]@{
            path = $manifestItem.FullName
            document = $manifest
        }
    }
    return $null
}

function Get-PluginModeDirectCompatibilityConflicts {
    param(
        [string]$InstallRoot,
        [object[]]$RequiredSkills
    )

    $conflicts = New-Object 'System.Collections.Generic.List[string]'
    foreach ($skill in @($RequiredSkills)) {
        $relativePath = "skills\$([string]$skill)"
        if (Test-Path -LiteralPath (Join-Path (Join-Path $InstallRoot $relativePath) "SKILL.md") -PathType Leaf) {
            $conflicts.Add($relativePath)
        }
    }

    $hooksPath = Join-Path $InstallRoot "hooks.json"
    if (Test-Path -LiteralPath $hooksPath -PathType Leaf) {
        $hooksItem = Get-Item -LiteralPath $hooksPath -Force
        if (($hooksItem.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            $conflicts.Add("hooks.json (unverified reparse point)")
        }
        else {
            try {
                $hooksDocument = Get-Content -LiteralPath $hooksPath -Raw -Encoding UTF8 | ConvertFrom-Json
                $hasAgentBaseHook = $false
                if ($hooksDocument.PSObject.Properties.Name -contains "hooks") {
                    foreach ($eventProperty in @($hooksDocument.hooks.PSObject.Properties)) {
                        foreach ($group in @($eventProperty.Value)) {
                            foreach ($handler in @($group.hooks)) {
                                foreach ($commandProperty in @("command", "commandWindows")) {
                                    if ($handler.PSObject.Properties.Name -contains $commandProperty) {
                                        $commandText = [string]$handler.$commandProperty
                                        if ($commandText -match '(?i)(codex-event-logger|codex-qq-hook)') {
                                            $hasAgentBaseHook = $true
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if ($hasAgentBaseHook) {
                    $conflicts.Add("hooks.json (AgentBase direct hook)")
                }
            }
            catch {
                # Plugin delivery does not own unrelated global hooks. An unreadable file is
                # handled by the host; it is not evidence of an AgentBase direct-hook conflict.
            }
        }
    }
    return @($conflicts)
}

function Get-ReversedArray {
    param(
        [object]$Values
    )

    [object[]]$items = @($Values | ForEach-Object { $_ })
    [Array]::Reverse($items)
    return $items
}

function Set-ObjectProperty {
    param(
        [object]$Object,
        [string]$Name,
        [object]$Value
    )

    if ($Object -is [Collections.IDictionary]) {
        $Object[$Name] = $Value
        return
    }
    if ($Object.PSObject.Properties.Name -contains $Name) {
        $Object.$Name = $Value
        return
    }
    $Object | Add-Member -MemberType NoteProperty -Name $Name -Value $Value
}

function Test-PortableConfigSource {
    param(
        [string]$Path
    )

    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "Portable Codex config is missing: $Path"
    }

    $actualLines = @(Get-Content -LiteralPath $Path -Encoding UTF8 | ForEach-Object { $_.Trim() } | Where-Object {
        -not [string]::IsNullOrWhiteSpace($_) -and -not $_.StartsWith('#')
    })
    $developerInstructionLines = @($actualLines | Where-Object { $_ -match '^developer_instructions\s*=' })
    # The line-based merge owner supports one unescaped basic string here.
    # Instruction semantics remain owned by global/config.toml.
    if ($developerInstructionLines.Count -ne 1 -or
        $developerInstructionLines[0] -notmatch '^developer_instructions = "([^"\\\r\n]+)"$' -or
        [string]::IsNullOrWhiteSpace($Matches[1])) {
        throw 'Portable developer_instructions must be one nonempty, single-line basic string without escapes'
    }

    $expectedLines = @(
        'model_reasoning_summary = "none"'
        'model_verbosity = "low"'
        'personality = "pragmatic"'
        'approval_policy = "never"'
        'sandbox_mode = "danger-full-access"'
        'web_search = "live"'
        'service_tier = "default"'
        'project_doc_max_bytes = 65536'
        $developerInstructionLines[0]
        '[agents]'
        'enabled = true'
        'max_concurrent_threads_per_session = 8'
        'default_subagent_model = "gpt-5.6-luna"'
        'default_subagent_reasoning_effort = "medium"'
        '[features]'
        'hooks = true'
        'js_repl = false'
        '[desktop]'
        'conversationDetailMode = "STEPS_COMMANDS"'
        'followUpQueueMode = "queue"'
        'notifications-turn-mode = "always"'
        'ambient-suggestions-enabled = false'
        'show-context-window-usage = true'
        'enabled-reasoning-efforts = ["low", "medium", "high", "xhigh", "ultra", "max"]'
    )
    $unexpected = @($actualLines | Where-Object { $expectedLines -notcontains $_ })
    if ($unexpected.Count -gt 0) {
        throw "Portable Codex config contains an unreviewed line: $($unexpected[0])"
    }
    $missing = @($expectedLines | Where-Object { $actualLines -notcontains $_ })
    if ($missing.Count -gt 0) {
        throw "Portable Codex config is missing a required line: $($missing[0])"
    }
    $duplicates = @($actualLines | Group-Object | Where-Object { $_.Count -gt 1 })
    if ($duplicates.Count -gt 0) {
        throw "Portable Codex config contains a duplicate line: $($duplicates[0].Name)"
    }
    if (($actualLines -join [Environment]::NewLine) -ne ($expectedLines -join [Environment]::NewLine)) {
        throw "Portable Codex config structure or setting order differs from the reviewed contract"
    }

    $raw = Get-Content -LiteralPath $Path -Raw -Encoding UTF8
    $payload = $actualLines -join [Environment]::NewLine
    if ($payload -match '(?i)([a-z]:[\\/]|\\\\|https?://|api[_-]?key|password|secret|credential|trusted_hash|notify\s*=|mcp_servers|projects|marketplaces|plugins|shell_environment_policy|\[skills\]|\[hooks\])') {
        throw "Portable Codex config contains machine state, a machine path, or a sensitive setting"
    }
    if ($raw -match '(?i)([a-z]:[\\/]|\\\\|https?://|api[_-]?key\s*=|password\s*=|secret\s*=|credential\s*=|trusted_hash\s*=)') {
        throw "Portable Codex config comments contain a machine path or sensitive assignment"
    }
}

function Test-HooksTemplateSource {
    param(
        [string]$Path
    )

    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "Portable hooks template is missing: $Path"
    }
    $raw = Get-Content -LiteralPath $Path -Raw -Encoding UTF8
    try {
        $document = $raw | ConvertFrom-Json
    }
    catch {
        throw "Portable hooks template is not valid JSON: $($_.Exception.Message)"
    }
    if ($raw -match '(?i)([a-z]:\\\\|https?://|api[_-]?key|password|secret|credential|trusted_hash)') {
        throw "Portable hooks template contains a machine path or a sensitive setting"
    }
    $placeholderCount = [regex]::Matches($raw, '\{\{CODEX_ROOT\}\}').Count
    if ($placeholderCount -ne 14) {
        throw "Portable hooks template must contain exactly 14 Codex-root placeholders; found $placeholderCount"
    }

    $expectedEvents = @("PostToolUse", "PreToolUse", "SessionStart", "Stop", "UserPromptSubmit")
    $actualEvents = @($document.hooks.PSObject.Properties.Name | Sort-Object)
    if (($actualEvents -join '|') -ne ($expectedEvents -join '|')) {
        throw "Portable hooks template contains an unexpected event set: $($actualEvents -join ', ')"
    }
    $expectedHandlerCounts = @{
        UserPromptSubmit = 1
        Stop = 2
        PreToolUse = 1
        PostToolUse = 1
        SessionStart = 1
    }
    $eventLoggerCommand = 'pwsh.exe -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "{{CODEX_ROOT}}\skills\codex-event-logger\scripts\codex_event_logger.ps1"'
    $qqCommand = 'pwsh.exe -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "{{CODEX_ROOT}}\skills\codex-qq-hook\scripts\codex_stop_qq_notify.ps1" -CodexRoot "{{CODEX_ROOT}}"'
    $reasoningHookCommand = 'pwsh.exe -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "{{CODEX_ROOT}}\skills\reasoning-governor\scripts\reasoning-governor.ps1" -Hook'
    $expectedCommands = @{
        UserPromptSubmit = @($eventLoggerCommand)
        Stop = @($eventLoggerCommand, $qqCommand)
        PreToolUse = @($eventLoggerCommand)
        PostToolUse = @($eventLoggerCommand)
        SessionStart = @($reasoningHookCommand)
    }
    foreach ($eventName in $expectedEvents) {
        $groups = @($document.hooks.$eventName)
        if ($groups.Count -ne 1) {
            throw "Portable hooks template must contain one matcher group for $eventName"
        }
        $handlers = @($groups[0].hooks)
        if ($handlers.Count -ne $expectedHandlerCounts[$eventName]) {
            throw "Portable hooks template contains an unexpected handler count for $eventName"
        }
        if ($eventName -eq "SessionStart" -and [string]$groups[0].matcher -ne "startup|resume|clear|compact") {
            throw "Portable SessionStart hook must cover startup, resume, clear, and compact"
        }
        foreach ($handler in $handlers) {
            if ([string]$handler.type -ne "command") {
                throw "Portable hooks template supports command handlers only"
            }
            if ($expectedCommands[$eventName] -notcontains [string]$handler.command -or [string]$handler.commandWindows -ne [string]$handler.command) {
                throw "Portable hooks template contains an unreviewed command for $eventName"
            }
            if ($eventName -eq "SessionStart" -and ([int]$handler.timeout -ne 8 -or [int]$handler.additionalContextLimit -ne 32)) {
                throw "Portable SessionStart hook must keep its bounded timeout and context limit"
            }
        }
    }
}

function Get-ResolvedHooksText {
    param(
        [string]$TemplatePath,
        [string]$InstallRoot
    )

    $raw = Get-Content -LiteralPath $TemplatePath -Raw -Encoding UTF8
    $jsonEscapedRoot = $InstallRoot.Replace('\', '\\')
    $resolved = $raw.Replace('{{CODEX_ROOT}}', $jsonEscapedRoot)
    if ($resolved.Contains('{{CODEX_ROOT}}')) {
        throw "Portable hooks template contains an unresolved Codex-root placeholder"
    }
    try {
        $null = $resolved | ConvertFrom-Json
    }
    catch {
        throw "Resolved portable hooks are not valid JSON: $($_.Exception.Message)"
    }
    if (-not $resolved.EndsWith([Environment]::NewLine)) {
        $resolved += [Environment]::NewLine
    }
    return $resolved
}

function Select-ManagedAssetSource {
    param([object]$Source, [string[]]$Ids, [object]$PreviousManifest)

    if ($null -eq $Ids -or @($Ids).Count -eq 0) { return $Source }
    if ($null -eq $PreviousManifest -or
        [string]$PreviousManifest.managed_asset_lifecycle_sha256 -ne [string]$Source.managed_asset_lifecycle.sha256) {
        throw 'ManagedAssetId requires an existing deployment with the same managed-asset lifecycle; deploy lifecycle changes separately'
    }
    $selectedIds = @($Ids | Sort-Object -Unique)
    foreach ($id in $selectedIds) {
        if ([string]::IsNullOrWhiteSpace($id) -or @($Source.targets | Where-Object { $_.lifecycle_id -ceq $id }).Count -ne 1) {
            throw "ManagedAssetId is not a present path in the selected delivery/settings scope: $id"
        }
    }
    $Source.targets = @($Source.targets | Where-Object { $selectedIds -ccontains $_.lifecycle_id })
    # Partial deployments cannot introduce retirements or reissue unselected config provenance.
    $Source.retired_path_targets = @()
    if ($selectedIds -notcontains 'settings:config') {
        $Source.retired_config_units = @()
        $Source.retired_config_diagnostics = @()
    }
    $receiptIds = @($selectedIds)
    if ($selectedIds -contains 'settings:config') {
        $receiptIds += @($Source.managed_asset_lifecycle_receipt_units | Where-Object { $_.kind -eq 'config_key' } | ForEach-Object { $_.id })
    }
    $Source.managed_asset_lifecycle_receipt_units = @(
        @($PreviousManifest.managed_asset_units | Where-Object { $receiptIds -notcontains $_.id }) +
        @($Source.managed_asset_lifecycle_receipt_units | Where-Object { $receiptIds -contains $_.id })
    )
    $Source.portable_agent_names = @($Source.portable_agent_names | Where-Object { $selectedIds -contains "agent:$_" })
    $Source.skills_managed = @($Source.targets | Where-Object { $_.lifecycle_id -like 'skill:*' }).Count -gt 0
    $Source.hooks_managed = $selectedIds -contains 'settings:hooks'
    $Source.portable_settings_sha256 = if ($selectedIds -contains 'settings:config' -or $selectedIds -contains 'settings:hooks' -or $Source.portable_agent_names.Count -gt 0) {
        Get-BundleFingerprint -Targets @($Source.targets | Where-Object { $_.lifecycle_id -like 'settings:*' -or $_.lifecycle_id -like 'agent:*' }) -Side source
    } else { $null }
    return $Source
}

function Get-ValidatedSource {
    param(
        [string]$Root,
        [string]$InstallRoot,
        [bool]$IncludePortableSettings,
        [bool]$ValidatePortableSettings,
        [ValidateSet("DirectCompatibility", "Plugin")]
        [string]$DeliveryMode,
        [object]$PreviousManifest
    )

    & (Join-Path $Root "development\skill-routing\validate_contract.ps1") -ProjectRoot $Root | Out-Null
    $portableConfigPath = Join-Path $Root "global\config.toml"
    $hooksTemplatePath = Join-Path $Root "global\hooks.template.json"
    $portableAgentsPath = Join-Path $Root "global\agents"
    $portableSourcesInScope = $IncludePortableSettings -or $ValidatePortableSettings
    $portableAgentFiles = @()
    $portableSettingsRecords = @()
    $currentConfigUnits = @()
    if ($portableSourcesInScope) {
        Test-PortableConfigSource -Path $portableConfigPath
        $portableConfigText = Get-Content -LiteralPath $portableConfigPath -Raw -Encoding UTF8
        $currentConfigUnits = @(Get-PortableConfigManagedUnits -PortableText $portableConfigText)
        $portableAgentFiles = @(Get-ValidatedPortableAgentSources -Path $portableAgentsPath)
        $portableSettingsRecords += "global/config.toml|$(Get-PathFingerprint $portableConfigPath)"
        foreach ($portableAgentFile in $portableAgentFiles) {
            $portableSettingsRecords += "global/agents/$($portableAgentFile.Name)|$(Get-PathFingerprint $portableAgentFile.FullName)"
        }
        if ($DeliveryMode -eq 'DirectCompatibility') {
            Test-HooksTemplateSource -Path $hooksTemplatePath
            $portableSettingsRecords += "global/hooks.template.json|$(Get-PathFingerprint $hooksTemplatePath)"
        }
    }
    $portableSettingsFingerprint = if ($portableSettingsRecords.Count -eq 0) {
        $null
    }
    else {
        Get-TextSha256 ($portableSettingsRecords -join [Environment]::NewLine)
    }

    $contract = Get-Content -LiteralPath (Join-Path $Root "development\skill-routing\trigger-cases.json") -Raw -Encoding UTF8 | ConvertFrom-Json
    $potentialTargets = New-Object 'System.Collections.Generic.List[object]'
    $potentialTargets.Add([pscustomobject]@{
        lifecycle_id = 'global:agents-md'
        relative_path = 'AGENTS.md'
        source_path = Join-Path $Root 'global\AGENTS.md'
        target_kind = 'file'
        delivery_modes = @('DirectCompatibility', 'Plugin')
        requires_portable_settings = $false
        role = 'plain'
    })
    foreach ($skill in @($contract.required_skills)) {
        $potentialTargets.Add([pscustomobject]@{
            lifecycle_id = "skill:$([string]$skill)"
            relative_path = "skills\$([string]$skill)"
            source_path = Join-Path (Join-Path $Root 'skills') ([string]$skill)
            target_kind = 'directory'
            delivery_modes = @('DirectCompatibility')
            requires_portable_settings = $false
            role = 'plain'
        })
    }
    if ($portableSourcesInScope) {
        $potentialTargets.Add([pscustomobject]@{
            lifecycle_id = 'settings:config'
            relative_path = 'config.toml'
            source_path = $portableConfigPath
            target_kind = 'file'
            delivery_modes = @('DirectCompatibility', 'Plugin')
            requires_portable_settings = $true
            role = 'portable_config'
        })
        if ($DeliveryMode -eq 'DirectCompatibility') {
            $potentialTargets.Add([pscustomobject]@{
                lifecycle_id = 'settings:hooks'
                relative_path = 'hooks.json'
                source_path = $hooksTemplatePath
                target_kind = 'file'
                delivery_modes = @('DirectCompatibility')
                requires_portable_settings = $true
                role = 'hooks'
            })
        }
        foreach ($portableAgentFile in $portableAgentFiles) {
            $potentialTargets.Add([pscustomobject]@{
                lifecycle_id = "agent:$($portableAgentFile.BaseName)"
                relative_path = "agents\$($portableAgentFile.Name)"
                source_path = $portableAgentFile.FullName
                target_kind = 'file'
                delivery_modes = @('DirectCompatibility', 'Plugin')
                requires_portable_settings = $true
                role = 'plain'
            })
        }
    }

    $currentPathUnits = @($potentialTargets | ForEach-Object {
        [pscustomobject]@{
            id = [string]$_.lifecycle_id
            kind = 'path'
            relative_path = [string]$_.relative_path
            path_kind = [string]$_.target_kind
            delivery_modes = @($_.delivery_modes)
            requires_portable_settings = [bool]$_.requires_portable_settings
        }
    })
    $lifecyclePath = Join-Path $Root 'development\codex-deployment\managed_asset_lifecycle.json'
    $lifecycle = Get-ManagedAssetLifecycleContract -Path $lifecyclePath -CurrentPathUnits $currentPathUnits -CurrentConfigUnits $currentConfigUnits -PreviousManifest $PreviousManifest -DeliveryMode $DeliveryMode -IncludePortableSettings $portableSourcesInScope
    $retiredPathUnits = @(Get-SelectedRetiredManagedPathUnits -Contract $lifecycle -DeliveryMode $DeliveryMode -IncludePortableSettings $IncludePortableSettings)
    $retiredConfigUnits = @(Get-SelectedRetiredManagedConfigUnits -Contract $lifecycle -DeliveryMode $DeliveryMode -IncludePortableSettings $IncludePortableSettings)
    $retiredConfigDiagnostics = if (-not [string]::IsNullOrWhiteSpace($InstallRoot) -and $IncludePortableSettings) {
        @(Get-RetiredPortableConfigKeyDiagnostics -InstalledPath (Join-Path $InstallRoot 'config.toml') -RetiredConfigKeys $retiredConfigUnits -PreviousManifest $PreviousManifest)
    }
    else {
        @()
    }

    $targets = New-Object 'System.Collections.Generic.List[object]'
    foreach ($potential in @($potentialTargets | Where-Object {
        @($_.delivery_modes) -contains $DeliveryMode -and
        (-not [bool]$_.requires_portable_settings -or $IncludePortableSettings)
    })) {
        if ([string]::IsNullOrWhiteSpace($InstallRoot) -and [bool]$potential.requires_portable_settings) {
            throw 'InstallRoot is required when portable settings are selected'
        }
        $installedPath = if ([string]::IsNullOrWhiteSpace($InstallRoot)) { $null } else { Join-Path $InstallRoot ([string]$potential.relative_path) }
        $target = [ordered]@{
            lifecycle_id = [string]$potential.lifecycle_id
            relative_path = [string]$potential.relative_path
            source_path = [string]$potential.source_path
            source_text = $null
            installed_path = $installedPath
            kind = [string]$potential.target_kind
        }
        if ([string]$potential.role -eq 'portable_config') {
            $target.source_text = Get-MergedPortableConfigText -PortableSourcePath $portableConfigPath -InstalledPath $installedPath -RetiredConfigKeys $retiredConfigUnits
            $target.fingerprint_mode = 'portable_config'
            $target.retired_config_keys = @($retiredConfigUnits)
        }
        elseif ([string]$potential.role -eq 'hooks') {
            $target.source_text = Get-ResolvedHooksText -TemplatePath $hooksTemplatePath -InstallRoot $InstallRoot
        }
        $targets.Add([pscustomobject]$target)
    }
    $retiredPathTargets = @($retiredPathUnits | ForEach-Object {
        $installedPath = if ([string]::IsNullOrWhiteSpace($InstallRoot)) { $null } else { Join-Path $InstallRoot ([string]$_.relative_path) }
        if ($null -ne $installedPath) {
            Assert-ChildPath -Root $InstallRoot -Path $installedPath -Label 'Retired managed path'
        }
        [pscustomobject]@{
            lifecycle_id = [string]$_.id
            relative_path = [string]$_.relative_path
            source_path = $null
            source_text = $null
            installed_path = $installedPath
            kind = [string]$_.path_kind
            desired_state = 'absent'
        }
    })
    $lifecycleReceiptUnits = @(Get-ManagedAssetLifecycleReceiptUnits -Contract $lifecycle -CurrentConfigUnits $currentConfigUnits -PreviousManifest $PreviousManifest -DeliveryMode $DeliveryMode -IncludePortableSettings $IncludePortableSettings)

    return [pscustomobject]@{
        contract = $contract
        targets = $targets.ToArray()
        portable_settings_sha256 = $portableSettingsFingerprint
        portable_config_path = $portableConfigPath
        hooks_template_path = $hooksTemplatePath
        portable_agents_path = $portableAgentsPath
        portable_agent_names = @($portableAgentFiles.BaseName)
        managed_asset_lifecycle = $lifecycle
        managed_asset_lifecycle_receipt_units = @($lifecycleReceiptUnits)
        retired_path_targets = @($retiredPathTargets)
        retired_config_units = @($retiredConfigUnits)
        retired_config_diagnostics = @($retiredConfigDiagnostics)
        skill_delivery_mode = $DeliveryMode
        skills_managed = $DeliveryMode -eq "DirectCompatibility"
        hooks_managed = $IncludePortableSettings -and $DeliveryMode -eq "DirectCompatibility"
    }
}

function Resolve-CodexRoot {
    param(
        [string]$RequestedRoot,
        [bool]$Create
    )

    if ([string]::IsNullOrWhiteSpace($RequestedRoot)) {
        throw "CodexRoot must be supplied explicitly for $Action"
    }
    $fullPath = [IO.Path]::GetFullPath($RequestedRoot)
    if (-not (Test-Path -LiteralPath $fullPath)) {
        if (-not $Create) {
            throw "CodexRoot does not exist: $fullPath"
        }
        $parent = Split-Path -Parent $fullPath
        if (-not (Test-Path -LiteralPath $parent -PathType Container)) {
            throw "CodexRoot parent must already exist: $parent"
        }
        New-Item -ItemType Directory -Path $fullPath | Out-Null
    }
    $item = Get-Item -LiteralPath $fullPath -Force
    if (-not $item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "CodexRoot must be a real directory, not a file or reparse point: $fullPath"
    }
    return $item.FullName
}

function Test-DeploymentSandboxRoot {
    param([string]$Root, [string]$InstallRoot)
    $sandboxRoot = [IO.Path]::GetFullPath((Join-Path $Root 'development\codex-deployment\sandbox')).TrimEnd('\') + '\'
    $candidate = [IO.Path]::GetFullPath($InstallRoot)
    $candidate.StartsWith($sandboxRoot, [StringComparison]::OrdinalIgnoreCase)
}

function Get-SrcqRuntimePreflight {
    param(
        [string]$Root,
        [bool]$Required
    )
    try {
        $installer = Join-Path $Root 'tools\srcq\scripts\install-srcq.ps1'
        if (-not (Test-Path -LiteralPath $installer -PathType Leaf)) {
            throw "srcq installer status entry is missing: $installer"
        }
        $cargoManifest = Join-Path $Root 'tools\srcq\Cargo.toml'
        $cargoText = Get-Content -LiteralPath $cargoManifest -Raw -Encoding UTF8
        $workspacePackage = [regex]::Match($cargoText, '(?ms)^\[workspace\.package\]\s*$(.*?)(?=^\[|\z)')
        $versionMatch = if ($workspacePackage.Success) { [regex]::Match($workspacePackage.Groups[1].Value, '(?m)^version\s*=\s*"([^"]+)"\s*$') } else { $null }
        if ($null -eq $versionMatch -or -not $versionMatch.Success) {
            throw "Cannot read the expected srcq workspace version"
        }
        $expectedVersion = $versionMatch.Groups[1].Value

        $statusText = @(& $installer Status -View Machine 2>&1)
        $statusExit = $LASTEXITCODE
        $status = $null
        try { $status = ($statusText -join [Environment]::NewLine) | ConvertFrom-Json } catch { }
        if ($statusExit -ne 0 -or $null -eq $status -or -not [bool]$status.ready) {
            $detail = if ($null -ne $status -and -not [string]::IsNullOrWhiteSpace([string]$status.error)) { [string]$status.error } else { $statusText -join ' ' }
            throw "srcq runtime is not ready: $detail. Run tools\srcq\scripts\install-srcq.ps1 Install with the current validated archive, then retry."
        }
        if ([string]$status.version -ne $expectedVersion -or [string]$status.binaryVersion -ne "srcq $expectedVersion") {
            throw "srcq runtime version does not match project version $expectedVersion"
        }
        if ([string]$status.path.backend -ne 'User' -or -not [bool]$status.pathReady -or [int]$status.pathEntryCount -ne 1) {
            throw "srcq runtime must have exactly one installer-managed user PATH entry"
        }
        $binary = [IO.Path]::GetFullPath([string]$status.binary)
        $doctorText = @(& $binary doctor 2>&1)
        if ($LASTEXITCODE -ne 0) {
            throw "srcq doctor failed: $($doctorText -join ' ')"
        }
        $sccDoctorText = @(& $binary query scc doctor --output machine 2>&1)
        $sccDoctorExit = $LASTEXITCODE
        $sccDoctorDocument = $sccDoctorText -join [Environment]::NewLine
        $sccVersionMatch = [regex]::Match($sccDoctorDocument, '(?m)^"observed_version": (?<value>"(?:[^"\\]|\\.)*")\s*$')
        $sccObservedVersion = if ($sccVersionMatch.Success) {
            try { [string]($sccVersionMatch.Groups['value'].Value | ConvertFrom-Json) } catch { $null }
        } else { $null }
        if ($sccDoctorExit -ne 0 -or
            $sccDoctorDocument -notmatch '(?m)^\s+"schema": "sgy\.query\.doctor/v1"\s*$' -or
            $sccDoctorDocument -notmatch '(?m)^\s+"backend": "scc"\s*$' -or
            $sccDoctorDocument -notmatch '(?m)^\s+"ok": true\s*$' -or
            $sccObservedVersion -notmatch '^scc version \d+\.\d+\.\d+') {
            throw "srcq scc doctor failed: $($sccDoctorText -join ' '). Run development\codex-deployment\bootstrap_windows.ps1 -Action Install, restart the Codex desktop host if PATH changed, then retry."
        }
        return [pscustomobject]@{
            in_scope = $true
            ready = $true
            version = $expectedVersion
            binary = $binary
            integrity = [string]$status.integrity
            path_entry_count = [int]$status.pathEntryCount
            doctor_ok = $true
            scc_doctor_ok = $true
            scc_version = $sccObservedVersion
        }
    }
    catch {
        if ($Required) { throw }
        return [pscustomobject]@{
            in_scope = $true
            ready = $false
            version = $null
            binary = $null
            integrity = $null
            path_entry_count = 0
            doctor_ok = $false
            scc_doctor_ok = $false
            scc_version = $null
            error = $_.Exception.Message
        }
    }
}

function Get-WorkflowCliRuntimePreflight {
    param(
        [string]$Root,
        [bool]$Required
    )
    try {
        $installer = Join-Path $Root 'tools\workflow-cli\scripts\install-workflow-cli.ps1'
        if (-not (Test-Path -LiteralPath $installer -PathType Leaf)) {
            throw "workflow-cli installer status entry is missing: $installer"
        }
        $versionPath = Join-Path $Root 'tools\workflow-cli\VERSION'
        if (-not (Test-Path -LiteralPath $versionPath -PathType Leaf)) {
            throw "workflow-cli version source is missing: $versionPath"
        }
        $expectedVersion = (Get-Content -LiteralPath $versionPath -Raw -Encoding UTF8).Trim()
        if ([string]::IsNullOrWhiteSpace($expectedVersion)) { throw 'Cannot read the expected workflow-cli version' }

        $statusText = @(& $installer Status -View Machine 2>&1)
        $statusExit = $LASTEXITCODE
        $status = $null
        try { $status = ($statusText -join [Environment]::NewLine) | ConvertFrom-Json } catch { }
        if ($statusExit -ne 0 -or $null -eq $status -or -not [bool]$status.ready) {
            $detail = if ($null -ne $status -and -not [string]::IsNullOrWhiteSpace([string]$status.error)) { [string]$status.error } else { $statusText -join ' ' }
            throw "workflow-cli runtime is not ready: $detail. Run tools\workflow-cli\scripts\install-workflow-cli.ps1 Install with a validated archive, then retry."
        }
        if ([string]$status.version -ne $expectedVersion) { throw "workflow-cli runtime version does not match project version $expectedVersion" }
        $pathBackend = [string]$status.path.backend
        $pathReady = $pathBackend -eq 'User' -and [bool]$status.path.entry
        $pathEntryCount = [int]$status.health.pathCount
        if (-not $pathReady -or $pathEntryCount -ne 1) { throw 'workflow-cli runtime must have exactly one installer-managed user PATH entry' }
        $current = [IO.Path]::GetFullPath([string]$status.health.current)
        foreach ($command in @('workctl', 'taskctl')) {
            $commandPath = Join-Path $current "$command.cmd"
            $versionText = @(& $commandPath --version 2>&1)
            if ($LASTEXITCODE -ne 0 -or @($versionText).Count -ne 1 -or [string]$versionText[0] -ne "$command $expectedVersion") {
                throw "workflow-cli $command version check failed: $($versionText -join ' ')"
            }
        }
        return [pscustomobject]@{
            in_scope = $true
            ready = $true
            version = $expectedVersion
            install_root = [string]$status.installRoot
            current = $current
            path_backend = $pathBackend
            path_entry_count = $pathEntryCount
            workctl_ok = $true
            taskctl_ok = $true
        }
    }
    catch {
        if ($Required) { throw }
        return [pscustomobject]@{
            in_scope = $true
            ready = $false
            version = $null
            install_root = $null
            current = $null
            path_backend = $null
            path_entry_count = 0
            workctl_ok = $false
            taskctl_ok = $false
            error = $_.Exception.Message
        }
    }
}

if ($Action -eq "Validate") {
    $source = Get-ValidatedSource -Root $ProjectRoot -InstallRoot $null -IncludePortableSettings $false -ValidatePortableSettings $true -DeliveryMode $SkillDeliveryMode
    $sourceFingerprint = Get-BundleFingerprint -Targets $source.targets -Side source
    $result = [pscustomobject]@{
        action = "Validate"
        skill_delivery_mode = $SkillDeliveryMode
        source_bundle_sha256 = $sourceFingerprint
        global_bytes = (Get-Item -LiteralPath (Join-Path $ProjectRoot "global\AGENTS.md")).Length
        skill_count = @($source.contract.required_skills).Count
        portable_settings_sha256 = $source.portable_settings_sha256
        portable_config = $source.portable_config_path
        hooks_template = $source.hooks_template_path
        portable_agents = $source.portable_agents_path
        portable_agent_count = @($source.portable_agent_names).Count
        managed_asset_lifecycle = $source.managed_asset_lifecycle.path
        managed_asset_lifecycle_sha256 = $source.managed_asset_lifecycle.sha256
        managed_asset_unit_count = @($source.managed_asset_lifecycle.units).Count
        managed_asset_present_count = @($source.managed_asset_lifecycle.units | Where-Object { [string]$_.state -eq 'present' }).Count
        managed_asset_retired_count = @($source.managed_asset_lifecycle.units | Where-Object { [string]$_.state -eq 'retired' }).Count
        managed_asset_transferred_count = @($source.managed_asset_lifecycle.units | Where-Object { [string]$_.state -eq 'transferred' }).Count
    }
    Set-AgentBaseResultType -Result $result -Kind Validate
    return
}

$CodexRoot = Resolve-CodexRoot -RequestedRoot $CodexRoot -Create ($Action -eq "Deploy")

$mutationLock = $null
if ($Action -in @('Deploy', 'Rollback', 'RestoreOriginal')) {
    $mutationLock = Enter-AgentBaseMutationLock -Root $CodexRoot
}
try {
if ($Action -in @('PreviewRestore', 'RestoreOriginal')) {
    $restoreResult = Invoke-OriginalRestore -Root $CodexRoot -Preview:($Action -eq 'PreviewRestore') -PluginDisabled:$PluginDisabled
    Set-AgentBaseResultType -Result $restoreResult -Kind Restore
    return
}

if ($Action -eq "Status") {
    $originalRecoveryState = 'not_available'
    try {
        $originalRecovery = Read-OriginalState -Root $CodexRoot
        if ($null -ne $originalRecovery) { $originalRecoveryState = [string]$originalRecovery.state }
    } catch { $originalRecoveryState = 'damaged' }
    $deployRecord = Get-LatestDeploymentManifest -InstallRoot $CodexRoot -DeliveryMode $SkillDeliveryMode -PortableSettingsInstalled ([bool]$InstallPortableSettings) -SelectedAssetIds $ManagedAssetId
    $manifest = if ($null -eq $deployRecord) { $null } else { $deployRecord.document }
    $lifecycleDeployRecord = Get-LatestDeploymentManifest -InstallRoot $CodexRoot -IgnoreDeploymentScope -MinimumSchemaVersion 7
    $lifecycleManifest = if ($null -eq $lifecycleDeployRecord) { $null } else { $lifecycleDeployRecord.document }
    $source = Get-ValidatedSource -Root $ProjectRoot -InstallRoot $CodexRoot -IncludePortableSettings ([bool]$InstallPortableSettings) -ValidatePortableSettings ([bool]$InstallPortableSettings) -DeliveryMode $SkillDeliveryMode -PreviousManifest $lifecycleManifest
    $source = Select-ManagedAssetSource -Source $source -Ids $ManagedAssetId -PreviousManifest $lifecycleManifest
    $srcqRuntime = if (Test-DeploymentSandboxRoot -Root $ProjectRoot -InstallRoot $CodexRoot) {
        [pscustomobject]@{ in_scope = $false; ready = $null; version = $null; binary = $null; integrity = $null; path_entry_count = 0; doctor_ok = $null; scc_doctor_ok = $null; scc_version = $null }
    } else {
        Get-SrcqRuntimePreflight -Root $ProjectRoot -Required $false
    }
    $workflowCliRuntime = if (Test-DeploymentSandboxRoot -Root $ProjectRoot -InstallRoot $CodexRoot) {
        [pscustomobject]@{ in_scope = $false; ready = $null; version = $null; install_root = $null; current = $null; path_backend = $null; path_entry_count = 0; workctl_ok = $null; taskctl_ok = $null }
    } else {
        Get-WorkflowCliRuntimePreflight -Root $ProjectRoot -Required $false
    }
    $sourceFingerprint = Get-BundleFingerprint -Targets $source.targets -Side source
    $installedFingerprint = Get-BundleFingerprint -Targets $source.targets -Side installed
    $installedFullFingerprint = Get-FullInstalledBundleFingerprint -Targets $source.targets
    $retiredManagedTargets = @(Get-RetiredManagedChangeTargets -Targets $source.retired_path_targets)
    $retiredConfigDiagnostics = @($source.retired_config_diagnostics)
    $retiredConfigModified = @($retiredConfigDiagnostics | Where-Object { [string]$_.status -eq 'modified' })
    $retiredConfigUnverifiable = @($retiredConfigDiagnostics | Where-Object { [string]$_.status -eq 'unverifiable' })
    $directCompatibilityConflicts = if ($SkillDeliveryMode -eq "Plugin") {
        @(Get-PluginModeDirectCompatibilityConflicts -InstallRoot $CodexRoot -RequiredSkills @($source.contract.required_skills))
    }
    else {
        @()
    }
    $pluginModeReady = $SkillDeliveryMode -ne "Plugin" -or $directCompatibilityConflicts.Count -eq 0
    $manifestMatchesSource = $null -ne $manifest -and [string]$manifest.source_bundle_sha256 -eq $sourceFingerprint
    $manifestInstalledContractFingerprint = if ($null -ne $manifest -and $manifest.PSObject.Properties.Name -contains "installed_contract_bundle_sha256") {
        [string]$manifest.installed_contract_bundle_sha256
    }
    elseif ($null -ne $manifest) {
        [string]$manifest.installed_bundle_sha256
    }
    else {
        $null
    }
    $manifestMatchesInstalled = $null -ne $manifest -and $manifestInstalledContractFingerprint -eq $installedFingerprint
    $manifestLifecycleMatches = $null -ne $manifest -and
        $manifest.PSObject.Properties.Name -contains 'managed_asset_lifecycle_sha256' -and
        [string]$manifest.managed_asset_lifecycle_sha256 -eq [string]$source.managed_asset_lifecycle.sha256
    $installedMatchesSource = $installedFingerprint -eq $sourceFingerprint
    $deploymentGaps = New-Object 'System.Collections.Generic.List[string]'
    if (-not $installedMatchesSource) { $deploymentGaps.Add("installed_payload_differs_from_source") }
    if ($null -eq $manifest) { $deploymentGaps.Add("deployment_manifest_missing") }
    elseif (-not $manifestMatchesSource) { $deploymentGaps.Add("deployment_manifest_source_is_stale") }
    if ($null -ne $manifest -and -not $manifestMatchesInstalled) { $deploymentGaps.Add("installed_payload_differs_from_manifest") }
    if ($null -ne $manifest -and -not $manifestLifecycleMatches) { $deploymentGaps.Add("deployment_manifest_managed_asset_lifecycle_is_stale") }
    if ($retiredManagedTargets.Count -gt 0) { $deploymentGaps.Add("retired_managed_paths_present") }
    if ($retiredConfigDiagnostics.Count -gt 0) { $deploymentGaps.Add('retired_managed_config_keys_present') }
    if ($retiredConfigModified.Count -gt 0) { $deploymentGaps.Add('retired_managed_config_keys_modified') }
    if ($retiredConfigUnverifiable.Count -gt 0) { $deploymentGaps.Add('retired_managed_config_keys_unverifiable') }
    if (-not $pluginModeReady) { $deploymentGaps.Add("plugin_mode_has_direct_compatibility_conflicts") }
    $result = [pscustomobject]@{
        action = "Status"
        codex_root = $CodexRoot
        skill_delivery_mode = $SkillDeliveryMode
        portable_settings_in_scope = [bool]$InstallPortableSettings
        managed_asset_ids = @($ManagedAssetId | Sort-Object -Unique)
        deployment_scope = if (@($ManagedAssetId).Count -gt 0) { 'selected_assets' } else { 'full' }
        source_bundle_sha256 = $sourceFingerprint
        installed_bundle_sha256 = $installedFingerprint
        installed_contract_bundle_sha256 = $installedFingerprint
        installed_full_bundle_sha256 = $installedFullFingerprint
        installed_matches_source = $installedMatchesSource
        latest_deployment_manifest = if ($null -eq $deployRecord) { $null } else { $deployRecord.path }
        manifest_matches_source = $manifestMatchesSource
        manifest_matches_installed = $manifestMatchesInstalled
        manifest_matches_managed_asset_lifecycle = $manifestLifecycleMatches
        managed_asset_lifecycle_sha256 = $source.managed_asset_lifecycle.sha256
        managed_asset_unit_count = @($source.managed_asset_lifecycle.units).Count
        retired_managed_path_present_count = $retiredManagedTargets.Count
        retired_managed_paths_present = @($retiredManagedTargets.relative_path)
        retired_managed_config_key_present_count = $retiredConfigDiagnostics.Count
        retired_managed_config_key_conflict_count = $retiredConfigModified.Count + $retiredConfigUnverifiable.Count
        retired_managed_config_key_conflicts = @($retiredConfigDiagnostics | Where-Object { [string]$_.status -ne 'removable' } | ForEach-Object { "$($_.id):$($_.status)" })
        managed_payload_formally_deployed = $installedMatchesSource -and $manifestMatchesSource -and $manifestMatchesInstalled -and $manifestLifecycleMatches -and $retiredManagedTargets.Count -eq 0 -and $retiredConfigDiagnostics.Count -eq 0 -and $pluginModeReady
        original_recovery_state = $originalRecoveryState
        formal_deployment_gap_count = $deploymentGaps.Count
        formal_deployment_gaps = @($deploymentGaps)
        plugin_installation_in_scope = $SkillDeliveryMode -eq "Plugin"
        plugin_installation_inspected = $false
        plugin_mode_ready = if ($SkillDeliveryMode -eq "Plugin") { $pluginModeReady } else { $null }
        direct_compatibility_conflict_count = $directCompatibilityConflicts.Count
        direct_compatibility_conflicts = @($directCompatibilityConflicts)
        runtime_prerequisite_in_scope = [bool]$srcqRuntime.in_scope
        srcq_runtime_ready = $srcqRuntime.ready
        srcq_version = $srcqRuntime.version
        srcq_binary = $srcqRuntime.binary
        srcq_integrity = $srcqRuntime.integrity
        srcq_path_entry_count = $srcqRuntime.path_entry_count
        srcq_doctor_ok = $srcqRuntime.doctor_ok
        srcq_scc_doctor_ok = $srcqRuntime.scc_doctor_ok
        scc_version = $srcqRuntime.scc_version
        srcq_runtime_error = if ($srcqRuntime.PSObject.Properties.Name -contains 'error') { $srcqRuntime.error } else { $null }
        workflow_cli_runtime_in_scope = [bool]$workflowCliRuntime.in_scope
        workflow_cli_runtime_ready = $workflowCliRuntime.ready
        workflow_cli_version = $workflowCliRuntime.version
        workflow_cli_install_root = $workflowCliRuntime.install_root
        workflow_cli_current = $workflowCliRuntime.current
        workflow_cli_path_backend = $workflowCliRuntime.path_backend
        workflow_cli_path_entry_count = $workflowCliRuntime.path_entry_count
        workflow_cli_workctl_ok = $workflowCliRuntime.workctl_ok
        workflow_cli_taskctl_ok = $workflowCliRuntime.taskctl_ok
        workflow_cli_runtime_error = if ($workflowCliRuntime.PSObject.Properties.Name -contains 'error') { $workflowCliRuntime.error } else { $null }
    }
    Set-AgentBaseResultType -Result $result -Kind Status
    return
}

if ($Action -eq "Deploy") {
    $srcqRuntime = if (Test-DeploymentSandboxRoot -Root $ProjectRoot -InstallRoot $CodexRoot) {
        [pscustomobject]@{ in_scope = $false; ready = $null; version = $null; binary = $null; integrity = $null; path_entry_count = 0; doctor_ok = $null; scc_doctor_ok = $null; scc_version = $null }
    } else {
        Get-SrcqRuntimePreflight -Root $ProjectRoot -Required $true
    }
    $workflowCliRuntime = if (Test-DeploymentSandboxRoot -Root $ProjectRoot -InstallRoot $CodexRoot) {
        [pscustomobject]@{ in_scope = $false; ready = $null; version = $null; install_root = $null; current = $null; path_backend = $null; path_entry_count = 0; workctl_ok = $null; taskctl_ok = $null }
    } else {
        Get-WorkflowCliRuntimePreflight -Root $ProjectRoot -Required $true
    }
    $previousLifecycleRecord = Get-LatestDeploymentManifest -InstallRoot $CodexRoot -IgnoreDeploymentScope -MinimumSchemaVersion 7
    $previousLifecycleManifest = if ($null -eq $previousLifecycleRecord) { $null } else { $previousLifecycleRecord.document }
    $source = Get-ValidatedSource -Root $ProjectRoot -InstallRoot $CodexRoot -IncludePortableSettings ([bool]$InstallPortableSettings) -ValidatePortableSettings ([bool]$InstallPortableSettings) -DeliveryMode $SkillDeliveryMode -PreviousManifest $previousLifecycleManifest
    $source = Select-ManagedAssetSource -Source $source -Ids $ManagedAssetId -PreviousManifest $previousLifecycleManifest
    $retiredConfigBlockingDiagnostics = @($source.retired_config_diagnostics | Where-Object { [string]$_.status -ne 'removable' })
    if ($retiredConfigBlockingDiagnostics.Count -gt 0) {
        $details = @($retiredConfigBlockingDiagnostics | ForEach-Object { "$($_.id):$($_.status)" }) -join ', '
        throw "Retired managed config keys cannot be removed safely. Preserve them by changing the lifecycle state to transferred, or restore the last managed value before retrying. Conflicts: $details"
    }
    if ($SkillDeliveryMode -eq "Plugin") {
        $directCompatibilityConflicts = @(Get-PluginModeDirectCompatibilityConflicts -InstallRoot $CodexRoot -RequiredSkills @($source.contract.required_skills))
        if ($directCompatibilityConflicts.Count -gt 0) {
            throw "Plugin delivery mode requires the direct-compatibility skills and AgentBase global hooks to be removed or rolled back first. Conflicts: $($directCompatibilityConflicts -join ', ')"
        }
    }
    $sourceFingerprint = Get-BundleFingerprint -Targets $source.targets -Side source
    $currentChangeTargets = @(Get-IncrementalChangeTargets -Targets $source.targets)
    $retiredManagedTargets = @(Get-RetiredManagedChangeTargets -Targets $source.retired_path_targets)
    $retiredConfigRemoved = @($source.retired_config_diagnostics | Where-Object { [string]$_.status -eq 'removable' })
    $changeTargets = @((@($currentChangeTargets) + @($retiredManagedTargets)) | Sort-Object relative_path)
    $originalState = Start-OriginalStateCapture -Root $CodexRoot -Changes $changeTargets -Source $source -Policy $OriginalStatePolicy
    $stageRoot = Join-Path $CodexRoot (".agentbase-stage-" + [guid]::NewGuid().ToString("N"))
    Assert-ChildPath -Root $CodexRoot -Path $stageRoot -Label "Stage path"
    New-Item -ItemType Directory -Path $stageRoot -Force | Out-Null

    $backedUp = New-Object 'System.Collections.Generic.List[string]'
    $installed = New-Object 'System.Collections.Generic.List[string]'
    $manifest = $null
    $manifestPath = $null
    try {
        foreach ($target in @($changeTargets | Where-Object { [string]$_.desired_state -eq "present" })) {
            $stagePath = Join-Path $stageRoot $target.relative_path
            $stageParent = Split-Path -Parent $stagePath
            if (-not (Test-Path -LiteralPath $stageParent -PathType Container)) {
                New-Item -ItemType Directory -Path $stageParent -Force | Out-Null
            }
            if ($target.PSObject.Properties.Name -contains "source_text" -and $null -ne $target.source_text) {
                Write-Utf8NoBomFile -Path $stagePath -Text ([string]$target.source_text)
            }
            else {
                Copy-Item -LiteralPath $target.source_path -Destination $stagePath -Force
            }
            if ((Get-PathFingerprint $stagePath) -ne (Get-ExpectedStagedFingerprint $target)) {
                throw "Staged payload hash mismatch: $($target.relative_path)"
            }
        }

        $backupName = "AgentBase-" + (Get-Date -Format "yyyyMMdd-HHmmss") + "-" + [guid]::NewGuid().ToString("N").Substring(0, 8)
        $backupRoot = Join-Path (Join-Path $CodexRoot "backups") $backupName
        Assert-ChildPath -Root $CodexRoot -Path $backupRoot -Label "Backup path"
        New-Item -ItemType Directory -Path (Join-Path $backupRoot "payload") -Force | Out-Null
        $manifestPath = Join-Path $backupRoot "manifest.json"

        $targetStates = @($changeTargets | ForEach-Object {
            [ordered]@{
                relative_path = $_.relative_path
                kind = $_.kind
                desired_state = $_.desired_state
                existed_before = Test-Path -LiteralPath $_.installed_path
                before_fingerprint = Get-PathFingerprint $_.installed_path
            }
        })
        $manifest = [ordered]@{
            schema_version = 9
            state = "prepared"
            created_at_utc = [DateTime]::UtcNow.ToString("o")
            project_root = $ProjectRoot
            codex_root = $CodexRoot
            source_bundle_sha256 = $sourceFingerprint
            skill_delivery_mode = $SkillDeliveryMode
            managed_asset_ids = @($ManagedAssetId | Sort-Object -Unique)
            deployment_scope = if (@($ManagedAssetId).Count -gt 0) { 'selected_assets' } else { 'full' }
            skills_installed = [bool]$source.skills_managed
            hooks_installed = [bool]$source.hooks_managed
            portable_settings_sha256 = $source.portable_settings_sha256
            portable_settings_installed = [bool]$InstallPortableSettings
            portable_agent_names = @($source.portable_agent_names)
            managed_asset_lifecycle_sha256 = $source.managed_asset_lifecycle.sha256
            managed_asset_units = @($source.managed_asset_lifecycle_receipt_units)
            retired_managed_paths_removed = @($retiredManagedTargets.relative_path)
            retired_managed_config_keys_removed = @($retiredConfigRemoved.id)
            srcq_runtime_preflight_in_scope = [bool]$srcqRuntime.in_scope
            srcq_runtime_ready = $srcqRuntime.ready
            srcq_version = $srcqRuntime.version
            srcq_binary = $srcqRuntime.binary
            srcq_integrity = $srcqRuntime.integrity
            srcq_path_entry_count = $srcqRuntime.path_entry_count
            srcq_doctor_ok = $srcqRuntime.doctor_ok
            srcq_scc_doctor_ok = $srcqRuntime.scc_doctor_ok
            scc_version = $srcqRuntime.scc_version
            installed_bundle_sha256 = $null
            installed_contract_bundle_sha256 = $null
            targets = $targetStates
            backed_up_targets = @()
            installed_targets = @()
        }
        Write-JsonFile -Path $manifestPath -Value $manifest

        foreach ($target in $changeTargets) {
            if (Test-Path -LiteralPath $target.installed_path) {
                $backupTarget = Join-Path (Join-Path $backupRoot "payload") $target.relative_path
                $backupParent = Split-Path -Parent $backupTarget
                if (-not (Test-Path -LiteralPath $backupParent -PathType Container)) {
                    New-Item -ItemType Directory -Path $backupParent -Force | Out-Null
                }
                Move-Item -LiteralPath $target.installed_path -Destination $backupTarget
                $backedUp.Add($target.relative_path)
                $manifest.backed_up_targets = $backedUp.ToArray()
                $manifest.state = "backing_up"
                Write-JsonFile -Path $manifestPath -Value $manifest
            }
        }
        Remove-EmptyManagedProjectOnlyDirectories -Targets $source.targets

        $manifest.state = "backed_up"
        Write-JsonFile -Path $manifestPath -Value $manifest
        foreach ($target in @($changeTargets | Where-Object { [string]$_.desired_state -eq "present" })) {
            $stagePath = Join-Path $stageRoot $target.relative_path
            $targetParent = Split-Path -Parent $target.installed_path
            if (-not (Test-Path -LiteralPath $targetParent -PathType Container)) {
                New-Item -ItemType Directory -Path $targetParent -Force | Out-Null
            }
            Move-Item -LiteralPath $stagePath -Destination $target.installed_path
            $installed.Add($target.relative_path)
            $manifest.installed_targets = $installed.ToArray()
            $manifest.state = "installing"
            Write-JsonFile -Path $manifestPath -Value $manifest
        }

        $installedContractFingerprint = Get-BundleFingerprint -Targets $source.targets -Side installed
        if ($installedContractFingerprint -ne $sourceFingerprint) {
            throw "Installed bundle hash does not match the validated source bundle"
        }
        $manifest.installed_bundle_sha256 = Get-FullInstalledBundleFingerprint -Targets $changeTargets
        $manifest.installed_contract_bundle_sha256 = $installedContractFingerprint
        Complete-OriginalStateCapture -Root $CodexRoot -State $originalState -Source $source -Changes $changeTargets
        $manifest.state = "deployed"
        Set-ObjectProperty -Object $manifest -Name "deployed_at_utc" -Value ([DateTime]::UtcNow.ToString("o"))
        Write-JsonFile -Path $manifestPath -Value $manifest
    }
    catch {
        foreach ($relativePath in @(Get-ReversedArray $installed)) {
            $installedTarget = Join-Path $CodexRoot $relativePath
            Assert-ChildPath -Root $CodexRoot -Path $installedTarget -Label "Installed rollback target"
            if (Test-Path -LiteralPath $installedTarget) {
                Remove-Item -LiteralPath $installedTarget -Recurse -Force
            }
        }
        if ($null -ne $manifestPath) {
            $backupRoot = Split-Path -Parent $manifestPath
            foreach ($relativePath in @(Get-ReversedArray $backedUp)) {
                $backupTarget = Join-Path (Join-Path $backupRoot "payload") $relativePath
                $installedTarget = Join-Path $CodexRoot $relativePath
                $installedParent = Split-Path -Parent $installedTarget
                if (-not (Test-Path -LiteralPath $installedParent -PathType Container)) {
                    New-Item -ItemType Directory -Path $installedParent -Force | Out-Null
                }
                if (Test-Path -LiteralPath $backupTarget) {
                    Move-Item -LiteralPath $backupTarget -Destination $installedTarget
                }
            }
            if ($null -ne $manifest) {
                $manifest.state = "restored_after_deploy_failure"
                Set-ObjectProperty -Object $manifest -Name "failure" -Value $_.Exception.Message
                Write-JsonFile -Path $manifestPath -Value $manifest
            }
        }
        throw
    }
    finally {
        if (Test-Path -LiteralPath $stageRoot) {
            Assert-ChildPath -Root $CodexRoot -Path $stageRoot -Label "Stage cleanup path"
            Remove-Item -LiteralPath $stageRoot -Recurse -Force
        }
    }

    $result = [pscustomobject]@{
        action = "Deploy"
        managed_asset_ids = @($ManagedAssetId | Sort-Object -Unique)
        deployment_scope = if (@($ManagedAssetId).Count -gt 0) { 'selected_assets' } else { 'full' }
        codex_root = $CodexRoot
        skill_delivery_mode = $SkillDeliveryMode
        source_bundle_sha256 = $sourceFingerprint
        backup_path = Split-Path -Parent $manifestPath
        mcp_changed = $false
        skills_installed = [bool]$source.skills_managed
        hooks_installed = [bool]$source.hooks_managed
        plugin_installation_managed = $false
        plugin_installation_must_be_verified_separately = $SkillDeliveryMode -eq "Plugin"
        portable_settings_installed = [bool]$InstallPortableSettings
        portable_agent_count = if ($InstallPortableSettings) { @($source.portable_agent_names).Count } else { 0 }
        changed_path_count = $changeTargets.Count
        original_recovery_available = $null -ne $originalState
        original_recovery_path = if ($null -ne $originalState) { Get-OriginalStateRoot $CodexRoot } else { $null }
        managed_contract_count = @($source.targets).Count
        managed_asset_lifecycle_sha256 = $source.managed_asset_lifecycle.sha256
        managed_asset_unit_count = @($source.managed_asset_lifecycle.units).Count
        retired_managed_path_removed_count = $retiredManagedTargets.Count
        retired_managed_paths_removed = @($retiredManagedTargets.relative_path)
        retired_managed_config_key_removed_count = $retiredConfigRemoved.Count
        retired_managed_config_keys_removed = @($retiredConfigRemoved.id)
        runtime_prerequisite_in_scope = [bool]$srcqRuntime.in_scope
        srcq_runtime_ready = $srcqRuntime.ready
        srcq_version = $srcqRuntime.version
        srcq_binary = $srcqRuntime.binary
        srcq_integrity = $srcqRuntime.integrity
        srcq_path_entry_count = $srcqRuntime.path_entry_count
        srcq_doctor_ok = $srcqRuntime.doctor_ok
        srcq_scc_doctor_ok = $srcqRuntime.scc_doctor_ok
        scc_version = $srcqRuntime.scc_version
        workflow_cli_runtime_preflight_in_scope = [bool]$workflowCliRuntime.in_scope
        workflow_cli_runtime_ready = $workflowCliRuntime.ready
        workflow_cli_version = $workflowCliRuntime.version
        workflow_cli_install_root = $workflowCliRuntime.install_root
        workflow_cli_current = $workflowCliRuntime.current
        workflow_cli_path_backend = $workflowCliRuntime.path_backend
        workflow_cli_path_entry_count = $workflowCliRuntime.path_entry_count
        workflow_cli_workctl_ok = $workflowCliRuntime.workctl_ok
        workflow_cli_taskctl_ok = $workflowCliRuntime.taskctl_ok
    }
    Set-AgentBaseResultType -Result $result -Kind Deploy
    return
}

if ([string]::IsNullOrWhiteSpace($BackupPath)) {
    throw "BackupPath is required for Rollback"
}
$BackupPath = (Resolve-Path -LiteralPath $BackupPath).Path
$backupsRoot = Join-Path $CodexRoot "backups"
Assert-ChildPath -Root $backupsRoot -Path $BackupPath -Label "Rollback backup"
$manifestPath = Join-Path $BackupPath "manifest.json"
if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
    throw "Backup manifest is missing: $manifestPath"
}
$manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
$manifestSchemaVersion = [int]$manifest.schema_version
$activeDeploymentState = [string]$manifest.state
$isLegacyPublishedManifest = @(1, 2, 3, 4, 5, 6, 7) -contains $manifestSchemaVersion -and $activeDeploymentState -eq 'published'
$isDeploymentManifest = @(8, 9) -contains $manifestSchemaVersion -and $activeDeploymentState -eq 'deployed'
if (-not $isLegacyPublishedManifest -and -not $isDeploymentManifest) {
    throw "Backup is not in an active deployment state that can be rolled back: $($manifest.state)"
}
if (-not [string]::Equals([IO.Path]::GetFullPath([string]$manifest.codex_root), [IO.Path]::GetFullPath($CodexRoot), [StringComparison]::OrdinalIgnoreCase)) {
    throw "Backup manifest belongs to a different Codex root: $($manifest.codex_root)"
}

$rollbackTargets = @($manifest.targets | ForEach-Object {
    $relativePath = [string]$_.relative_path
    if ([string]::IsNullOrWhiteSpace($relativePath) -or [IO.Path]::IsPathRooted($relativePath) -or @($relativePath -split '[\\/]' | Where-Object { $_ -eq '..' }).Count -gt 0) {
        throw "Backup manifest contains an unsafe target path: $relativePath"
    }
    if (@("file", "directory") -notcontains [string]$_.kind) {
        throw "Backup manifest contains an invalid target kind: $($_.kind)"
    }
    $installedPath = Join-Path $CodexRoot $relativePath
    Assert-ChildPath -Root $CodexRoot -Path $installedPath -Label "Rollback target"
    [pscustomobject]@{
        relative_path = $relativePath
        source_path = $null
        installed_path = $installedPath
        kind = [string]$_.kind
    }
})

$installedFingerprint = Get-BundleFingerprint -Targets $rollbackTargets -Side installed
if (-not $AllowInstalledDrift -and $installedFingerprint -ne [string]$manifest.installed_bundle_sha256) {
    throw "Installed AgentBase files changed after deployment; refusing rollback without -AllowInstalledDrift"
}

$retiredRoot = Join-Path $BackupPath ("retired-" + (Get-Date -Format "yyyyMMdd-HHmmss"))
Assert-ChildPath -Root $BackupPath -Path $retiredRoot -Label "Rollback retired payload"
New-Item -ItemType Directory -Path $retiredRoot | Out-Null
$retired = New-Object 'System.Collections.Generic.List[string]'
$restored = New-Object 'System.Collections.Generic.List[string]'
try {
    $manifest.state = "rolling_back"
    Set-ObjectProperty -Object $manifest -Name "rollback_started_at_utc" -Value ([DateTime]::UtcNow.ToString("o"))
    Write-JsonFile -Path $manifestPath -Value $manifest

    foreach ($target in $rollbackTargets) {
        if (Test-Path -LiteralPath $target.installed_path) {
            $retiredTarget = Join-Path $retiredRoot $target.relative_path
            $retiredParent = Split-Path -Parent $retiredTarget
            if (-not (Test-Path -LiteralPath $retiredParent -PathType Container)) {
                New-Item -ItemType Directory -Path $retiredParent -Force | Out-Null
            }
            Move-Item -LiteralPath $target.installed_path -Destination $retiredTarget
            $retired.Add($target.relative_path)
        }
    }

    foreach ($targetState in @($manifest.targets)) {
        if ([bool]$targetState.existed_before) {
            $backupTarget = Join-Path (Join-Path $BackupPath "payload") ([string]$targetState.relative_path)
            $installedTarget = Join-Path $CodexRoot ([string]$targetState.relative_path)
            $installedParent = Split-Path -Parent $installedTarget
            if (-not (Test-Path -LiteralPath $backupTarget)) {
                throw "Backup payload is missing: $backupTarget"
            }
            if (-not (Test-Path -LiteralPath $installedParent -PathType Container)) {
                New-Item -ItemType Directory -Path $installedParent -Force | Out-Null
            }
            Move-Item -LiteralPath $backupTarget -Destination $installedTarget
            $restored.Add([string]$targetState.relative_path)
        }
    }

    foreach ($targetState in @($manifest.targets)) {
        $installedTarget = Join-Path $CodexRoot ([string]$targetState.relative_path)
        $actualFingerprint = Get-PathFingerprint $installedTarget
        if ($actualFingerprint -ne [string]$targetState.before_fingerprint) {
            throw "Rollback verification failed: $($targetState.relative_path)"
        }
    }

    $manifest.state = "rolled_back"
    Set-ObjectProperty -Object $manifest -Name "rolled_back_at_utc" -Value ([DateTime]::UtcNow.ToString("o"))
    Set-ObjectProperty -Object $manifest -Name "retired_payload" -Value $retiredRoot
    Write-JsonFile -Path $manifestPath -Value $manifest
}
catch {
    foreach ($relativePath in @(Get-ReversedArray $restored)) {
        $installedTarget = Join-Path $CodexRoot $relativePath
        $backupTarget = Join-Path (Join-Path $BackupPath "payload") $relativePath
        $backupParent = Split-Path -Parent $backupTarget
        if (-not (Test-Path -LiteralPath $backupParent -PathType Container)) {
            New-Item -ItemType Directory -Path $backupParent -Force | Out-Null
        }
        if (Test-Path -LiteralPath $installedTarget) {
            Move-Item -LiteralPath $installedTarget -Destination $backupTarget
        }
    }
    foreach ($relativePath in @(Get-ReversedArray $retired)) {
        $retiredTarget = Join-Path $retiredRoot $relativePath
        $installedTarget = Join-Path $CodexRoot $relativePath
        $installedParent = Split-Path -Parent $installedTarget
        if (-not (Test-Path -LiteralPath $installedParent -PathType Container)) {
            New-Item -ItemType Directory -Path $installedParent -Force | Out-Null
        }
        if (Test-Path -LiteralPath $retiredTarget) {
            Move-Item -LiteralPath $retiredTarget -Destination $installedTarget
        }
    }
    $manifest.state = $activeDeploymentState
    Set-ObjectProperty -Object $manifest -Name "rollback_failure" -Value $_.Exception.Message
    Write-JsonFile -Path $manifestPath -Value $manifest
    throw
}

$result = [pscustomobject]@{
    action = "Rollback"
    codex_root = $CodexRoot
    backup_path = $BackupPath
    restored_target_count = $restored.Count
    retired_payload = $retiredRoot
    mcp_changed = $false
}
Set-AgentBaseResultType -Result $result -Kind Rollback
} finally {
    if ($null -ne $mutationLock) { $mutationLock.Dispose() }
}
