$ErrorActionPreference = "Stop"

$root = git rev-parse --show-toplevel
if (-not $root) {
    throw "Not inside a Git repository"
}

Set-Location $root
git config core.hooksPath .githooks

Write-Host "Git hooks enabled from .githooks"
Write-Host "pre-commit: cargo fmt --all (only when staged Rust files exist)"
