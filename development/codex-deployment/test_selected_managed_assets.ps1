param([string]$ProjectRoot = (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)))
$ErrorActionPreference = 'Stop'
$ProjectRoot = (Resolve-Path -LiteralPath $ProjectRoot).Path
$manage = Join-Path $PSScriptRoot 'manage_agentbase.ps1'
$sandbox = [IO.Path]::GetFullPath((Join-Path $ProjectRoot 'development/codex-deployment/sandbox')).TrimEnd('\') + '\'
$root = Join-Path $sandbox ('selected-assets-' + [guid]::NewGuid().ToString('N'))
$ids = @('global:agents-md', 'agent:evidence', 'skill:subagent-orchestration', 'skill:source-query')
$succeeded = $false
function Write-Probe([string]$Path, [string]$Text) { [IO.File]::WriteAllText($Path, $Text, [Text.UTF8Encoding]::new($false)) }
function Assert([bool]$Condition, [string]$Message) { if (-not $Condition) { throw $Message } }
try {
    $initial = & $manage -Action Deploy -ProjectRoot $ProjectRoot -CodexRoot $root -InstallPortableSettings -OriginalStatePolicy Skip
    $full = & $manage -Action Status -ProjectRoot $ProjectRoot -CodexRoot $root -InstallPortableSettings
    Assert $full.managed_payload_formally_deployed 'Default full deploy/status compatibility failed'
    Assert (($full | Out-String) -notmatch '(?m)^scope\s*:|^ids\s*:') 'Default status display changed'
    $initialManifestPath = Join-Path $initial.backup_path 'manifest.json'
    $initialManifest = Get-Content -LiteralPath $initialManifestPath -Raw | ConvertFrom-Json
    # Existing schema 9 receipts did not have a selector field.
    $initialManifest.PSObject.Properties.Remove('managed_asset_ids')
    $initialManifest.PSObject.Properties.Remove('deployment_scope')
    Write-Probe $initialManifestPath ($initialManifest | ConvertTo-Json -Depth 20)
    $legacy = & $manage -Action Status -ProjectRoot $ProjectRoot -CodexRoot $root -InstallPortableSettings
    Assert $legacy.managed_payload_formally_deployed 'Legacy unscoped receipt was not recognized'
    $selectedPaths = @('AGENTS.md', 'agents/evidence.toml', 'skills/subagent-orchestration/SKILL.md', 'skills/source-query/SKILL.md')
    foreach ($path in $selectedPaths) { Write-Probe (Join-Path $root $path) "selected previous: $path" }
    $unselected = Join-Path $root 'skills/delivery-workflow/SKILL.md'
    Write-Probe $unselected 'unselected pending candidate'
    $stale = Join-Path $root 'skills/task-table-manager/tests/retain.txt'
    New-Item -ItemType Directory -Path (Split-Path -Parent $stale) -Force | Out-Null
    Write-Probe $stale 'unselected stale project-only file'
    $unselectedHash = (Get-FileHash -LiteralPath $unselected).Hash
    $selected = & $manage -Action Deploy -ProjectRoot $ProjectRoot -CodexRoot $root -InstallPortableSettings -ManagedAssetId $ids
    $manifest = Get-Content -LiteralPath (Join-Path $selected.backup_path 'manifest.json') -Raw | ConvertFrom-Json
    Assert ($selected.changed_path_count -eq 4 -and @($manifest.targets).Count -eq 4) 'Selected deployment touched an unexpected path count'
    Assert (($manifest.managed_asset_ids -join '|') -eq (($ids | Sort-Object) -join '|')) 'Receipt scope differs from selection'
    Assert ((Get-FileHash -LiteralPath $unselected).Hash -eq $unselectedHash -and (Test-Path -LiteralPath $stale)) 'Unselected candidate or stale file was touched'
    Assert (($manifest.managed_asset_units | Sort-Object id | ConvertTo-Json -Depth 20 -Compress) -eq ($initialManifest.managed_asset_units | Sort-Object id | ConvertTo-Json -Depth 20 -Compress)) 'Partial deployment changed unselected lifecycle provenance'
    $partialStatus = & $manage -Action Status -ProjectRoot $ProjectRoot -CodexRoot $root -InstallPortableSettings -ManagedAssetId $ids
    $fullStatus = & $manage -Action Status -ProjectRoot $ProjectRoot -CodexRoot $root -InstallPortableSettings
    Assert ($partialStatus.managed_payload_formally_deployed -and $partialStatus.deployment_scope -eq 'selected_assets') 'Selected status failed'
    foreach ($result in @($selected, $partialStatus)) {
        $display = $result | Out-String -Width 4096
        Assert ($display -match '(?m)^scope\s*:\s*selected_assets' -and $display -match '(?m)^ids\s*:.*agent:evidence.*global:agents-md.*skill:source-query.*skill:subagent-orchestration') 'Partial compact result hid its scope'
    }
    Assert (-not $fullStatus.managed_payload_formally_deployed -and $fullStatus.latest_deployment_manifest -eq $initialManifestPath) 'Full status accepted a partial receipt'
    $otherScope = & $manage -Action Status -ProjectRoot $ProjectRoot -CodexRoot $root -InstallPortableSettings -ManagedAssetId 'global:agents-md'
    Assert ($null -eq $otherScope.latest_deployment_manifest) 'Different selector borrowed a receipt'
    # Unselected post-deploy drift must not block selected rollback.
    Write-Probe $unselected 'unselected later edit'
    & $manage -Action Rollback -ProjectRoot $ProjectRoot -CodexRoot $root -BackupPath $selected.backup_path | Out-Null
    foreach ($path in $selectedPaths) { Assert (([IO.File]::ReadAllText((Join-Path $root $path))) -eq "selected previous: $path") "Rollback failed: $path" }
    Assert (([IO.File]::ReadAllText($unselected)) -eq 'unselected later edit') 'Partial rollback touched an unselected edit'
    $rejected = $false
    try { & $manage -Action Status -ProjectRoot $ProjectRoot -CodexRoot $root -ManagedAssetId 'agent:evidence' | Out-Null } catch { $rejected = $_.Exception.Message -like '*not a present path*' }
    Assert $rejected 'Selector escaped the portable-settings scope'
    $succeeded = $true
    [pscustomobject]@{ tests = 'pass'; selected_assets = 4; unselected_preserved = $true; rollback_scope = $true; legacy_default = $true }
} finally {
    if ($succeeded -and (Test-Path -LiteralPath $root)) {
        if (-not [IO.Path]::GetFullPath($root).StartsWith($sandbox, [StringComparison]::OrdinalIgnoreCase)) { throw 'Unsafe sandbox cleanup path' }
        Remove-Item -LiteralPath $root -Recurse -Force
    } elseif (-not $succeeded) { Write-Warning "Selected deployment sandbox retained: $root" }
}
