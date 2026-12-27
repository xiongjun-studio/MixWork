//! The database directory is the workspace root, including on upgrades. Only
//! explicit exports leave SQLite. No directory grants a model access to files.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Folder {
    Root,
    Knowledge,
    Artifacts,
    Archives,
    Logs,
    Goal,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    local_exports: bool,
}

pub struct Storage {
    root: PathBuf,
    downloads: Option<PathBuf>,
}

// Reject links and Windows junctions in managed child directories. A file
// already occupying a reserved name must never be renamed or replaced.
fn ordinary(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return false;
        }
    }
    !meta.file_type().is_symlink()
}

fn child(parent: &Path, name: &str) -> Result<PathBuf> {
    let path = parent.join(name);
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        let mut builder = builder;
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
        builder
    };
    if let Err(e) = builder.create(&path) {
        if e.kind() != ErrorKind::AlreadyExists {
            return Err(e).with_context(|| format!("无法创建 {name}，请检查工作目录权限"));
        }
    }
    let meta = fs::symlink_metadata(&path)?;
    ensure!(
        meta.is_dir() && ordinary(&meta),
        "{name} 已被文件或链接占用，未写入"
    );
    Ok(path)
}

impl Storage {
    pub fn new(dir: &Path, downloads: Option<PathBuf>) -> Result<Self> {
        Ok(Self {
            root: std::path::absolute(dir)?,
            downloads,
        })
    }

    pub fn folder(&self, folder: Folder, id: Option<&str>) -> Result<PathBuf> {
        match folder {
            Folder::Root => Ok(self.root.clone()),
            Folder::Knowledge => child(&self.root, "Knowledge"),
            Folder::Artifacts => child(&self.root, "Artifacts"),
            Folder::Archives => child(&self.root, "Archives"),
            Folder::Logs => child(&self.root, "Logs"),
            Folder::Goal => {
                let id = id.context("缺少目标编号")?;
                let parsed = uuid::Uuid::parse_str(id).context("无效的目标编号")?;
                ensure!(parsed.to_string() == id, "无效的目标编号");
                child(&child(&self.root, "Workspaces")?, id)
            }
        }
    }

    // Each invocation gets a new TempDir. Only the owning guard cleans it up.
    // Do not scan or recursively delete another process's abandoned directory.
    pub fn scratch(&self) -> Result<TempDir> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("mixwork-cli-");
        self.temp_parent()
            .and_then(|dir| Ok(builder.tempdir_in(dir)?))
            .or_else(|_| builder.tempdir().context("无法创建 CLI 临时目录"))
    }

    fn temp_parent(&self) -> Result<PathBuf> {
        let path = child(&self.root, "Temp")?;
        // Some third-party Windows CLIs still use MAX_PATH.
        #[cfg(windows)]
        ensure!(path.as_os_str().len() < 200, "临时目录路径过长");
        Ok(path)
    }

    fn preference_file(&self) -> PathBuf {
        self.root.join("mixwork-storage.json")
    }

    fn local_exports(&self) -> Result<bool> {
        let path = self.preference_file();
        let meta = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            result => result?,
        };
        ensure!(
            ordinary(&meta) && meta.is_file() && meta.len() <= 1024,
            "请检查 mixwork-storage.json，未写入"
        );
        let prefs: Preferences = serde_json::from_reader(fs::File::open(path)?)
            .context("无法解析 mixwork-storage.json，未覆盖原文件")?;
        Ok(prefs.local_exports)
    }

    pub fn set_exports(&self, enabled: bool) -> Result<()> {
        if self.local_exports()? == enabled {
            return Ok(());
        }
        if enabled {
            for folder in [Folder::Artifacts, Folder::Archives, Folder::Logs] {
                self.folder(folder, None)?;
            }
        }
        let mut tmp = NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(
            &mut tmp,
            &Preferences {
                local_exports: enabled,
            },
        )?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.preference_file())
            .context("无法保存导出位置，请检查权限")?;
        Ok(())
    }

    pub fn destination(&self, kind: Folder) -> Result<(PathBuf, bool)> {
        if self.local_exports()? {
            Ok((self.folder(kind, None)?, true))
        } else {
            Ok((
                self.downloads.clone().context("没有找到系统下载目录")?,
                false,
            ))
        }
    }

    pub fn info(&self) -> Value {
        let local = self.local_exports();
        json!({
            "root": self.root.to_string_lossy(),
            "downloads": self.downloads,
            "local": local.as_ref().ok(),
            "error": local.err().map(|e|e.to_string()),
            "temp":self.temp_parent().ok(),
        })
    }
}

