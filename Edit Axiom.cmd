@echo off
cd /d "%~dp0"
if not exist "target\debug\axiom.exe" (
    powershell.exe -NoProfile -Command ". .\scripts\env.ps1; cargo build -p axiom; exit $LASTEXITCODE"
    if errorlevel 1 exit /b 1
)
rem A new editor database starts from the FPS demo (--seed-pack); an existing one is never changed.
"target\debug\axiom.exe" --seed-pack content\fps editor
rem An executable built before --seed-pack existed rejects it (usage error 2): run it as before.
if errorlevel 2 if not errorlevel 3 "target\debug\axiom.exe" editor
if errorlevel 1 pause
