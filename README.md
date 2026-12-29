# Discord CamCast

[![Download Installer](https://img.shields.io/badge/Download-DiscordCamCast--Setup.exe-5865F2?style=for-the-badge&logo=windows&logoColor=white)](https://github.com/UskBlue/discord-camcast/releases/latest/download/DiscordCamCast-Setup.exe)
[![All Releases](https://img.shields.io/badge/GitHub-Releases-2b2d31?style=for-the-badge&logo=github)](https://github.com/UskBlue/discord-camcast/releases/latest)

> **Want to install it? Click the purple Download button above!** (No Rust required—you don't need to use "Download ZIP".)

Turn your phone into a dedicated live webcam display for **normal Discord** — even while fullscreen YouTube or a game covers 100% of your PC monitor!

Built in **Rust** as a clean, native **Windows desktop application** right in your **Taskbar** — with live webcam preview, Click-to-Auto-Crop, built-in QR code, and an embedded mobile web app (PWA) for iPhone & Android.

## Features
- **Works with Normal Discord** — Zero client mods, zero BetterDiscord/Vencord, zero Rust needed to run.
- **Captures Behind Fullscreen YouTube & Games** — Uses Win32 `PrintWindow` (`PW_RENDERFULLCONTENT`, default, no yellow border) and optional **Windows Graphics Capture (WGC)** to capture *only* your Discord window while it sits behind fullscreen YouTube (just don't minimize Discord).
- **Native Windows Desktop App** — Opens right in your **Taskbar** with live status, window picker, built-in QR code, and stream controls (no browser tab needed on your PC).
- **Click-to-Auto-Crop** — **Single-click** any person's webcam in the live preview to automatically snap the crop around their tile, or click & drag for a custom box.
- **Mobile PWA Viewer** — Fullscreen phone view, pinch-to-zoom & pan, Fit/Fill, Rotate 90°, Screen Wake Lock, built-in window switcher, and **Add to Home Screen** support on iOS & Android.

---

## Install & Run (Windows 10 / 11)

1. Download **`DiscordCamCast-Setup.exe`** from the [**Latest Release**](https://github.com/UskBlue/discord-camcast/releases/latest) *(or grab the portable `discord-camcast.exe` if you prefer no install)*.
2. Double-click **`DiscordCamCast-Setup.exe`** — it installs cleanly into `%LOCALAPPDATA%\DiscordCamCast` (no admin prompt), adds Start Menu & Desktop shortcuts, and registers a standard Windows Settings uninstaller.
   - On first launch, if **Windows Defender Firewall** asks for network access on your **Private (home Wi-Fi)** network, click **Allow** so your phone can connect.
3. In the **Discord CamCast** app window:
   - Pick your Discord window on the right (or Discord's popped-out video call window).
   - *(Optional)* **Click** any person's webcam in the preview to auto-crop around them, or drag a custom box.
   - Scan the **QR code** with your phone camera (on the same Wi-Fi).
4. Minimize Discord CamCast to your Taskbar and put YouTube or your game **fullscreen over Discord** — just leave Discord open *behind* it (don't click minimize on Discord).

### Phone Tips
- **Install like a native app**:
  - **iPhone (Safari)**: Tap **Share → Add to Home Screen**
  - **Android (Chrome)**: Tap **⋮ → Add to Home screen / Install app**
- **Controls**: Tap anywhere on the video to show/hide controls (Fit/Fill, Rotate 90°, Fullscreen, Window Switcher).
- **Zoom**: Pinch with two fingers to zoom into one friend's webcam, and drag to pan.

---

## Building from Source

Requires [Rust](https://rustup.rs/) on Windows 10/11:

```powershell
git clone https://github.com/UskBlue/discord-camcast.git
cd discord-camcast
cargo build --release
```

The standalone executable will be built at `target\release\discord-camcast.exe`.

## License

MIT — see [LICENSE](LICENSE).
