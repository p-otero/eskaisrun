[CmdletBinding()]
param(
    # Defaults to the version pinned in rust-toolchain.toml.
    [string]$Toolchain
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($Toolchain)) {
    $toolchainFile = Join-Path $PSScriptRoot "..\rust-toolchain.toml"
    if ((Get-Content -Raw -LiteralPath $toolchainFile) -notmatch '(?m)^channel\s*=\s*"([^"]+)"') {
        throw "No toolchain channel found in $toolchainFile."
    }
    $Toolchain = $Matches[1]
}

$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
$rustup = Join-Path $cargoBin "rustup.exe"

if (-not (Test-Path -LiteralPath $rustup -PathType Leaf)) {
    $rustupInit = Join-Path $env:RUNNER_TEMP "rustup-init.exe"
    $rustupUrl = "https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe"

    Write-Host "rustup not found; downloading the official rustup installer."
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Invoke-WebRequest -UseBasicParsing -Uri $rustupUrl -OutFile $rustupInit

    & $rustupInit -y --profile minimal --default-toolchain $Toolchain --no-modify-path
    if ($LASTEXITCODE -ne 0) {
        throw "rustup-init failed with exit code $LASTEXITCODE."
    }
}

if (-not (($env:PATH -split ';') -contains $cargoBin)) {
    $env:PATH = "$cargoBin;$env:PATH"
}

if (-not [string]::IsNullOrWhiteSpace($env:GITHUB_PATH)) {
    $cargoBin | Out-File -FilePath $env:GITHUB_PATH -Encoding utf8 -Append
}

& $rustup set profile minimal
& $rustup toolchain install $Toolchain
& $rustup component add --toolchain $Toolchain clippy rustfmt

if ($LASTEXITCODE -ne 0) {
    throw "Rust toolchain setup failed with exit code $LASTEXITCODE."
}

rustc --version
cargo --version
