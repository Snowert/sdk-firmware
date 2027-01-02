<#
.SYNOPSIS
    Builds and installs the standalone cargo-sdk-flash CLI (host stable toolchain,
    zero MCP dependencies) from tools/crates/sdk-flash.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"
$ToolsDir = $PSScriptRoot

# Rename any existing Windows binary first so cargo install succeeds cleanly.
$CargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME ".cargo" }
$ExistingExe = Join-Path $CargoHome "bin\cargo-sdk-flash.exe"
$BackupExe = "$ExistingExe.old"
$Renamed = $false
if (Test-Path $BackupExe) {
    Remove-Item -Force $BackupExe -ErrorAction SilentlyContinue
}

Push-Location $ToolsDir
try {
    if (Test-Path $ExistingExe) {
        try {
            Rename-Item -Path $ExistingExe -NewName "cargo-sdk-flash.exe.old" -Force
            $Renamed = $true
        } catch {
            Write-Warning "Could not rename $ExistingExe before install; continuing..."
        }
    }
    Write-Host "Installing cargo-sdk-flash from $ToolsDir\crates\sdk-flash..."
    cargo +stable install --path crates/sdk-flash --bin cargo-sdk-flash --force
    if ($LASTEXITCODE -ne 0) {
        throw "cargo +stable install cargo-sdk-flash failed"
    }
    if ($Renamed -and (Test-Path $BackupExe)) {
        Remove-Item -Force $BackupExe -ErrorAction SilentlyContinue
    }
    Write-Host "Done! Verify with: cargo-sdk-flash --version"
}
catch {
    if ($Renamed -and (Test-Path $BackupExe) -and -not (Test-Path $ExistingExe)) {
        Rename-Item -Path $BackupExe -NewName "cargo-sdk-flash.exe" -Force -ErrorAction SilentlyContinue
    }
    throw
}
finally {
    Pop-Location
}
