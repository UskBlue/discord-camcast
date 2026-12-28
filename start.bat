@echo off
cd /d "%~dp0"
if exist "target\release\discord-camcast.exe" (
    start "" "target\release\discord-camcast.exe"
) else (
    echo Release binary not found, building...
    cargo build --release
    if %ERRORLEVEL% EQU 0 start "" "target\release\discord-camcast.exe"
)
