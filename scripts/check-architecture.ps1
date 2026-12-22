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

Assert-NotContains "crates/eskaisrun-core/Cargo.toml" @("rune", "windows", "rusqlite", "keepass")
Assert-NotContains "crates/eskaisrun-providers/Cargo.toml" @("eskaisrun-app", "rune", "windows-sys", "windows =", "windows-strings")
Assert-NotContains "crates/eskaisrun-platform/Cargo.toml" @("eskaisrun-app", "rune", "rusqlite")
Assert-NotContains "crates/eskaisrun-app/Cargo.toml" @("rusqlite", "windows-sys")

# Source-level boundaries target actual imports/qualified paths rather than
# comments/documentation mentioning a technology name.
foreach ($file in @("launcher.rs", "view.rs")) {
    Assert-NotContains "crates/eskaisrun-app/src/$file" @(
        "(?m)^\s*use\s+rusqlite",
        "rusqlite::",
        "(?m)^\s*use\s+windows_sys",
        "windows_sys::",
        "windows::Win32"
    )
}
Assert-NotContains "crates/eskaisrun-providers/src/clipboard.rs" @(
    "(?m)^\s*use\s+rune",
    "rune::",
    "(?m)^\s*use\s+windows_sys",
    "windows_sys::"
)
Assert-NotContains "crates/eskaisrun-providers/src/applications.rs" @(
    "(?m)^\s*use\s+rune",
    "rune::",
    "(?m)^\s*use\s+windows",
    "windows::Win32"
)
Assert-NotContains "crates/eskaisrun-providers/src/root_search.rs" @(
    "(?m)^\s*use\s+rune",
    "rune::",
    "(?m)^\s*use\s+windows",
    "windows::Win32"
)
Assert-NotContains "crates/eskaisrun-platform/src/windows.rs" @(
    "(?m)^\s*use\s+rune",
    "rune::",
    "(?m)^\s*use\s+rusqlite",
    "rusqlite::"
)
Assert-NotContains "crates/eskaisrun-platform/src/windows/clipboard.rs" @(
    "(?m)^\s*use\s+rune",
    "rune::",
    "(?m)^\s*use\s+rusqlite",
    "rusqlite::"
)
Assert-NotContains "crates/eskaisrun-platform/src/windows/apps.rs" @(
    "(?m)^\s*use\s+rune",
    "rune::",
    "(?m)^\s*use\s+rusqlite",
    "rusqlite::"
)

Write-Host "Architecture checks passed."
