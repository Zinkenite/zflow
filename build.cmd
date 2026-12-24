@echo off
setlocal

set "SCRIPT_DIR=%~dp0"
set "INTERACTIVE=0"
set "PS_ARGS="

if /I "%~1"=="exe" (
    goto :run
)
if /I "%~1"=="installer" (
    set "PS_ARGS=-Installer"
    goto :run
)
if not "%~1"=="" (
    echo Usage: %~nx0 [exe^|installer]
    exit /b 1
)

set "INTERACTIVE=1"
echo.
echo   ZFlow Build
echo   -----------
echo   [1] Build EXE only
echo   [2] Build EXE and NSIS installer
echo   [3] Cancel
echo.
choice /C 123 /N /M "Select an option (1-3): "
if errorlevel 3 exit /b 0
if errorlevel 2 (
    set "PS_ARGS=-Installer"
    goto :run
)
if errorlevel 1 (
    goto :run
)

:run
echo.
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT_DIR%build.ps1" %PS_ARGS%
set "EXIT_CODE=%ERRORLEVEL%"

if "%INTERACTIVE%"=="1" (
    echo.
    pause
)

exit /b %EXIT_CODE%
