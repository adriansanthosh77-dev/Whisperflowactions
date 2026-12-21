@echo off
title JARVIS - Just A Rather Very Intelligent System
cd /d "%~dp0"

mode con: cols=72 lines=40
powershell -NoProfile -Command "[console]::BufferWidth=72; [console]::BufferHeight=9999; [console]::WindowHeight=40" 2>nul

echo ==================================================================
echo         JARVIS - Just A Rather Very Intelligent System
echo ==================================================================
echo.

:: ── Canonical path: jarvis-rs (Rust). Use --python or JARVIS_PYTHON=1
::    for the legacy Python pipeline below. ──
if /i "%~1"=="--python" goto legacy
if /i "%~1"=="-python" goto legacy
if "%JARVIS_PYTHON%"=="1" goto legacy
if exist "jarvis-rs\target\release\jarvis.exe" (
    echo [....] Starting JARVIS ^(jarvis-rs / Rust^)...
    "jarvis-rs\target\release\jarvis.exe" live
    echo.
    echo JARVIS has shut down.
    pause
    exit /b 0
)
echo [WARN] jarvis.exe not built - falling back to legacy Python.
echo        Build with: cd jarvis-rs ^&^& cargo build --release -p jarvis
echo.

:legacy
:: Kill any leftover processes from previous run
taskkill /f /fi "WINDOWTITLE eq JARVIS*" /im electron.exe >nul 2>&1
powershell -NoProfile -Command "Get-Process -Name python* -ErrorAction SilentlyContinue | Where-Object { $_.CommandLine -match 'orchestrator' } | Stop-Process -Force" >nul 2>&1

:: Purge stale bytecode — Python *reads* existing .pyc even with -B
if exist "core\__pycache__" rmdir /s /q "core\__pycache__" >nul 2>&1
if exist "executors\__pycache__" rmdir /s /q "executors\__pycache__" >nul 2>&1
if exist "models\__pycache__" rmdir /s /q "models\__pycache__" >nul 2>&1
if exist "ui\__pycache__" rmdir /s /q "ui\__pycache__" >nul 2>&1

:: Prevent Python from writing OR reading .pyc — forces source-only import
set PYTHONDONTWRITEBYTECODE=1

:: Check venv
if not exist "venv\Scripts\python.exe" (
    echo [FAIL] Virtual environment not found.
    echo        Run setup.ps1 first.
    pause
    exit /b 1
)

:: Check .env
if not exist ".env" (
    echo [....] Creating .env from template...
    copy .env.example .env >nul
)

:: Warn about Ollama
where ollama >nul 2>&1
if %errorlevel% neq 0 (
    echo [WARN] Ollama not found — JARVIS will use browser-based LLM
    echo        if LLM_PROVIDER=browser is set in .env
    echo.
)

echo [....] Starting JARVIS...
echo [....] (Takes ~30-45 seconds to load models)
echo.

:: Launch and show live logs (also write to file for review)
if not exist "logs" mkdir "logs"
powershell -NoProfile -Command "$env:KMP_DUPLICATE_LIB_OK='TRUE'; Write-Output ('=== Session '+(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')+' ==='); & .\venv\Scripts\python.exe -u core\orchestrator.py"

:: If we get here, orchestrator exited
echo.
echo JARVIS has shut down.
pause
