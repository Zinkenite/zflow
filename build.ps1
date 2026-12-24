<#
.SYNOPSIS
    Build ZFlow as a standalone executable or with the Windows NSIS installer.

.EXAMPLE
    .\build.ps1
    Builds only src-tauri\target\release\ZFlow.exe.

.EXAMPLE
    .\build.ps1 -Installer
    Builds ZFlow.exe and the NSIS installer under src-tauri\target\release\bundle\nsis\.
#>
[CmdletBinding()]
param(
    [switch]$Installer
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Error "cargo was not found in PATH. Install Rust from https://www.rust-lang.org/tools/install"
    exit 1
}

Push-Location $PSScriptRoot
try {
    & cargo tauri --version | Out-Null
    if ($LASTEXITCODE -ne 0) {
        Write-Error "Tauri CLI is not installed. Run: cargo install tauri-cli"
        exit 1
    }

    $tauriArgs = @("tauri", "build")
    if ($Installer) {
        Write-Host "Building ZFlow executable and NSIS installer..." -ForegroundColor Cyan
    }
    else {
        $tauriArgs += "--no-bundle"
        Write-Host "Building ZFlow executable only..." -ForegroundColor Cyan
    }

    & cargo @tauriArgs
    if ($LASTEXITCODE -ne 0) {
        Write-Error "Build failed with exit code $LASTEXITCODE."
        exit $LASTEXITCODE
    }

    $exePath = Join-Path $PSScriptRoot "src-tauri\target\release\ZFlow.exe"
    Write-Host "`nBuild succeeded:" -ForegroundColor Green
    if (Test-Path $exePath) {
        $sizeMb = [math]::Round((Get-Item $exePath).Length / 1MB, 2)
        Write-Host "  EXE:       $exePath ($sizeMb MB)"
    }

    if ($Installer) {
        $config = Get-Content (Join-Path $PSScriptRoot "src-tauri\tauri.conf.json") -Raw | ConvertFrom-Json
        $nsisDir = Join-Path $PSScriptRoot "src-tauri\target\release\bundle\nsis"
        $installerPath = Join-Path $nsisDir "$($config.productName)_$($config.version)_x64-setup.exe"
        if (Test-Path $installerPath) {
            $sizeMb = [math]::Round((Get-Item $installerPath).Length / 1MB, 2)
            Write-Host "  Installer: $installerPath ($sizeMb MB)"
        }
        elseif (Test-Path $nsisDir) {
            Get-ChildItem $nsisDir -Filter "*-setup.exe" | ForEach-Object {
                $sizeMb = [math]::Round($_.Length / 1MB, 2)
                Write-Host "  Installer: $($_.FullName) ($sizeMb MB)"
            }
        }
    }
}
finally {
    Pop-Location
}
