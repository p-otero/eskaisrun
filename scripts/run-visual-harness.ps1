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
# Only one instance can run, and one that is already open belongs to whoever uses this computer.
if (Get-Process eskaisrun -ErrorAction SilentlyContinue) {
    throw "EskaisRun is already running. Quit it from the tray and try again."
}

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

function Save-Scenario {
    param(
        [Parameter(Mandatory = $true)][string]$Number,
        [Parameter(Mandatory = $true)][string]$Name,
        [int]$StableMs = 150
    )

    $file = "$Number-$Name.png"
    $capture = Save-EskaisRunWindowScreenshot -Handle $handle -Path (Join-Path $OutputDir $file) -StableMs $StableMs
    $script:screenshots += [pscustomobject]@{ Name = $Name; File = $file; Width = $capture.Width; Height = $capture.Height }
}

Add-Type -AssemblyName System.Windows.Forms
$other = New-Object System.Windows.Forms.Form -Property @{ Text = "Another application" }
try {
    $handle = Wait-EskaisRunWindow -Process $process
    # The application list and its icons arrive after the first frame.
    Save-Scenario "01" "default" -StableMs 500

    # Clipboard History is the first Root Search command. Open it directly so
    # the visual evidence proves it is a dedicated view rather than a root item list.
    Send-EskaisRunKey -VirtualKey 0x0D # Enter
    Save-Scenario "02" "clipboard-history"

    Send-EskaisRunText -Text "no-match"
    Save-Scenario "03" "clipboard-search"

    Send-EskaisRunKey -VirtualKey 0x1B # Escape: clear Clipboard History query
    Wait-EskaisRunRedraw -Handle $handle -After "clearing the clipboard query"
    Send-EskaisRunKey -VirtualKey 0x1B # Escape: return to Root Search
    Wait-EskaisRunRedraw -Handle $handle -After "returning to Root Search"

    # Secrets are not part of Root Search; an unmatched query shows the empty state.
    Send-EskaisRunText -Text "vpn"
    Save-Scenario "04" "search-no-match"

    Send-EskaisRunKey -VirtualKey 0x1B # Escape: clear query
    Wait-EskaisRunRedraw -Handle $handle -After "clearing the query"
    Send-EskaisRunKey -VirtualKey 0x28 # Down: select second result
    Save-Scenario "05" "selection"

    Send-EskaisRunKey -VirtualKey 0x09 # Tab: open actions
    Save-Scenario "06" "actions"

    Send-EskaisRunKey -VirtualKey 0x1B # Escape: close actions
    Wait-EskaisRunRedraw -Handle $handle -After "closing the actions"

    # M2c: Ctrl+K opens the same Action Panel as Tab.
    Send-EskaisRunChord -VirtualKey 0x4B -Modifiers @(0x11) # Ctrl+K
    Save-Scenario "06b" "actions-ctrl-k"

    Send-EskaisRunKey -VirtualKey 0x1B # Escape: close actions
    Wait-EskaisRunRedraw -Handle $handle -After "closing the actions"

    # M2b: built-in commands are searchable Root Search items next to applications.
    Send-EskaisRunText -Text "clipboard"
    Save-Scenario "07" "root-command-search"

    # M2b: configure an alias from the Root Search action panel.
    Send-EskaisRunKey -VirtualKey 0x09 # Tab: open actions
    Send-EskaisRunKey -VirtualKey 0x28 # Down: Set Hotkey
    Send-EskaisRunKey -VirtualKey 0x28 # Down: Set Alias
    Send-EskaisRunKey -VirtualKey 0x0D # Enter: start alias editing
    Wait-EskaisRunRedraw -Handle $handle -After "starting to edit the alias"
    Send-EskaisRunText -Text "cb"
    Send-EskaisRunKey -VirtualKey 0x0D # Enter: commit alias
    Save-Scenario "08" "command-alias"

    Send-EskaisRunKey -VirtualKey 0x1B # Escape: clear query
    Wait-EskaisRunRedraw -Handle $handle -After "clearing the query"

    # M2b: configure a global shortcut from the Root Search action panel.
    Send-EskaisRunText -Text "clipboard"
    Wait-EskaisRunRedraw -Handle $handle -After "searching for the command"
    Send-EskaisRunKey -VirtualKey 0x09 # Tab: open actions
    Send-EskaisRunKey -VirtualKey 0x28 # Down: Set Hotkey
    Send-EskaisRunKey -VirtualKey 0x0D # Enter: start recording
    Wait-EskaisRunRedraw -Handle $handle -After "starting to record the shortcut"
    Send-EskaisRunChord -VirtualKey 0x53 -Modifiers @(0x11, 0x12) # Ctrl+Alt+S
    Save-Scenario "09" "command-hotkey"

    # Without the Windows Search service, as on CI machines, the view says so.
    Send-EskaisRunKey -VirtualKey 0x1B # Escape: clear query
    Wait-EskaisRunRedraw -Handle $handle -After "clearing the query"
    Send-EskaisRunText -Text "search files"
    Wait-EskaisRunRedraw -Handle $handle -After "searching for the command"
    Send-EskaisRunKey -VirtualKey 0x0D # Enter
    Save-Scenario "10" "search-files"
    Send-EskaisRunText -Text "report"
    Save-Scenario "11" "search-files-query"

    # Settings opens from any view, and gives the launcher another shortcut.
    Send-EskaisRunChord -VirtualKey 0xBC -Modifiers @(0x11) # Ctrl+,
    Wait-EskaisRunRedraw -Handle $handle -After "opening Settings"
    Send-EskaisRunKey -VirtualKey 0x0D # Enter: record the shortcut of the launcher
    Wait-EskaisRunRedraw -Handle $handle -After "starting to record the shortcut"
    Send-EskaisRunChord -VirtualKey 0x4C -Modifiers @(0x11, 0x12) # Ctrl+Alt+L
    Save-Scenario "12" "settings"

    # A snippet is written, saved and listed.
    Send-EskaisRunKey -VirtualKey 0x1B # Escape: return to Root Search
    Wait-EskaisRunRedraw -Handle $handle -After "returning to Root Search"
    Send-EskaisRunKey -VirtualKey 0x1B # Escape: clear the query it kept
    Wait-EskaisRunRedraw -Handle $handle -After "clearing the query"
    Send-EskaisRunText -Text "snippets"
    Wait-EskaisRunRedraw -Handle $handle -After "searching for the command"
    Send-EskaisRunKey -VirtualKey 0x0D # Enter
    Wait-EskaisRunRedraw -Handle $handle -After "opening Snippets"
    Send-EskaisRunChord -VirtualKey 0x4E -Modifiers @(0x11) # Ctrl+N
    Wait-EskaisRunRedraw -Handle $handle -After "opening the snippet editor"
    Send-EskaisRunText -Text "signature"
    Send-EskaisRunKey -VirtualKey 0x09 # Tab: go to the text
    Send-EskaisRunText -Text "best regards"
    Send-EskaisRunKey -VirtualKey 0x0D # Enter: new line
    Send-EskaisRunText -Text "ana"
    Save-Scenario "13" "snippet-editor"
    Send-EskaisRunChord -VirtualKey 0x0D -Modifiers @(0x11) # Ctrl+Enter
    Save-Scenario "14" "snippets"

    # The recorded shortcut opens Clipboard History while another application has the focus.
    Hide-EskaisRunWindow -Handle $handle
    Wait-EskaisRunHidden -Process $process
    $other.Show()
    Set-EskaisRunForeground -Handle $other.Handle
    Send-EskaisRunChord -VirtualKey 0x53 -Modifiers @(0x11, 0x12) # Ctrl+Alt+S
    $handle = Wait-EskaisRunWindow -Process $process
    Wait-EskaisRunFocus -Handle $handle
    Save-Scenario "15" "global-shortcut"

    # Behind another window, the shortcut brings the launcher back. In front, it closes it.
    Set-EskaisRunForeground -Handle $other.Handle
    Send-EskaisRunChord -VirtualKey 0x53 -Modifiers @(0x11, 0x12) # Ctrl+Alt+S
    Wait-EskaisRunFocus -Handle (Wait-EskaisRunWindow -Process $process)
    Send-EskaisRunChord -VirtualKey 0x53 -Modifiers @(0x11, 0x12) # Ctrl+Alt+S
    Wait-EskaisRunHidden -Process $process

    # The shortcut chosen in Settings opens and closes the launcher.
    Send-EskaisRunChord -VirtualKey 0x4C -Modifiers @(0x11, 0x12) # Ctrl+Alt+L
    Wait-EskaisRunFocus -Handle (Wait-EskaisRunWindow -Process $process)
    Send-EskaisRunChord -VirtualKey 0x4C -Modifiers @(0x11, 0x12) # Ctrl+Alt+L
    Wait-EskaisRunHidden -Process $process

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