pub fn open(path: &Path) -> Result<()> {
    #[cfg(windows)]
    let opener = PathBuf::from(std::env::var_os("SystemRoot").context("无法定位资源管理器")?)
        .join("explorer.exe");
    #[cfg(target_os = "macos")]
    let opener = "/usr/bin/open";
    #[cfg(not(any(windows, target_os = "macos")))]
    let opener = "xdg-open";
    let mut child = std::process::Command::new(opener)
        .arg(path)
        .spawn()
        .context("无法打开目录")?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_is_private_and_cleanup_only_affects_its_owner() -> Result<()> {
        let root = tempfile::tempdir()?;
        let storage = Storage::new(root.path(), None)?;
        let temp = child(root.path(), "Temp")?;
        let retained = child(&temp, "mixwork-cli-abandoned")?.join("keep");
        fs::write(&retained, b"keep")?;
        let first = storage.scratch()?;
        let second = storage.scratch()?;
        let path = first.path().to_owned();
        assert_eq!(path.parent(), Some(temp.as_path()));
        assert_ne!(path, second.path());
        fs::write(path.join("file"), b"temporary")?;
        drop(first);
        assert!(!path.exists());
        assert!(second.path().is_dir());
        assert_eq!(fs::read(retained)?, b"keep");
        Ok(())
    }

    #[test]
    fn conflicts_never_overwrite_existing_files_or_redirect_exports() -> Result<()> {
        let root = tempfile::tempdir()?;
        let storage = Storage::new(root.path(), Some(root.path().into()))?;
        for name in ["Artifacts", "Temp"] {
            fs::write(root.path().join(name), b"keep")?;
        }
        let fallback = storage.scratch()?;
        assert!(!fallback.path().starts_with(root.path()));
        assert!(storage.set_exports(true).is_err());
        assert!(!storage.preference_file().exists());
        for name in ["Artifacts", "Temp"] {
            assert_eq!(fs::read(root.path().join(name))?, b"keep");
        }
        fs::write(storage.preference_file(), b"corrupt")?;
        assert!(storage.destination(Folder::Logs).is_err());
        assert!(storage.set_exports(false).is_err());
        assert_eq!(fs::read(storage.preference_file())?, b"corrupt");
        Ok(())
    }

    #[test]
    fn settings_survive_restart_and_switching_back_keeps_exports() -> Result<()> {
        let root = tempfile::tempdir()?;
        let downloads = tempfile::tempdir()?;
        let open = || Storage::new(root.path(), Some(downloads.path().into()));
        let storage = open()?;
        assert_eq!(
            storage.destination(Folder::Logs)?,
            (downloads.path().into(), false)
        );
        storage.set_exports(true)?;
        let storage = open()?;
        let (dir, local) = storage.destination(Folder::Archives)?;
        assert!(local);
        assert_eq!(dir, root.path().join("Archives"));
        fs::write(dir.join("test"), b"keep")?;
        storage.set_exports(false)?;
        assert!(!open()?.destination(Folder::Archives)?.1);
        assert_eq!(fs::read(dir.join("test"))?, b"keep");
        assert!(storage.folder(Folder::Goal, Some("../outside")).is_err());
        assert!(!root.path().join("Workspaces").exists());
        let id = uuid::Uuid::new_v4().to_string();
        assert_eq!(
            storage.folder(Folder::Goal, Some(&id))?,
            root.path().join("Workspaces").join(id)
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn linked_subdirectories_are_never_used() -> Result<()> {
        let root = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let storage = Storage::new(root.path(), None)?;
        for name in ["Temp", "Knowledge", "Logs", "Workspaces"] {
            std::os::unix::fs::symlink(outside.path(), root.path().join(name))?;
        }
        assert!(storage.folder(Folder::Knowledge, None).is_err());
        assert!(storage
            .folder(Folder::Goal, Some(&uuid::Uuid::new_v4().to_string()))
            .is_err());
        assert!(storage.set_exports(true).is_err());
        let _scratch = storage.scratch()?;
        assert_eq!(fs::read_dir(outside.path())?.count(), 0);
        Ok(())
    }
}
