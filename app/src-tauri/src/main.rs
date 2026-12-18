#![windows_subsystem = "windows"]
//! Tray app. All work happens in the wtm daemon; this shows its state and forwards requests.
use serde_json::Value;
use std::collections::HashSet;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_notification::NotificationExt;
use wtm_core::gc::Status;
use wtm_core::ipc::{call as daemon, Request};
use wtm_core::update::{self, Release};

/// What the last look at GitHub found.
#[derive(Default)]
struct Updates {
    latest: Option<Release>,
    error: Option<String>,
    installing: bool,
}
static UPDATES: Mutex<Updates> = Mutex::new(Updates { latest: None, error: None, installing: false });

fn look_for_update() -> Option<Release> {
    let r = update::check();
    let mut u = UPDATES.lock().unwrap();
    (u.latest, u.error) = match r {
        Ok(l) => (l, None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    u.latest.clone()
}

/// Install the update, then start the new tray app in place of this one.
fn install_update(app: &AppHandle, r: &Release) -> Result<(), String> {
    {
        let mut u = UPDATES.lock().unwrap();
        if u.installing {
            return Err("already updating".into());
        }
        u.installing = true;
    }
    let res = update::install(r).map_err(|e| format!("{e:#}"));
    UPDATES.lock().unwrap().installing = false;
    res?;
    let hidden = !app.get_webview_window("main").is_some_and(|w| w.is_visible().unwrap_or(false));
    let mut c = std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    c.args(["--after-update", &std::process::id().to_string()]);
    if hidden {
        c.arg("--hidden");
    }
    c.spawn().map_err(|e| format!("updated to {}, but couldn't start it: {e}", r.version))?;
    app.exit(0);
    Ok(())
}

/// Runs blocking work (the daemon, git, reg.exe, a dialog) on a thread of its own. Commands run on a
/// few shared threads: one waiting on a slow status would hold back the requests of other pages.
async fn off<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(f).await.expect("a command panicked")
}

/// The version running, the newer one if there is one, and whether updates install by themselves.
#[tauri::command]
async fn update_state(check: bool) -> Value {
    off(move || {
        if check {
            look_for_update();
        }
        let u = UPDATES.lock().unwrap();
        serde_json::json!({
            "current": update::current(), "latest": u.latest, "error": u.error, "installing": u.installing,
            "portable": update::portable(), "auto": wtm_core::config::Config::load().map(|c| c.auto_update).unwrap_or(true),
        })
    })
    .await
}

#[tauri::command]
async fn update_install(app: AppHandle) -> Result<(), String> {
    off(move || {
        let r = UPDATES.lock().unwrap().latest.clone().or_else(look_for_update).ok_or("Worktree Manager is up to date")?;
        install_update(&app, &r)
    })
    .await
}

/// An updated tray app waits for the one it replaces, which would otherwise take its place as the single instance.
fn wait_for_old() {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    let a: Vec<String> = std::env::args().collect();
    let Some(pid) = a.iter().position(|x| x == "--after-update").and_then(|i| a.get(i + 1)).and_then(|p| p.parse::<u32>().ok()) else { return };
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !h.is_null() {
            WaitForSingleObject(h, 15_000);
            CloseHandle(h);
        }
    }
}

/// Forward one request to the daemon. Parsing it here limits the page to the known requests.
#[tauri::command]
async fn call(request: Value) -> Result<Value, String> {
    off(move || {
        let mut q: Request = serde_json::from_value(request).map_err(|e| e.to_string())?;
        if let Request::Remove { pid, .. } | Request::RepoRemove { pid, .. } | Request::RemoveStray { pid, .. } = &mut q {
            *pid = Some(std::process::id());
        }
        daemon(&q).map_err(|e| format!("{e:#}"))
    })
    .await
}

#[tauri::command]
async fn pick_folder(app: AppHandle) -> Option<String> {
    off(move || {
        app.dialog().file().blocking_pick_folder().map(|p| p.to_string())
    })
    .await
}

/// Open a worktree in Explorer or a terminal. Only folders wtm knows, so the page can't start anything else.
#[tauri::command]
async fn open_worktree(id: i64, terminal: bool) -> Result<(), String> {
    off(move || {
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
    })
    .await
}

