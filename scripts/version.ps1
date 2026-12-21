# Prints the version a build of this checkout reports; see version.sh.
#   $env:RHIZO_BUILD_VERSION = .\scripts\version.ps1
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    & cargo run --quiet --locked --package rhizo-build-info --bin rhizo-version
    exit $LASTEXITCODE
} finally { Pop-Location }
