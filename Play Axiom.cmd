@echo off
cd /d "%~dp0"
rem The engine default is a neutral empty world. A new data\world.sqlite starts from the
rem FPS demo (--seed-pack); an existing database is never changed.
if exist "target\debug\axiom.exe" (
    "target\debug\axiom.exe" --seed-pack content\fps play
) else (
    powershell.exe -NoProfile -File "scripts\play.ps1"
)
if errorlevel 1 pause
