<#
.SYNOPSIS
    Build ZFlow as a standalone executable or with the Windows NSIS installer.

.EXAMPLE
    .\build.ps1
    Builds only src-tauri\target\release\ZFlow.exe.

.EXAMPLE
    .\build.ps1 -Installer
    Builds ZFlow.exe and the NSIS installer under src-tauri\target\release\bundle\nsis\.

.EXAMPLE
    .\build.ps1 -Installer -LaunchInstaller
    Builds ZFlow.exe and the NSIS installer, then launches the installer.
#>
[CmdletBinding()]
param(
    [switch]$Installer,
    [switch]$LaunchInstaller
)

if ($LaunchInstaller) {
    $Installer = $true
}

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
        $resolvedInstallerPath = $null
        if (Test-Path $installerPath) {
            $resolvedInstallerPath = $installerPath
            $sizeMb = [math]::Round((Get-Item $installerPath).Length / 1MB, 2)
            Write-Host "  Installer: $installerPath ($sizeMb MB)"
        }
        elseif (Test-Path $nsisDir) {
            $fallbackInstallers = @(Get-ChildItem $nsisDir -Filter "*-setup.exe" | Sort-Object LastWriteTime -Descending)
            if ($fallbackInstallers.Count -gt 0) {
                $resolvedInstallerPath = $fallbackInstallers[0].FullName
            }
            $fallbackInstallers | ForEach-Object {
                $sizeMb = [math]::Round($_.Length / 1MB, 2)
                Write-Host "  Installer: $($_.FullName) ($sizeMb MB)"
            }
        }

        if ($LaunchInstaller) {
            if ($resolvedInstallerPath) {
                Write-Host "`nLaunching installer..." -ForegroundColor Cyan
                Start-Process -FilePath $resolvedInstallerPath
            }
            else {
                Write-Error "Installer executable was not found in $nsisDir."
                exit 1
            }
        }
    }
}
finally {
    Pop-Location
}
