[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Exe
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) {
    throw "Executable not found: $Exe"
}

$stream = [System.IO.File]::OpenRead($Exe)
try {
    $reader = New-Object System.IO.BinaryReader($stream)
    $stream.Position = 0x3C
    $peOffset = $reader.ReadInt32()
    $stream.Position = $peOffset + 0x5C
    $subsystem = $reader.ReadUInt16()
}
finally {
    $stream.Dispose()
}

# IMAGE_SUBSYSTEM_WINDOWS_GUI = 2. The console subsystem (3) would flash a
# terminal window on every launch, which the product explicitly avoids.
if ($subsystem -ne 2) {
    throw "Expected GUI subsystem (2) for $Exe but found $subsystem"
}

Write-Host "GUI subsystem verified for $Exe"
