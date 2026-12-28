#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod analysis;
mod file_picker;
mod location;
mod ocr;
mod providers;
mod runtime;
mod service;
mod snapshot;
mod storage;
mod store;
mod team;

use runtime::Request;
use serde_json::Value;
use service::Client;
use std::sync::Arc;
use std::{env, path::PathBuf, time::Instant};
use tauri::{Emitter, Manager, RunEvent, State};

struct Desktop {
    location: Arc<std::sync::RwLock<Result<location::Locations, String>>>,
    startup: Option<Instant>,
}

#[tauri::command]
async fn workspace(
    app: tauri::AppHandle,
    state: State<'_, Desktop>,
    request: Request,
    epoch: u32,
) -> Result<Value, String> {
    let location = state.location.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let current = location
            .try_read()
            .map_err(|_| "工作目录正在切换，请稍后再试。")?;
        let session = current.as_ref().map_err(Clone::clone)?;
        if session.epoch != epoch {
            return Err("工作目录已更换，请刷新页面。".into());
        }
        let work = session.client.as_ref().ok_or("请先选择工作目录。")?;
        if let Request::ProviderSave { revision, id, spec } = &request {
            confirm_registration(&app, work, *revision, id.as_deref(), spec)
                .map_err(|e| e.to_string())?;
        }
        work.dispatch(request).map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "工作台暂时无法完成请求，请重试。".to_string())?
}

#[tauri::command]
fn ready(state: State<'_, Desktop>, painted: bool) {
    if let Some(started) = state.startup {
        let stage = if painted { "frame" } else { "interactive" };
        eprintln!("MixWork {stage} {} ms", started.elapsed().as_millis());
    }
}

fn setup(app: &tauri::App) -> anyhow::Result<location::Locations> {
    let configured = env::var_os("MIXWORK_DATA").filter(|s| !s.is_empty());
    let explicit = configured.is_some() && env::var_os("MIXWORK_PORTABLE").is_none();
    let home = match configured {
        Some(path) => std::path::absolute(PathBuf::from(path))?,
        None => app.path().app_local_data_dir()?,
    };
    let handle = app.handle().clone();
    Ok(location::Locations::new(
        move || {
            let _ = handle.emit_to("main", "mixwork-changed", ());
        },
        home,
        app.path().download_dir().ok(),
        explicit,
        env::var_os("MIXWORK_IMPORT_DIR").is_some(),
    ))
}

fn main() {
    // A user's local journal can contain private inputs and full model responses.
    #[cfg(unix)]
    unsafe {
        libc::umask(0o077);
    }
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--mixwork-providers")) {
        match providers::file::cli() {
            Ok(value) => println!("{value}"),
            Err(err) => {
                eprintln!(
                    "{}",
                    serde_json::json!({"ok":false,"error":err.to_string()})
                );
                std::process::exit(1);
            }
        }
        return;
    }
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--mixwork-service")) {
        if let Err(err) = service::entry() {
            eprintln!("{err}");
            std::process::exit(1)
        }
        return;
    }
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--mixwork-input")) {
        match service::deliver_input() {
            Ok(reply) => println!("{reply}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1)
            }
        }
        return;
    }
    let startup = env::var_os("MIXWORK_DIAGNOSTICS").map(|_| Instant::now());
    tauri::Builder::default()
        .setup(move |app| {
            let location = setup(app).map_err(|e| e.to_string());
            app.manage(Desktop {
                location: Arc::new(std::sync::RwLock::new(location)),
                startup,
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            workspace,
            location::location_status,
            location::location_recover,
            location::location_plan,
            location::location_apply,
            ready,
            ocr::recognize_image,
            file_picker::choose_cli,
            file_picker::choose_observation
        ])
        .build(tauri::generate_context!())
        .expect("无法创建 MixWork 窗口")
        .run(|handle, event| {
            if let RunEvent::WindowEvent {
                event: tauri::WindowEvent::Destroyed,
                ..
            } = event
            {
                handle.exit(0)
            }
        })
}

// The WebView can propose a new executable, but only the native host can
// confirm it. A stale revision cannot commit a different request after approval.
fn confirm_registration(
    app: &tauri::AppHandle,
    work: &Client,
    revision: i64,
    id: Option<&str>,
    spec: &providers::catalog::Spec,
) -> anyhow::Result<()> {
    use anyhow::ensure;
    spec.validate()?;
    if let Some(id) = id {
        let saved = work.dispatch(Request::ProviderCatalog)?;
        ensure!(
            saved["revision"] == revision,
            "服务已变化，请重新打开管理页。"
        );
        let entry = saved["entries"]
            .as_array()
            .and_then(|list| list.iter().find(|e| e["id"] == id))
            .ok_or_else(|| anyhow::anyhow!("未找到此服务。"))?;
        if entry["command"] == serde_json::json!(spec.command)
            && entry["args"] == serde_json::json!(spec.args)
        {
            return Ok(());
        }
    }
    let details=format!("该命令将以你的用户权限运行，可访问本机文件和网络。请核对程序与每个参数，仅允许可信的只读工具。\n\n程序\n{}\n\n参数\n{}",spec.command.display(),serde_json::to_string_pretty(&spec.args)?);
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(approve_cli(&details));
    })?;
    ensure!(rx.recv().unwrap_or(false), "已取消，服务设置未更改。");
    Ok(())
}

#[cfg(target_os = "macos")]
fn approve_cli(details: &str) -> bool {
    use objc2_app_kit::{NSAlert, NSAlertSecondButtonReturn};
    use objc2_foundation::NSString;
    let Some(thread) = objc2::MainThreadMarker::new() else {
        return false;
    };
    let alert = NSAlert::new(thread);
    alert.setMessageText(&NSString::from_str("允许 MixWork 调用这个程序？"));
    alert.setInformativeText(&NSString::from_str(details));
    alert.addButtonWithTitle(&NSString::from_str("取消"));
    alert.addButtonWithTitle(&NSString::from_str("允许调用"));
    alert.runModal() == NSAlertSecondButtonReturn
}

#[cfg(windows)]
fn approve_cli(details: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO,
    };
    let encode = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    let title = encode("允许 MixWork 调用这个程序？");
    let text = encode(details);
    // SAFETY: the terminated UTF-16 buffers live through the synchronous dialog.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING,
        ) == IDYES
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn approve_cli(_: &str) -> bool {
    false
}