/// Open a worktree's pull request in the browser. Only a GitHub or Azure DevOps address the daemon found for it.
#[tauri::command]
async fn open_pr(id: i64) -> Result<(), String> {
    off(move || {
        let s: Status = daemon(&Request::Status).map_err(|e| format!("{e:#}"))?;
        let w = s.repos.into_iter().flat_map(|r| r.worktrees).find(|w| w.id == id).ok_or("this worktree is gone")?;
        let url = w.health.and_then(|h| h.pr).map(|p| p.url).filter(|u| wtm_core::health::pr_url_ok(u)).ok_or("no pull request is known for it")?;
        std::process::Command::new("rundll32.exe").args(["url.dll,FileProtocolHandler", &url]).spawn().map(|_| ()).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
async fn hooks(install: Option<bool>) -> Result<bool, String> {
    off(move || {
        let r = match install {
            Some(true) => wtm_core::ipc::wtm_exe().and_then(|e| wtm_core::hooks::install(&e)),
            Some(false) => wtm_core::hooks::uninstall(),
            None => Ok(()),
        };
        r.map(|_| wtm_core::hooks::installed()).map_err(|e| format!("{e:#}"))
    })
    .await
}

/// The instructions that have Codex make its worktrees with wtm: whether they are in place, and
/// what installing or removing them did.
#[tauri::command]
async fn codex(install: Option<bool>) -> Result<Value, String> {
    off(move || {
        let r = match install {
            Some(true) => wtm_core::ipc::wtm_exe().and_then(|e| {
                let c: wtm_core::config::Config = daemon(&Request::GetConfig)?;
                wtm_core::codex::install(&e, &c.root)
            }),
            Some(false) => wtm_core::codex::uninstall(),
            None => Ok(vec![]),
        };
        r.map(|lines| serde_json::json!({ "on": wtm_core::codex::installed(), "lines": lines })).map_err(|e| format!("{e:#}"))
    })
    .await
}

/// Start in the tray at sign-in, through the user's own Run key.
#[tauri::command]
async fn autostart(on: Option<bool>) -> Result<bool, String> {
    off(move || startup_entry(on)).await
}

fn startup_entry(on: Option<bool>) -> Result<bool, String> {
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
    startup_entry(None)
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
    wait_for_old();
    update::cleanup();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![call, pick_folder, open_worktree, open_pr, hooks, codex, autostart, update_state, update_install])
        .setup(|app| {
            let open = MenuItem::with_id(app, "open", "Open Worktree Manager", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            TrayIconBuilder::with_id("tray")
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("Worktree Manager")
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
                        Ok(s) if s.root.as_os_str().is_empty() => ("Worktree Manager: not set up".into(), vec![]),
                        Ok(s) => {
                            let mut a = s.alerts.clone();
                            a.extend(s.error.clone());
                            (format!("Worktree Manager: worktrees use {}, {} free", gb(s.exclusive), gb(s.free)), a)
                        }
                        Err(e) => (format!("Worktree Manager: {e}"), vec![]),
                    };
                    if let Some(t) = h.tray_by_id("tray") {
                        let _ = t.set_tooltip(Some(tip.chars().take(120).collect::<String>()));
                    }
                    for a in &alerts {
                        if !told.contains(a) {
                            let _ = h.notification().builder().title("Worktree Manager").body(a).show();
                        }
                    }
                    told = alerts.into_iter().collect();
                    std::thread::sleep(Duration::from_secs(30));
                }
            });
            // Look for a new release soon after start, then twice a day. Install it by itself while the
            // window is closed, so nobody loses what they were doing; otherwise the window offers it.
            if update::portable() {
                let h = app.handle().clone();
                std::thread::spawn(move || {
                    let mut told = String::new();
                    std::thread::sleep(Duration::from_secs(60));
                    loop {
                        if let Some(r) = look_for_update() {
                            let auto = wtm_core::config::Config::load().map(|c| c.auto_update).unwrap_or(true);
                            let open = h.get_webview_window("main").is_some_and(|w| w.is_visible().unwrap_or(false));
                            let mut done = false;
                            if auto && !open {
                                match install_update(&h, &r) {
                                    Ok(()) => done = true,
                                    Err(e) => eprintln!("update: {e}"),
                                }
                            }
                            if !done && told != r.version {
                                let _ = h.notification().builder().title("Worktree Manager")
                                    .body(format!("Worktree Manager {} is available. Open it to update.", r.version)).show();
                                told = r.version.clone();
                            }
                        }
                        std::thread::sleep(Duration::from_secs(if UPDATES.lock().unwrap().latest.is_some() { 3600 } else { 12 * 3600 }));
                    }
                });
            }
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
        .expect("Worktree Manager could not start");
}
