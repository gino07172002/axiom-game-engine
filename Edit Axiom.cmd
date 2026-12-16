@echo off
cd /d "%~dp0"
if not exist "target\debug\axiom.exe" (
    powershell.exe -NoProfile -Command ". .\scripts\env.ps1; cargo build -p axiom; exit $LASTEXITCODE"
    if errorlevel 1 exit /b 1
)
rem First run: seed the editor database with the FPS demo; the engine default is empty.
if exist "data\editor.sqlite" (
    "target\debug\axiom.exe" editor
) else (
    "target\debug\axiom.exe" --pack content\fps editor
)
if errorlevel 1 pause
