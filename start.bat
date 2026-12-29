@echo off
cd /d "%~dp0"

if exist "target\release\discord-camcast.exe" (
    start "" "target\release\discord-camcast.exe"
    exit /b 0
)

if exist "discord-camcast.exe" (
    start "" "discord-camcast.exe"
    exit /b 0
)

where cargo >nul 2>&1
if %ERRORLEVEL% EQU 0 (
    echo Building Discord CamCast from source...
    cargo build --release
    if %ERRORLEVEL% EQU 0 (
        start "" "target\release\discord-camcast.exe"
        exit /b 0
    )
)

echo Downloading latest Discord CamCast from GitHub Releases...
curl -L -o "discord-camcast.exe" "https://github.com/UskBlue/discord-camcast/releases/latest/download/discord-camcast.exe"
if %ERRORLEVEL% EQU 0 (
    echo Done! Launching Discord CamCast in your System Tray...
    start "" "discord-camcast.exe"
    exit /b 0
)

echo.
echo Could not download automatically. Please download DiscordCamCast-Setup.exe from:
echo https://github.com/UskBlue/discord-camcast/releases/latest
pause
