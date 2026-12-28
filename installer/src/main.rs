#![windows_subsystem = "windows"]

use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const APP_BYTES: &[u8] = include_bytes!("../../target/release/discord-camcast.exe");
const APP_VERSION: &str = "0.1.1";

const MB_OK: u32 = 0x0000_0000;
const MB_YESNO: u32 = 0x0000_0004;
const MB_ICONINFORMATION: u32 = 0x0000_0040;
const MB_ICONQUESTION: u32 = 0x0000_0020;
const MB_ICONERROR: u32 = 0x0000_0010;
const IDYES: i32 = 6;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, utype: u32) -> i32;
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn msg_box(title: &str, body: &str, flags: u32) -> i32 {
    let t = to_wide(title);
    let b = to_wide(body);
    unsafe { MessageBoxW(0, b.as_ptr(), t.as_ptr(), flags) }
}

fn run_hidden(program: &str, args: &[&str]) {
    let _ = Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

fn install_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("DiscordCamCast"))
}

fn start_menu_shortcut() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|p| {
        PathBuf::from(p)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Discord CamCast.lnk")
    })
}

fn desktop_shortcut() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(|p| PathBuf::from(p).join("Desktop").join("Discord CamCast.lnk"))
}

fn create_shortcut(lnk_path: &Path, target_exe: &Path, work_dir: &Path) {
    let script = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $s = $ws.CreateShortcut('{}'); \
         $s.TargetPath = '{}'; \
         $s.WorkingDirectory = '{}'; \
         $s.Description = 'Stream Discord webcams to your phone over Wi-Fi'; \
         $s.Save()",
        lnk_path.display().to_string().replace('\'', "''"),
        target_exe.display().to_string().replace('\'', "''"),
        work_dir.display().to_string().replace('\'', "''"),
    );
    run_hidden(
        "powershell.exe",
        &["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script],
    );
}

fn register_uninstaller(dir: &Path, app_exe: &Path, uninst_exe: &Path) {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\DiscordCamCast";
    let uninst_cmd = format!("\"{}\" --uninstall", uninst_exe.display());
    let app_str = app_exe.display().to_string();
    let dir_str = dir.display().to_string();
    let size_kb = ((APP_BYTES.len() / 1024).max(1800)).to_string();

    for (name, typ, val) in [
        ("DisplayName", "REG_SZ", "Discord CamCast"),
        ("DisplayVersion", "REG_SZ", APP_VERSION),
        ("Publisher", "REG_SZ", "UskBlue"),
        ("InstallLocation", "REG_SZ", &dir_str),
        ("DisplayIcon", "REG_SZ", &app_str),
        ("UninstallString", "REG_SZ", &uninst_cmd),
        ("NoModify", "REG_DWORD", "1"),
        ("NoRepair", "REG_DWORD", "1"),
        ("EstimatedSize", "REG_DWORD", &size_kb),
    ] {
        run_hidden(
            "reg.exe",
            &["add", key, "/v", name, "/t", typ, "/d", val, "/f"],
        );
    }
}

fn do_uninstall() {
    let confirm = msg_box(
        "Uninstall Discord CamCast",
        "Remove Discord CamCast and its shortcuts from your PC?",
        MB_YESNO | MB_ICONQUESTION,
    );
    if confirm != IDYES {
        return;
    }

    run_hidden("taskkill.exe", &["/F", "/IM", "discord-camcast.exe"]);

    if let Some(p) = start_menu_shortcut() {
        let _ = fs::remove_file(p);
    }
    if let Some(p) = desktop_shortcut() {
        let _ = fs::remove_file(p);
    }

    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\DiscordCamCast";
    run_hidden("reg.exe", &["delete", key, "/f"]);

    if let Some(dir) = install_dir() {
        let _ = fs::remove_file(dir.join("discord-camcast.exe"));
        // Schedule self-cleanup of install folder after exit
        let cmd = format!(
            "timeout /t 2 /nobreak >nul & rmdir /s /q \"{}\"",
            dir.display()
        );
        let _ = Command::new("cmd.exe")
            .args(["/C", &cmd])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }

    msg_box(
        "Discord CamCast Uninstalled",
        "Discord CamCast has been removed.",
        MB_OK | MB_ICONINFORMATION,
    );
}

fn do_install() {
    let Some(dir) = install_dir() else {
        msg_box(
            "Discord CamCast Setup",
            "Could not locate %LOCALAPPDATA%.",
            MB_OK | MB_ICONERROR,
        );
        return;
    };

    let prompt = format!(
        "Install Discord CamCast v{APP_VERSION}?\n\n\
         • Installs to {}\n\
         • Adds Start Menu & Desktop shortcuts\n\
         • Runs silently in your System Tray (no Discord mods needed)\n\
         • Uninstall anytime from Windows Settings → Installed apps",
        dir.display()
    );
    if msg_box("Discord CamCast Setup", &prompt, MB_YESNO | MB_ICONQUESTION) != IDYES {
        return;
    }

    // Stop any running instance cleanly so upgrades succeed
    run_hidden("taskkill.exe", &["/F", "/IM", "discord-camcast.exe"]);
    std::thread::sleep(std::time::Duration::from_millis(350));

    if let Err(e) = fs::create_dir_all(&dir) {
        msg_box(
            "Discord CamCast Setup",
            &format!("Failed to create install folder:\n{e}"),
            MB_OK | MB_ICONERROR,
        );
        return;
    }

    let app_exe = dir.join("discord-camcast.exe");
    if let Err(e) = fs::write(&app_exe, APP_BYTES) {
        msg_box(
            "Discord CamCast Setup",
            &format!("Failed to write discord-camcast.exe:\n{e}"),
            MB_OK | MB_ICONERROR,
        );
        return;
    }

    let uninst_exe = dir.join("uninstall.exe");
    if let Ok(self_exe) = std::env::current_exe() {
        let _ = fs::copy(self_exe, &uninst_exe);
    }

    if let Some(sm) = start_menu_shortcut() {
        create_shortcut(&sm, &app_exe, &dir);
    }
    if let Some(desk) = desktop_shortcut() {
        create_shortcut(&desk, &app_exe, &dir);
    }
    register_uninstaller(&dir, &app_exe, &uninst_exe);

    let launch = msg_box(
        "Discord CamCast Installed!",
        "Discord CamCast is installed and ready!\n\n\
         Launch Discord CamCast now?\n\
         (Look for the purple camera icon in your bottom-right System Tray.)",
        MB_YESNO | MB_ICONINFORMATION,
    );
    if launch == IDYES {
        let _ = Command::new(&app_exe).current_dir(&dir).spawn();
    }
}

fn main() {
    if std::env::args().any(|a| a == "--uninstall") {
        do_uninstall();
    } else {
        do_install();
    }
}
