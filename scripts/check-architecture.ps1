# Architecture rules that neither rustc, Clippy nor cargo-deny can express.
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

# Everything a crate may depend on directly. A new entry is an architecture decision:
# justify it in the PR (docs/ENGINEERING.md, "Dependency policy").
$allowed = @{
    "eskaisrun-core"      = @()
    "eskaisrun-platform"  = @("global-hotkey", "windows", "windows-sys")
    "eskaisrun-providers" = @("eskaisrun-core", "nucleo", "png", "rusqlite")
    "eskaisrun"           = @("eskaisrun-core", "eskaisrun-platform", "eskaisrun-providers", "rune", "embed-resource")
}

# Code before the tests. A longer file has more than one job: split it.
$maxFileLines = 800

# The view only draws launcher state. It asks for nothing from Windows or the workers.
$forbiddenInView = "eskaisrun_platform|crate::runtime::(start_|launch_|PlatformRuntime|UiRuntime)"

$violations = @()

$metadata = cargo metadata --no-deps --locked --format-version 1 | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed" }
foreach ($package in $metadata.packages) {
    if (-not $allowed.ContainsKey($package.name)) {
        $violations += "$($package.name): new crate without a dependency list in this script"
        continue
    }
    foreach ($dependency in $package.dependencies) {
        if ($allowed[$package.name] -notcontains $dependency.name) {
            $violations += "$($package.name): may not depend on '$($dependency.name)'"
        }
    }
}

foreach ($file in Get-ChildItem crates -Recurse -Filter *.rs) {
    $lines = @(Get-Content $file.FullName)
    $code = $lines.Count
    for ($i = 0; $i -lt $lines.Count - 1; $i++) {
        if ($lines[$i] -eq "#[cfg(test)]" -and $lines[$i + 1] -match '^(mod tests|#\[path)') {
            $code = $i
            break
        }
    }
    if ($file.Name -notlike "*_tests.rs" -and $code -gt $maxFileLines) {
        $violations += "$($file.FullName): $code lines of code, the limit is $maxFileLines"
    }
}

foreach ($file in Get-ChildItem crates/eskaisrun-app/src/view.rs, crates/eskaisrun-app/src/view/*.rs) {
    if ((Get-Content -Raw $file.FullName) -match $forbiddenInView) {
        $violations += "$($file.Name): may not use '$($Matches[0])'"
    }
}

if ($violations.Count -gt 0) {
    $violations | ForEach-Object { Write-Host "Architecture violation: $_" }
    exit 1
}
Write-Host "Architecture checks passed."
