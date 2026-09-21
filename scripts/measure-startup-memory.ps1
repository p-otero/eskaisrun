param(
    [Parameter(Mandatory = $true)]
    [string]$ExePath,
    [string]$OutputDir = "artifacts/perf-memory",
    [string]$LocalAppData = "",
    [switch]$ForceIndexRefresh,
    [int]$WarmupSeconds = 12,
    [int]$IdleSeconds = 10,
    [int]$SampleIntervalMs = 250
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "windows-harness.ps1")

if (-not (Test-Path $ExePath)) {
    throw "EskaisRun executable not found at '$ExePath'."
}

New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
Get-Process eskaisrun -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

if (-not $LocalAppData) {
    $LocalAppData = Join-Path ([System.IO.Path]::GetFullPath($OutputDir)) "localappdata"
}
New-Item -ItemType Directory -Force -Path $LocalAppData | Out-Null

$stderrPath = Join-Path $OutputDir "app-stderr.log"
$previousHotkeyMode = [Environment]::GetEnvironmentVariable("ESKAISRUN_HOTKEY_MODE", "Process")
$previousLocalAppData = [Environment]::GetEnvironmentVariable("LOCALAPPDATA", "Process")
$previousForceRefresh = [Environment]::GetEnvironmentVariable(
    "ESKAISRUN_FORCE_APP_INDEX_REFRESH",
    "Process"
)
[Environment]::SetEnvironmentVariable("ESKAISRUN_HOTKEY_MODE", "disabled", "Process")
[Environment]::SetEnvironmentVariable("LOCALAPPDATA", $LocalAppData, "Process")
if ($ForceIndexRefresh) {
    [Environment]::SetEnvironmentVariable("ESKAISRUN_FORCE_APP_INDEX_REFRESH", "1", "Process")
}
else {
    [Environment]::SetEnvironmentVariable("ESKAISRUN_FORCE_APP_INDEX_REFRESH", $null, "Process")
}
try {
    $process = Start-Process `
        -FilePath $ExePath `
        -PassThru `
        -RedirectStandardError $stderrPath `
        -RedirectStandardOutput (Join-Path $OutputDir "app-stdout.log")
}
finally {
    [Environment]::SetEnvironmentVariable("ESKAISRUN_HOTKEY_MODE", $previousHotkeyMode, "Process")
    [Environment]::SetEnvironmentVariable("LOCALAPPDATA", $previousLocalAppData, "Process")
    [Environment]::SetEnvironmentVariable(
        "ESKAISRUN_FORCE_APP_INDEX_REFRESH",
        $previousForceRefresh,
        "Process"
    )
}

function Read-Counters {
    param([Parameter(Mandatory = $true)][System.Diagnostics.Process]$Process)

    $Process.Refresh()
    return [pscustomobject]@{
        WorkingSetMb = [Math]::Round($Process.WorkingSet64 / 1MB, 2)
        WorkingSetPrivateMb = Get-EskaisRunWorkingSetPrivateMb -Process $Process
        CommitMb = [Math]::Round($Process.PrivateMemorySize64 / 1MB, 2)
        CpuSeconds = $Process.TotalProcessorTime.TotalSeconds
    }
}

