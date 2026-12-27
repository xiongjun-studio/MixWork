//! User-initiated native single-file chooser. Selection only fills the setup
//! form. The service checks the path and size again on each observation.
#[tauri::command]
pub fn choose_observation(window: tauri::Window) -> Result<Option<String>, String> {
    choose(window, false)
}
#[tauri::command]
pub fn choose_cli(window: tauri::Window) -> Result<Option<String>, String> {
    choose(window, true)
}
fn choose(window: tauri::Window, cli: bool) -> Result<Option<String>, String> {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
        let _ = (window, cli);
        let thread = objc2::MainThreadMarker::new().ok_or("请从工作台窗口选择文件")?;
        let picker = NSOpenPanel::openPanel(thread);
        picker.setCanChooseDirectories(false);
        picker.setAllowsMultipleSelection(false);
        if picker.runModal() != NSModalResponseOK {
            return Ok(None);
        }
        Ok(picker.URL().and_then(|u| u.path()).map(|s| s.to_string()))
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Controls::Dialogs::*;
        let mut path = vec![0u16; 32768];
        let filter: Vec<u16> = if cli {
            "可执行文件 (*.exe)\0*.exe\0\0"
        } else {
            "文本文件 (*.md, *.txt)\0*.md;*.txt\0\0"
        }
        .encode_utf16()
        .collect();
        let mut opts = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: window.hwnd().map_err(|e| e.to_string())?.0,
            lpstrFile: path.as_mut_ptr(),
            nMaxFile: path.len() as u32,
            lpstrFilter: filter.as_ptr(),
            Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };
        // SAFETY: the path and filter buffers remain live for the entire
        // synchronous call. Selection returns a single terminated UTF-16 path.
        if unsafe { GetOpenFileNameW(&mut opts) } == 0 {
            if unsafe { CommDlgExtendedError() } != 0 {
                return Err("无法打开文件选择器".into());
            }
            return Ok(None);
        }
        let end = path.iter().position(|n| *n == 0).ok_or("文件路径过长")?;
        String::from_utf16(&path[..end])
            .map(Some)
            .map_err(|_| "无法读取文件名".to_string())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (window, cli);
        Err("请直接填写文件绝对路径".into())
    }
}

// Keep filesystem authority in the native picker. The page receives a review
// of the selection but cannot supply a path to the transfer operation.
pub fn directory(
    window: &tauri::Window,
    title: &str,
) -> anyhow::Result<Option<std::path::PathBuf>> {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
        use objc2_foundation::NSString;
        let _ = window;
        let thread =
            objc2::MainThreadMarker::new().ok_or_else(|| anyhow::anyhow!("请从工作台选择目录"))?;
        let panel = NSOpenPanel::openPanel(thread);
        panel.setTitle(Some(&NSString::from_str(title)));
        panel.setCanChooseDirectories(true);
        panel.setCanChooseFiles(false);
        panel.setCanCreateDirectories(true);
        panel.setAllowsMultipleSelection(false);
        if panel.runModal() != NSModalResponseOK {
            return Ok(None);
        }
        Ok(panel
            .URL()
            .and_then(|u| u.path())
            .map(|s| s.to_string().into()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::{System::Com::CoTaskMemFree, UI::Shell::*};
        let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
        let opts = BROWSEINFOW {
            hwndOwner: window.hwnd()?.0,
            lpszTitle: title.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            ..Default::default()
        };
        let mut path = vec![0u16; 32768];
        // The window thread is the WebView's COM apartment. The shell owns the
        // item until we free it. All buffers outlive the synchronous dialog.
        unsafe {
            let item = SHBrowseForFolderW(&opts);
            if item.is_null() {
                return Ok(None);
            }
            let ok = SHGetPathFromIDListEx(item, path.as_mut_ptr(), path.len() as u32, 0);
            CoTaskMemFree(item.cast());
            anyhow::ensure!(ok != 0, "请选择本地文件夹");
        }
        let end = path
            .iter()
            .position(|c| *c == 0)
            .ok_or_else(|| anyhow::anyhow!("路径过长"))?;
        Ok(Some(std::ffi::OsString::from_wide(&path[..end]).into()))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (window, title);
        anyhow::bail!("当前系统不支持目录选择")
    }
}
