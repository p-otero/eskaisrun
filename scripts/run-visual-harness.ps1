param(
    [Parameter(Mandatory = $true)]
    [string]$ExePath,
    [string]$OutputDir = "artifacts/visual"
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "windows-harness.ps1")

if (-not (Test-Path $ExePath)) {
    throw "EskaisRun executable not found at '$ExePath'."
}

New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
Get-Process eskaisrun -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

$stderrPath = Join-Path $OutputDir "app-stderr.log"
$stdoutPath = Join-Path $OutputDir "app-stdout.log"
$previousHotkeyMode = [Environment]::GetEnvironmentVariable("ESKAISRUN_HOTKEY_MODE", "Process")
$previousLocalAppData = [Environment]::GetEnvironmentVariable("LOCALAPPDATA", "Process")
$harnessLocalAppData = Join-Path ([System.IO.Path]::GetFullPath($OutputDir)) "localappdata"
New-Item -ItemType Directory -Force -Path $harnessLocalAppData | Out-Null

[Environment]::SetEnvironmentVariable("ESKAISRUN_HOTKEY_MODE", "disabled", "Process")
[Environment]::SetEnvironmentVariable("LOCALAPPDATA", $harnessLocalAppData, "Process")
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

$screenshots = @()
try {
    $handle = Wait-EskaisRunWindow -Process $process
    Set-EskaisRunForeground -Handle $handle
    Start-Sleep -Milliseconds 350

    $capture = Save-EskaisRunWindowScreenshot -Handle $handle -Path (Join-Path $OutputDir "01-default.png")
    $screenshots += [pscustomobject]@{ Name = "default"; File = "01-default.png"; Width = $capture.Width; Height = $capture.Height }

    # Clipboard History is the first Root Search command. Open it directly so
    # the visual evidence proves it is a dedicated view rather than a root item list.
    Send-EskaisRunKey -VirtualKey 0x0D # Enter
    Start-Sleep -Milliseconds 250
    $capture = Save-EskaisRunWindowScreenshot -Handle $handle -Path (Join-Path $OutputDir "02-clipboard-history.png")
    $screenshots += [pscustomobject]@{ Name = "clipboard-history"; File = "02-clipboard-history.png"; Width = $capture.Width; Height = $capture.Height }

    Send-EskaisRunText -Text "no-match"
    Start-Sleep -Milliseconds 200
    $capture = Save-EskaisRunWindowScreenshot -Handle $handle -Path (Join-Path $OutputDir "03-clipboard-search.png")
    $screenshots += [pscustomobject]@{ Name = "clipboard-search"; File = "03-clipboard-search.png"; Width = $capture.Width; Height = $capture.Height }

    Send-EskaisRunKey -VirtualKey 0x1B # Escape: clear Clipboard History query
    Start-Sleep -Milliseconds 150
    Send-EskaisRunKey -VirtualKey 0x1B # Escape: return to Root Search
    Start-Sleep -Milliseconds 200

    Send-EskaisRunText -Text "vpn"
    Start-Sleep -Milliseconds 250
    $capture = Save-EskaisRunWindowScreenshot -Handle $handle -Path (Join-Path $OutputDir "04-search-vpn.png")
    $screenshots += [pscustomobject]@{ Name = "search-vpn"; File = "04-search-vpn.png"; Width = $capture.Width; Height = $capture.Height }

    Send-EskaisRunKey -VirtualKey 0x1B # Escape: clear query
    Start-Sleep -Milliseconds 200
    Send-EskaisRunKey -VirtualKey 0x28 # Down: select second result
    Start-Sleep -Milliseconds 200
    $capture = Save-EskaisRunWindowScreenshot -Handle $handle -Path (Join-Path $OutputDir "05-selection.png")
    $screenshots += [pscustomobject]@{ Name = "selection"; File = "05-selection.png"; Width = $capture.Width; Height = $capture.Height }

    Send-EskaisRunKey -VirtualKey 0x09 # Tab: open actions
    Start-Sleep -Milliseconds 250
    $capture = Save-EskaisRunWindowScreenshot -Handle $handle -Path (Join-Path $OutputDir "06-actions.png")
    $screenshots += [pscustomobject]@{ Name = "actions"; File = "06-actions.png"; Width = $capture.Width; Height = $capture.Height }

    [pscustomobject]@{
        Runner = $env:RUNNER_NAME
        Machine = $env:COMPUTERNAME
        GeneratedAtUtc = [DateTime]::UtcNow.ToString("o")
        ProcessId = $process.Id
        HotkeyMode = "disabled"
        Screenshots = $screenshots
    } | ConvertTo-Json -Depth 5 | Set-Content -Path (Join-Path $OutputDir "manifest.json") -Encoding UTF8
}
finally {
    if (-not $process.HasExited) {
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
    }
    $process.WaitForExit()
    Remove-Item -LiteralPath $harnessLocalAppData -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host "Visual harness captured $($screenshots.Count) scenarios in '$OutputDir'."
