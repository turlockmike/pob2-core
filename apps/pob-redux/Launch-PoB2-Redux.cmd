@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0launch-pob2-redux.ps1" %*
if errorlevel 1 (
    echo.
    echo [PoB2 Redux Launcher] Failed with exit code %ERRORLEVEL%.
    pause
    exit /b %ERRORLEVEL%
)
