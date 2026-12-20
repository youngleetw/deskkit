@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "scripts\run-tests.ps1"
set "RC=%ERRORLEVEL%"
echo.
if not "%RC%"=="0" (
    echo === Test FAILED (exit %RC%) ===
) else (
    echo === Test PASSED ===
)
echo.
pause
endlocal
exit /b %RC%