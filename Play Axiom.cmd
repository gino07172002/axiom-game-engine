@echo off
cd /d "%~dp0"
rem The engine default is a neutral empty world. A new data\world.sqlite starts from the
rem FPS demo (--seed-pack); an existing database is never changed.
if exist "target\debug\axiom.exe" (
    "target\debug\axiom.exe" --seed-pack content\fps play
    rem An executable built before --seed-pack existed rejects it (usage error 2): run it as before.
    if errorlevel 2 if not errorlevel 3 "target\debug\axiom.exe" play
) else (
    powershell.exe -NoProfile -File "scripts\play.ps1"
)
if errorlevel 1 pause
