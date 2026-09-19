[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [string]$RunnerDirectory,
    [string]$TaskName = "EskaisRun GitHub Runner",
    [switch]$Remove
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($RunnerDirectory)) {
    if (-not [string]::IsNullOrWhiteSpace($env:RUNNER_TEMP)) {
        $workDirectory = Split-Path -Parent $env:RUNNER_TEMP
        $RunnerDirectory = Split-Path -Parent $workDirectory
    }
    else {
        $RunnerDirectory = "C:\actions-runner-eskaisrun"
    }
}

$RunnerDirectory = [System.IO.Path]::GetFullPath($RunnerDirectory)

if ($Remove) {
    $existingTask = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    if ($null -ne $existingTask -and $PSCmdlet.ShouldProcess($TaskName, "Unregister scheduled task")) {
        Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
        Write-Host "Removed scheduled task '$TaskName'."
    }

    return
}

$runCommand = Join-Path $RunnerDirectory "run.cmd"
if (-not (Test-Path -LiteralPath $runCommand -PathType Leaf)) {
    throw "GitHub runner run.cmd was not found at '$runCommand'. Pass -RunnerDirectory with the runner installation directory."
}

$userId = if ([string]::IsNullOrWhiteSpace($env:USERDOMAIN)) {
    $env:USERNAME
}
else {
    "$env:USERDOMAIN\$env:USERNAME"
}

$action = New-ScheduledTaskAction `
    -Execute "$env:SystemRoot\System32\cmd.exe" `
    -Argument ('/d /c "{0}"' -f $runCommand) `
    -WorkingDirectory $RunnerDirectory

$trigger = New-ScheduledTaskTrigger -AtLogOn -User $userId
$principal = New-ScheduledTaskPrincipal `
    -UserId $userId `
    -LogonType Interactive `
    -RunLevel Limited

$settings = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -StartWhenAvailable `
    -MultipleInstances IgnoreNew `
    -RestartCount 3 `
    -RestartInterval (New-TimeSpan -Minutes 1) `
    -ExecutionTimeLimit ([TimeSpan]::Zero)

$task = New-ScheduledTask `
    -Action $action `
    -Trigger $trigger `
    -Principal $principal `
    -Settings $settings `
    -Description "Starts the EskaisRun GitHub Actions runner in the interactive desktop session at user logon."

if ($PSCmdlet.ShouldProcess($TaskName, "Register scheduled task")) {
    Register-ScheduledTask -TaskName $TaskName -InputObject $task -Force | Out-Null
    $registeredTask = Get-ScheduledTask -TaskName $TaskName
    Write-Host "Configured '$TaskName' for '$userId' using '$runCommand'."
    Write-Host "Task state: $($registeredTask.State)"
}
