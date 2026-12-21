<#
.SYNOPSIS
    Builds all sdk-firmware MCP servers in release mode, installs cargo-sdk-lint,
    and installs the Antigravity plugin and/or VS Code GitHub Copilot global setup.
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [ValidateSet("all", "antigravity", "vscode")]
    [string]$Target = "all"
)

$ErrorActionPreference = "Stop"

$McpDir = $PSScriptRoot
$SdkRoot = (Resolve-Path (Join-Path $McpDir "..")).Path
$SdkRootUnix = $SdkRoot -replace "\\", "/"
$SrcPlugin = Join-Path $SdkRoot ".agents\plugins\sdk-firmware"

if (-not (Test-Path $SrcPlugin)) {
    throw "Plugin source directory not found: $SrcPlugin"
}

if (-not $SkipBuild) {
    Write-Host "Stopping running sdk-*-mcp processes (if any)..."
    Get-Process -Name "sdk-*-mcp" -ErrorAction SilentlyContinue | Stop-Process -Force

    Write-Host "Building all MCP servers (release)..."
    Push-Location $McpDir
    try {
        cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release --workspace failed" }

        Write-Host "Installing cargo-sdk-lint..."
        cargo install --path crates/sdk-lint-mcp --bin cargo-sdk-lint --force
        if ($LASTEXITCODE -ne 0) { throw "cargo install cargo-sdk-lint failed" }

        Write-Host "Installing cargo-sdk-flash..."
        cargo install --path crates/sdk-flash-mcp --bin cargo-sdk-flash --force
        if ($LASTEXITCODE -ne 0) { throw "cargo install cargo-sdk-flash failed" }
    }
    finally {
        Pop-Location
    }
}

if ($Target -in @("all", "antigravity")) {
    $DstPlugin = Join-Path $HOME ".gemini\config\plugins\sdk-firmware"
    Write-Host "Installing Antigravity plugin to $DstPlugin..."
    New-Item -ItemType Directory -Force -Path $DstPlugin | Out-Null
    Copy-Item -Recurse -Force (Join-Path $SrcPlugin "*") $DstPlugin

    $McpCfgPath = Join-Path $DstPlugin "mcp_config.json"
    $McpCfg = (Get-Content $McpCfgPath -Raw).Replace("<path/to/sdk-firmware>", $SdkRootUnix)
    Set-Content -Path $McpCfgPath -Value $McpCfg -NoNewline
}

if ($Target -in @("all", "vscode")) {
    $CodeUserDir = Join-Path $env:APPDATA "Code\User"
    $CodePromptsDir = Join-Path $CodeUserDir "prompts"
    $CopilotSkillsDir = Join-Path $HOME ".copilot\skills"

    New-Item -ItemType Directory -Force -Path $CodeUserDir | Out-Null
    New-Item -ItemType Directory -Force -Path $CodePromptsDir | Out-Null
    New-Item -ItemType Directory -Force -Path $CopilotSkillsDir | Out-Null

    # Merge sdk-* servers into VS Code user mcp.json without clobbering existing servers.
    $UserMcpPath = Join-Path $CodeUserDir "mcp.json"
    $UserMcp = if (Test-Path $UserMcpPath) {
        Get-Content $UserMcpPath -Raw | ConvertFrom-Json
    } else {
        [pscustomobject]@{ servers = [pscustomobject]@{} }
    }
    if (-not $UserMcp.PSObject.Properties["servers"]) {
        $UserMcp | Add-Member -NotePropertyName "servers" -NotePropertyValue ([pscustomobject]@{})
    }

    $PluginMcp = (Get-Content (Join-Path $SrcPlugin "mcp_config.json") -Raw).Replace("<path/to/sdk-firmware>", $SdkRootUnix) | ConvertFrom-Json
    foreach ($prop in $PluginMcp.mcpServers.PSObject.Properties) {
        $entry = [pscustomobject]@{
            type    = "stdio"
            command = $prop.Value.command
            args    = $prop.Value.args
        }
        $UserMcp.servers | Add-Member -NotePropertyName $prop.Name -NotePropertyValue $entry -Force
    }
    $UserMcp | ConvertTo-Json -Depth 6 | Set-Content -Path $UserMcpPath -Encoding UTF8

    # Install global Copilot instructions and prompt files.
    Copy-Item -Force (Join-Path $SdkRoot ".github\copilot-instructions.md") (Join-Path $CodePromptsDir "sdk-firmware.instructions.md")
    Copy-Item -Force (Join-Path $SdkRoot ".github\prompts\*.prompt.md") $CodePromptsDir
    Copy-Item -Recurse -Force (Join-Path $SrcPlugin "skills\*") $CopilotSkillsDir

    Write-Host "Installed VS Code / GitHub Copilot user config ($UserMcpPath, $CodePromptsDir, $CopilotSkillsDir)."
}

Write-Host "Done! Restart Antigravity / reload VS Code to activate all 11 MCP servers, rules, prompts, and skills."
