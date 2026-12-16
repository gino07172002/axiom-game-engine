@echo off
cd /d "%~dp0"
rem The engine default is a neutral empty world. The first run seeds data\world.sqlite
rem with the FPS demo; an existing database is never replaced.
if exist "target\debug\axiom.exe" (
    if exist "data\world.sqlite" (
        "target\debug\axiom.exe" play
    ) else (
        "target\debug\axiom.exe" --pack content\fps play
    )
) else (
    powershell.exe -NoProfile -File "scripts\play.ps1"
)
if errorlevel 1 pause
