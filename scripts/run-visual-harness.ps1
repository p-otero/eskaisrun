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
Add-Type -AssemblyName System.Windows.Forms
$other = New-Object System.Windows.Forms.Form -Property @{ Text = "Another application" }
try {
    $handle = Wait-EskaisRunWindow -Process $process
    Set-EskaisRunForeground -Handle $handle
    Start-Sleep -Milliseconds 900

    $capture = Save-EskaisRunWindowScreenshot -Handle $handle -Path (Join-Path $OutputDir "01-default.png")
    $screenshots += [pscustomobject]@{ Name = "default"; File = "01-default.png"; Width = $capture.Width; Height = $capture.Height }

    # Clipboard History is the first Root Search command. Open it directly so
    # the visual evidence proves it is a dedicated view rather than a root item list.
    Set-EskaisRunForeground -Handle $handle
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

    # Secrets are not part of Root Search; an unmatched query shows the empty state.
    Send-EskaisRunText -Text "vpn"
    Start-Sleep -Milliseconds 250
    $capture = Save-EskaisRunWindowScreenshot -Handle $handle -Path (Join-Path $OutputDir "04-search-no-match.png")
    $screenshots += [pscustomobject]@{ Name = "search-no-match"; File = "04-search-no-match.png"; Width = $capture.Width; Height = $capture.Height }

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

    Send-EskaisRunKey -VirtualKey 0x1B # Escape: close actions
    Start-Sleep -Milliseconds 150

    # M2c: Ctrl+K opens the same Action Panel as Tab.
    Send-EskaisRunChord -VirtualKey 0x4B -Modifiers @(0x11) # Ctrl+K
    Start-Sleep -Milliseconds 250
    $capture = Save-EskaisRunWindowScreenshot -Handle $handle -Path (Join-Path $OutputDir "06b-actions-ctrl-k.png")
    $screenshots += [pscustomobject]@{ Name = "actions-ctrl-k"; File = "06b-actions-ctrl-k.png"; Width = $capture.Width; Height = $capture.Height }

    Send-EskaisRunKey -VirtualKey 0x1B # Escape: close actions
    Start-Sleep -Milliseconds 150

    # M2b: built-in commands are searchable Root Search items next to applications.
    Send-EskaisRunText -Text "clipboard"
    Start-Sleep -Milliseconds 250
    $capture = Save-EskaisRunWindowScreenshot -Handle $handle -Path (Join-Path $OutputDir "07-root-command-search.png")
    $screenshots += [pscustomobject]@{ Name = "root-command-search"; File = "07-root-command-search.png"; Width = $capture.Width; Height = $capture.Height }

    # M2b: configure an alias from the Root Search action panel.
    Send-EskaisRunKey -VirtualKey 0x09 # Tab: open actions
    Send-EskaisRunKey -VirtualKey 0x28 # Down: Set Hotkey
    Send-EskaisRunKey -VirtualKey 0x28 # Down: Set Alias
    Send-EskaisRunKey -VirtualKey 0x0D # Enter: start alias editing
    Send-EskaisRunText -Text "cb"
    Send-EskaisRunKey -VirtualKey 0x0D # Enter: commit alias
    Start-Sleep -Milliseconds 250
    $capture = Save-EskaisRunWindowScreenshot -Handle $handle -Path (Join-Path $OutputDir "08-command-alias.png")
    $screenshots += [pscustomobject]@{ Name = "command-alias"; File = "08-command-alias.png"; Width = $capture.Width; Height = $capture.Height }

    Send-EskaisRunKey -VirtualKey 0x1B # Escape: clear query
    Start-Sleep -Milliseconds 150

    # M2b: configure a global shortcut from the Root Search action panel.
    Send-EskaisRunText -Text "clipboard"
    Send-EskaisRunKey -VirtualKey 0x09 # Tab: open actions
    Send-EskaisRunKey -VirtualKey 0x28 # Down: Set Hotkey
    Send-EskaisRunKey -VirtualKey 0x0D # Enter: start recording
    Send-EskaisRunChord -VirtualKey 0x53 -Modifiers @(0x11, 0x12) # Ctrl+Alt+S
    Start-Sleep -Milliseconds 250
    $capture = Save-EskaisRunWindowScreenshot -Handle $handle -Path (Join-Path $OutputDir "09-command-hotkey.png")
    $screenshots += [pscustomobject]@{ Name = "command-hotkey"; File = "09-command-hotkey.png"; Width = $capture.Width; Height = $capture.Height }

    # The recorded shortcut opens Clipboard History while another application has the focus.
    Hide-EskaisRunWindow -Handle $handle
    $other.Show()
    Set-EskaisRunForeground -Handle $other.Handle
    if ([EskaisRunNative]::GetForegroundWindow() -ne $other.Handle) {
        throw "The test window could not take the focus from the launcher."
    }
    if ([EskaisRunNative]::FindLauncher($process.Id) -ne [IntPtr]::Zero) {
        throw "The launcher is still open, so the shortcut would prove nothing."
    }
    Send-EskaisRunChord -VirtualKey 0x53 -Modifiers @(0x11, 0x12) # Ctrl+Alt+S
    $handle = Wait-EskaisRunWindow -Process $process -TimeoutMs 3000
    Start-Sleep -Milliseconds 250
    if ([EskaisRunNative]::GetForegroundWindow() -ne $handle) {
        throw "The shortcut opened the launcher without giving it the focus."
    }
    $capture = Save-EskaisRunWindowScreenshot -Handle $handle -Path (Join-Path $OutputDir "10-global-shortcut.png")
    $screenshots += [pscustomobject]@{ Name = "global-shortcut"; File = "10-global-shortcut.png"; Width = $capture.Width; Height = $capture.Height }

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
    $other.Dispose()
    if (-not $process.HasExited) {
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
    }
    $process.WaitForExit()
    Remove-Item -LiteralPath $harnessLocalAppData -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host "Visual harness captured $($screenshots.Count) scenarios in '$OutputDir'."
