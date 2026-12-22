param(
    [Parameter(Mandatory = $true)]
    [string]$ExePath,
    [string]$OutputDir = "artifacts/perf",
    [string]$LocalAppData = "",
    [int]$IdleSamples = 12,
    [int]$IdleIntervalMs = 250,
    [int]$ToggleCycles = 100,
    [ValidateSet("Test", "Default")]
    [string]$HotkeyMode = "Test"
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "windows-harness.ps1")

function Get-Percentile {
    param(
        [Parameter(Mandatory = $true)][double[]]$Values,
        [Parameter(Mandatory = $true)][double]$Percentile
    )

    if ($Values.Count -eq 0) {
        return $null
    }

    $sorted = @($Values | Sort-Object)
    $index = [Math]::Max(0, [Math]::Ceiling($Percentile * $sorted.Count) - 1)
    return [Math]::Round([double]$sorted[$index], 3)
}

function Wait-WindowVisibility {
    param(
        [Parameter(Mandatory = $true)][IntPtr]$Handle,
        [Parameter(Mandatory = $true)][bool]$Visible,
        [int]$TimeoutMs = 1000
    )

    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($watch.ElapsedMilliseconds -lt $TimeoutMs) {
        if ((Test-EskaisRunWindowVisible -Handle $Handle) -eq $Visible) {
            return
        }
        Start-Sleep -Milliseconds 1
    }

    throw "Window did not reach visible=$Visible within ${TimeoutMs}ms."
}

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
$stdoutPath = Join-Path $OutputDir "app-stdout.log"
$startupWatch = [System.Diagnostics.Stopwatch]::StartNew()
$previousHotkeyMode = [Environment]::GetEnvironmentVariable("ESKAISRUN_HOTKEY_MODE", "Process")
$previousLocalAppData = [Environment]::GetEnvironmentVariable("LOCALAPPDATA", "Process")
$processHotkeyMode = if ($HotkeyMode -eq "Test") { "test" } else { "default" }
[Environment]::SetEnvironmentVariable("ESKAISRUN_HOTKEY_MODE", $processHotkeyMode, "Process")
[Environment]::SetEnvironmentVariable("LOCALAPPDATA", $LocalAppData, "Process")
try {
    $process = Start-Process `
        -FilePath $ExePath `
        -PassThru `
        -RedirectStandardError $stderrPath `
        -RedirectStandardOutput $stdoutPath
}
finally {
    [Environment]::SetEnvironmentVariable("ESKAISRUN_HOTKEY_MODE", $previousHotkeyMode, "Process")
    [Environment]::SetEnvironmentVariable("LOCALAPPDATA", $previousLocalAppData, "Process")
}

$handle = [IntPtr]::Zero
$processToWindowMs = $null
$readings = @()
$hotkeyLatencies = @()
$privateBeforeTogglesMb = $null
$privateAfterTogglesMb = $null

try {
    $handle = Wait-EskaisRunWindow -Process $process
    Wait-WindowVisibility -Handle $handle -Visible $true -TimeoutMs 10000
    $startupWatch.Stop()
    $processToWindowMs = [Math]::Round($startupWatch.Elapsed.TotalMilliseconds, 3)

    Start-Sleep -Milliseconds 800
    $process.Refresh()
    $previousCpuSeconds = $process.TotalProcessorTime.TotalSeconds
    $previousTimestamp = [DateTime]::UtcNow

    for ($i = 0; $i -lt $IdleSamples; $i++) {
        Start-Sleep -Milliseconds $IdleIntervalMs
        $process.Refresh()

        $now = [DateTime]::UtcNow
        $cpuNowSeconds = $process.TotalProcessorTime.TotalSeconds
        $elapsedSeconds = ($now - $previousTimestamp).TotalSeconds
        $cpuPercent = if ($elapsedSeconds -gt 0) {
            (($cpuNowSeconds - $previousCpuSeconds) / $elapsedSeconds / [Environment]::ProcessorCount) * 100
        }
        else {
            0
        }

        $readings += [pscustomobject]@{
            WorkingSetMb = $process.WorkingSet64 / 1MB
            WorkingSetPrivateMb = Get-EskaisRunWorkingSetPrivateMb -Process $process
            CommitMb = $process.PrivateMemorySize64 / 1MB
            CpuPercent = $cpuPercent
        }

        $previousCpuSeconds = $cpuNowSeconds
        $previousTimestamp = $now
    }

    $process.Refresh()
    $commitBeforeTogglesMb = $process.PrivateMemorySize64 / 1MB
    $workingSetPrivateBeforeTogglesMb = Get-EskaisRunWorkingSetPrivateMb -Process $process

    for ($i = 0; $i -lt $ToggleCycles; $i++) {
        Hide-EskaisRunWindow -Handle $handle
        Wait-WindowVisibility -Handle $handle -Visible $false
        Start-Sleep -Milliseconds 10

        $activationWatch = [System.Diagnostics.Stopwatch]::StartNew()
        if ($HotkeyMode -eq "Test") {
            Send-EskaisRunTestHotkey
        }
        else {
            Send-EskaisRunAltSpace
        }
        $handle = Wait-EskaisRunWindow -Process $process
        Wait-WindowVisibility -Handle $handle -Visible $true
        $activationWatch.Stop()
        $hotkeyLatencies += $activationWatch.Elapsed.TotalMilliseconds

        Start-Sleep -Milliseconds 15
    }

    $process.Refresh()
    $commitAfterTogglesMb = $process.PrivateMemorySize64 / 1MB
    $workingSetPrivateAfterTogglesMb = Get-EskaisRunWorkingSetPrivateMb -Process $process
}
finally {
    if (-not $process.HasExited) {
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
    }
    $process.WaitForExit()
}

