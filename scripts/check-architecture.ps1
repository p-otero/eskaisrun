$ErrorActionPreference = "Stop"

function Assert-NotContains {
    param(
        [string]$Path,
        [string[]]$Forbidden
    )

    $content = Get-Content -Raw $Path
    foreach ($pattern in $Forbidden) {
        if ($content -match $pattern) {
            throw "Architecture violation in ${Path}: forbidden dependency/pattern '${pattern}'"
        }
    }
}

Assert-NotContains "crates/eskaisrun-core/Cargo.toml" @("gpui", "windows", "rusqlite", "keepass")
Assert-NotContains "crates/eskaisrun-providers/Cargo.toml" @("eskaisrun-app")
Assert-NotContains "crates/eskaisrun-platform/Cargo.toml" @("eskaisrun-app")

Write-Host "Architecture checks passed."
