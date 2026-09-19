param(
    [int]$Samples = 12,
    [int]$IntervalMs = 500
)

$ErrorActionPreference = "Stop"

$process = Get-Process eskaisrun -ErrorAction Stop | Select-Object -First 1
$readings = @()
$previousCpu = $process.CPU
$previousTimestamp = Get-Date

for ($i = 0; $i -lt $Samples; $i++) {
    Start-Sleep -Milliseconds $IntervalMs
    $process.Refresh()

    $now = Get-Date
    $cpuNow = $process.CPU
    $elapsed = ($now - $previousTimestamp).TotalSeconds
    $cpuPercent = if ($elapsed -gt 0) {
        (($cpuNow - $previousCpu) / $elapsed / [Environment]::ProcessorCount) * 100
    } else {
        0
    }

    $readings += [pscustomobject]@{
        WorkingSetMb = [math]::Round($process.WorkingSet64 / 1MB, 2)
        PrivateMb = [math]::Round($process.PrivateMemorySize64 / 1MB, 2)
        CpuPercent = [math]::Round($cpuPercent, 3)
    }

    $previousCpu = $cpuNow
    $previousTimestamp = $now
}

[pscustomobject]@{
    Pid = $process.Id
    Samples = $Samples
    WorkingSetAvgMb = [math]::Round(($readings.WorkingSetMb | Measure-Object -Average).Average, 2)
    WorkingSetMaxMb = [math]::Round(($readings.WorkingSetMb | Measure-Object -Maximum).Maximum, 2)
    PrivateAvgMb = [math]::Round(($readings.PrivateMb | Measure-Object -Average).Average, 2)
    CpuAvgPercent = [math]::Round(($readings.CpuPercent | Measure-Object -Average).Average, 3)
    CpuMaxPercent = [math]::Round(($readings.CpuPercent | Measure-Object -Maximum).Maximum, 3)
} | Format-List