$logLines = if (Test-Path $stderrPath) { @(Get-Content $stderrPath) } else { @() }
$internalStartup = $null
$internalHotkey = @()
foreach ($line in $logLines) {
    if ($line -match 'startup_to_first_render_ms=([0-9.]+)') {
        $internalStartup = [double]$matches[1]
    }
    if ($line -match 'activation_to_first_frame_ms=([0-9.]+)') {
        $internalHotkey += [double]$matches[1]
    }
}

$workingSetAvg = ($readings.WorkingSetMb | Measure-Object -Average).Average
$workingSetMax = ($readings.WorkingSetMb | Measure-Object -Maximum).Maximum
$workingSetPrivateAvg = ($readings.WorkingSetPrivateMb | Measure-Object -Average).Average
$commitAvg = ($readings.CommitMb | Measure-Object -Average).Average
$cpuAvg = ($readings.CpuPercent | Measure-Object -Average).Average
$cpuMax = ($readings.CpuPercent | Measure-Object -Maximum).Maximum
$binary = Get-Item $ExePath
$hotkeyP50 = Get-Percentile -Values $hotkeyLatencies -Percentile 0.50
$hotkeyP95 = Get-Percentile -Values $hotkeyLatencies -Percentile 0.95
$hotkeyMax = ($hotkeyLatencies | Measure-Object -Maximum).Maximum
$internalHotkeyP95 = if ($internalHotkey.Count -gt 0) {
    Get-Percentile -Values $internalHotkey -Percentile 0.95
}
else {
    $null
}

$report = [ordered]@{
    runner = $env:RUNNER_NAME
    machine = $env:COMPUTERNAME
    generated_at_utc = [DateTime]::UtcNow.ToString("o")
    hotkey_mode = $HotkeyMode.ToLowerInvariant()
    hotkey_binding = if ($HotkeyMode -eq "Test") { "Alt+F12" } else { "Alt+Space" }
    process_to_window_ms = $processToWindowMs
    internal_startup_to_first_render_ms = if ($null -ne $internalStartup) { [Math]::Round($internalStartup, 3) } else { $null }
    idle = [ordered]@{
        samples = $IdleSamples
        interval_ms = $IdleIntervalMs
        working_set_avg_mb = [Math]::Round($workingSetAvg, 2)
        working_set_max_mb = [Math]::Round($workingSetMax, 2)
        working_set_private_avg_mb = [Math]::Round($workingSetPrivateAvg, 2)
        commit_avg_mb = [Math]::Round($commitAvg, 2)
        cpu_avg_percent = [Math]::Round($cpuAvg, 3)
        cpu_max_percent = [Math]::Round($cpuMax, 3)
    }
    activation = [ordered]@{
        cycles = $ToggleCycles
        input_to_visible_p50_ms = $hotkeyP50
        input_to_visible_p95_ms = $hotkeyP95
        input_to_visible_max_ms = [Math]::Round($hotkeyMax, 3)
        internal_first_frame_p95_ms = $internalHotkeyP95
    }
    stability = [ordered]@{
        working_set_private_before_toggles_mb = [Math]::Round($workingSetPrivateBeforeTogglesMb, 2)
        working_set_private_after_toggles_mb = [Math]::Round($workingSetPrivateAfterTogglesMb, 2)
        working_set_private_growth_mb = [Math]::Round(
            $workingSetPrivateAfterTogglesMb - $workingSetPrivateBeforeTogglesMb,
            2
        )
        commit_before_toggles_mb = [Math]::Round($commitBeforeTogglesMb, 2)
        commit_after_toggles_mb = [Math]::Round($commitAfterTogglesMb, 2)
        commit_growth_mb = [Math]::Round($commitAfterTogglesMb - $commitBeforeTogglesMb, 2)
    }
    binary = [ordered]@{
        size_mb = [Math]::Round($binary.Length / 1MB, 2)
        bytes = $binary.Length
    }
    provisional_budgets = [ordered]@{
        process_to_window_under_150ms = ($processToWindowMs -lt 150)
        idle_private_memory_under_25mb = ($workingSetPrivateAvg -lt 25)
        idle_cpu_under_0_2_percent = ($cpuAvg -lt 0.2)
        hotkey_p95_under_30ms = ($hotkeyP95 -lt 30)
    }
}

$json = $report | ConvertTo-Json -Depth 6
$json | Set-Content -Path (Join-Path $OutputDir "perf.json") -Encoding UTF8
Write-Host $json