$samples = @()
try {
    $handle = Wait-EskaisRunWindow -Process $process
    $watch = [System.Diagnostics.Stopwatch]::StartNew()

    $firstSample = $null
    $deadline = $watch.Elapsed.TotalSeconds + $WarmupSeconds
    $previous = Read-Counters -Process $process
    $previousTimestamp = [DateTime]::UtcNow
    while ($watch.Elapsed.TotalSeconds -lt $deadline) {
        Start-Sleep -Milliseconds $SampleIntervalMs
        $now = [DateTime]::UtcNow
        $current = Read-Counters -Process $process
        $elapsed = ($now - $previousTimestamp).TotalSeconds
        $cpuPercent = if ($elapsed -gt 0) {
            (($current.CpuSeconds - $previous.CpuSeconds) / $elapsed / [Environment]::ProcessorCount) * 100
        }
        else { 0 }
        $sample = [pscustomobject]@{
            Seconds = [Math]::Round($watch.Elapsed.TotalSeconds, 2)
            WorkingSetMb = $current.WorkingSetMb
            WorkingSetPrivateMb = $current.WorkingSetPrivateMb
            CommitMb = $current.CommitMb
            CpuPercent = [Math]::Round($cpuPercent, 3)
        }
        if (-not $firstSample) { $firstSample = $sample }
        $samples += $sample
        $previous = $current
        $previousTimestamp = $now
    }

    $plateau = $samples[-1]

    Hide-EskaisRunWindow -Handle $handle
    Start-Sleep -Milliseconds 1500
    $previous = Read-Counters -Process $process
    $previousTimestamp = [DateTime]::UtcNow
    $idleSamples = @()
    for ($i = 0; $i -lt $IdleSeconds; $i++) {
        Start-Sleep -Seconds 1
        $now = [DateTime]::UtcNow
        $current = Read-Counters -Process $process
        $elapsed = ($now - $previousTimestamp).TotalSeconds
        $cpuPercent = if ($elapsed -gt 0) {
            (($current.CpuSeconds - $previous.CpuSeconds) / $elapsed / [Environment]::ProcessorCount) * 100
        }
        else { 0 }
        $idleSamples += $cpuPercent
        $previous = $current
        $previousTimestamp = $now
    }

    $logLines = if (Test-Path $stderrPath) { @(Get-Content $stderrPath) } else { @() }
    $startupLine = $logLines |
        Select-String -Pattern "startup_to_first_render_ms=([0-9.]+)" |
        Select-Object -First 1
    $startupMs = if ($startupLine) { [double]$startupLine.Matches[0].Groups[1].Value } else { $null }
    $cacheHit = [bool]($logLines -match "app_index_cache_hit")
    $refreshLine = $logLines |
        Select-String -Pattern "app_index_refresh_ms=([0-9.]+) applications=(\d+)" |
        Select-Object -First 1
    $refreshMs = if ($refreshLine) { [double]$refreshLine.Matches[0].Groups[1].Value } else { $null }
    $applications = if ($refreshLine) { [int]$refreshLine.Matches[0].Groups[2].Value } else { $null }
    $iconShellMs = 0.0
    $iconBatchMs = 0.0
    $iconRequests = 0
    foreach ($line in $logLines) {
        if ($line -match "icon_batch requested=(\d+) cached=\d+ shell_ms=([0-9.]+)") {
            $iconRequests += [int]$matches[1]
            $iconShellMs += [double]$matches[2]
        }
        if ($line -match "icon_batch .* batch_ms=([0-9.]+)") {
            $iconBatchMs += [double]$matches[1]
        }
    }

    $result = [pscustomobject]@{
        Machine = $env:COMPUTERNAME
        GeneratedAtUtc = [DateTime]::UtcNow.ToString("o")
        LocalAppData = $LocalAppData
        ForcedIndexRefresh = [bool]$ForceIndexRefresh
        StartupToFirstRenderMs = $startupMs
        IndexCacheHit = $cacheHit
        IndexRefreshMs = $refreshMs
        ApplicationsIndexed = $applications
        IconRequests = $iconRequests
        IconShellMs = [Math]::Round($iconShellMs, 3)
        IconBatchMs = [Math]::Round($iconBatchMs, 3)
        FirstSampleWorkingSetMb = $firstSample.WorkingSetMb
        FirstSampleWorkingSetPrivateMb = $firstSample.WorkingSetPrivateMb
        FirstSampleCommitMb = $firstSample.CommitMb
        PlateauWorkingSetMb = $plateau.WorkingSetMb
        PlateauWorkingSetPrivateMb = $plateau.WorkingSetPrivateMb
        PlateauCommitMb = $plateau.CommitMb
        ShellGrowthWorkingSetMb = [Math]::Round($plateau.WorkingSetMb - $firstSample.WorkingSetMb, 2)
        ShellGrowthWorkingSetPrivateMb = [Math]::Round(
            $plateau.WorkingSetPrivateMb - $firstSample.WorkingSetPrivateMb,
            2
        )
        CommitGrowthMb = [Math]::Round($plateau.CommitMb - $firstSample.CommitMb, 2)
        HiddenIdleCpuAvgPercent = [Math]::Round(($idleSamples | Measure-Object -Average).Average, 3)
        HiddenIdleCpuMaxPercent = [Math]::Round(($idleSamples | Measure-Object -Maximum).Maximum, 3)
        Samples = $samples
    }
    $result | ConvertTo-Json -Depth 5 | Set-Content -Path (Join-Path $OutputDir "startup-memory.json") -Encoding UTF8
    $result | ConvertTo-Json -Depth 3
}
finally {
    if (-not $process.HasExited) {
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
    }
    $process.WaitForExit()
}
