#![windows_subsystem = "windows"]
//! Tray app. All work happens in the wtm daemon; this shows its state and forwards requests.
use serde_json::Value;
use std::collections::HashSet;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_notification::NotificationExt;
use wtm_core::gc::Status;
use wtm_core::ipc::{call as daemon, Request};

/// Forward one request to the daemon. Parsing it here limits the page to the known requests.
#[tauri::command(async)]
fn call(request: Value) -> Result<Value, String> {
    let mut q: Request = serde_json::from_value(request).map_err(|e| e.to_string())?;
    if let Request::Remove { pid, .. } | Request::RepoRemove { pid, .. } = &mut q {
        *pid = Some(std::process::id());
    }
    daemon(&q).map_err(|e| format!("{e:#}"))
}

#[tauri::command(async)]
fn pick_folder(app: AppHandle) -> Option<String> {
    app.dialog().file().blocking_pick_folder().map(|p| p.to_string())
}

/// Open a worktree in Explorer or a terminal. Only folders wtm knows, so the page can't start anything else.
#[tauri::command(async)]
fn open_worktree(id: i64, terminal: bool) -> Result<(), String> {
    let s: Status = daemon(&Request::Status).map_err(|e| format!("{e:#}"))?;
    let w = s.repos.into_iter().flat_map(|r| r.worktrees).find(|w| w.id == id && w.path.is_dir()).ok_or("this worktree is gone")?;
    let mut c = if terminal {
        let mut c = std::process::Command::new("powershell.exe");
        c.arg("-NoLogo").creation_flags(0x10); // its own console window
        c
    } else {
        let mut c = std::process::Command::new("explorer.exe");
        c.arg(&w.path);
        c
    };
    // Explorer must not stand in the folder, or it couldn't be removed later.
    c.current_dir(if terminal { w.path } else { PathBuf::from(r"C:\") }).spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn hooks(install: Option<bool>) -> Result<bool, String> {
    let r = match install {
        Some(true) => wtm_core::ipc::wtm_exe().and_then(|e| wtm_core::hooks::install(&e)),
        Some(false) => wtm_core::hooks::uninstall(),
        None => Ok(()),
    };
    r.map(|_| wtm_core::hooks::installed()).map_err(|e| format!("{e:#}"))
}

/// Start in the tray at sign-in, through the user's own Run key.
#[tauri::command(async)]
fn autostart(on: Option<bool>) -> Result<bool, String> {
    let reg = |a: &[&str]| {
        std::process::Command::new(r"C:\Windows\System32\reg.exe").args(a).creation_flags(0x0800_0000).output().map(|o| o.status.success()).map_err(|e| e.to_string())
    };
    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    let ok = match on {
        Some(true) => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            reg(&["add", KEY, "/v", "wtm", "/t", "REG_SZ", "/d", &format!("\"{}\" --hidden", exe.display()), "/f"])?
        }
        Some(false) => reg(&["delete", KEY, "/v", "wtm", "/f"])?,
        None => return reg(&["query", KEY, "/v", "wtm"]),
    };
    if !ok {
        return Err("Windows refused to change the startup entry".into());
    }
    autostart(None)
}

fn show(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn gb(n: u64) -> String {
    format!("{:.1} GB", n as f64 / (1u64 << 30) as f64)
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![call, pick_folder, open_worktree, hooks, autostart])
        .setup(|app| {
            let open = MenuItem::with_id(app, "open", "Open wtm", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            TrayIconBuilder::with_id("tray")
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("wtm")
                .menu(&Menu::with_items(app, &[&open, &quit])?)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, e| match e.id.as_ref() {
                    "open" => show(app),
                    _ => app.exit(0),
                })
                .on_tray_icon_event(|t, e| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                        show(t.app_handle());
                    }
                })
                .build(app)?;
            if !std::env::args().any(|a| a == "--hidden") {
                show(app.handle());
            }
            // Asking for the status also keeps the daemon, and so its cleanup timer, running.
            let h = app.handle().clone();
            std::thread::spawn(move || {
                let mut told = HashSet::new();
                loop {
                    let s: Result<Status, _> = daemon(&Request::Status);
                    let (tip, alerts) = match &s {
                        Ok(s) if s.root.as_os_str().is_empty() => ("wtm: not set up".into(), vec![]),
                        Ok(s) => {
                            let mut a = s.alerts.clone();
                            a.extend(s.error.clone());
                            (format!("wtm: worktrees use {}, {} free", gb(s.exclusive), gb(s.free)), a)
                        }
                        Err(e) => (format!("wtm: {e}"), vec![]),
                    };
                    if let Some(t) = h.tray_by_id("tray") {
                        let _ = t.set_tooltip(Some(tip.chars().take(120).collect::<String>()));
                    }
                    for a in &alerts {
                        if !told.contains(a) {
                            let _ = h.notification().builder().title("wtm").body(a).show();
                        }
                    }
                    told = alerts.into_iter().collect();
                    std::thread::sleep(Duration::from_secs(30));
                }
            });
            Ok(())
        })
        .on_window_event(|w, e| {
            // Closing the window leaves the app in the tray.
            if let WindowEvent::CloseRequested { api, .. } = e {
                api.prevent_close();
                let _ = w.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("wtm could not start");
}
