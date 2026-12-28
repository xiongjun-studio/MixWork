//! The caller holds the workspace lease and obtains native confirmation.
//! Only managed paths are read. Manifest strings never become filesystem paths.
use anyhow::{ensure, Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, BufReader, ErrorKind},
    path::Path,
};

pub const MANIFEST: &str = "mixwork-backup.json";
const JOURNAL: &str = "mixwork.sqlite";
const CATALOG: &str = "model-services.sqlite";
const SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];
const PREFERENCES: &str = "mixwork-storage.json";
const DIRECTORIES: &[&str] = &["Knowledge", "Workspaces", "Artifacts", "Archives", "Logs"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Migrate,
    Backup,
    Restore,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    // None is an empty or non-empty directory. Some is the file's SHA-256.
    entries: BTreeMap<String, Option<String>>,
}

fn inspect(path: &Path) -> Result<Option<fs::Metadata>> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "不能处理目录联接或重解析点。"
        );
    }
    ensure!(meta.is_file() || meta.is_dir(), "不能处理链接或特殊文件。");
    Ok(Some(meta))
}

fn database(dir: &Path, name: &str) -> Result<Connection> {
    ensure!(
        inspect(&dir.join(name))?.is_some_and(|m| m.is_file()),
        "找不到 {name}。"
    );
    for suffix in SIDECARS {
        ensure!(
            inspect(&dir.join(format!("{name}{suffix}")))?.is_none_or(|m| m.is_file()),
            "数据库辅助文件异常。"
        );
    }
    Ok(Connection::open_with_flags(
        dir.join(name),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?)
}

fn check_db(db: &Connection) -> Result<()> {
    ensure!(
        db.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok",
        "数据库完整性检查未通过。"
    );
    Ok(())
}

pub fn check_idle(source: &Path) -> Result<()> {
    ensure!(
        inspect(source)?.is_some_and(|m| m.is_dir()),
        "找不到工作目录。"
    );
    ensure!(
        inspect(&source.join(MANIFEST))?.is_none(),
        "这是备份，请使用恢复功能。"
    );
    let root = source.canonicalize()?;
    let db = database(&root, JOURNAL)?;
    check_db(&db)?;
    db.prepare(
        "SELECT i.id, r.item, e.seq, q.nonce FROM items i, runs r, events e, requests q LIMIT 0",
    )
    .context("工作目录中的数据库结构不完整。")?;
    let busy: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE status IN ('queued','running'))
        OR EXISTS(SELECT 1 FROM goals WHERE state IN ('active','running','decision'))
        OR EXISTS(SELECT 1 FROM reliability_goal WHERE enabled=1)",
        [],
        |r| r.get(0),
    )?;
    ensure!(
        !busy,
        "请先暂停长期目标和值守，并等待排队和运行中的任务结束。"
    );
    ensure!(
        crate::store::verify(&db)?["ok"] == true,
        "工作目录中的操作记录校验失败。"
    );
    if inspect(&root.join(CATALOG))?.is_some() {
        let services = database(&root, CATALOG)?;
        check_db(&services)?;
        let config: String =
            services.query_row("SELECT entries FROM config WHERE singleton=1", [], |r| {
                r.get(0)
            })?;
        ensure!(
            serde_json::from_str::<serde_json::Value>(&config)?.is_array(),
            "模型服务配置损坏。"
        );
    }
    Ok(())
}

// The published directory must appear in a single step, even if a different
// process created an empty destination after our initial existence check.
fn publish(stage: &Path, target: &Path) -> io::Result<()> {
    #[cfg(unix)]
    let success = {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let from = CString::new(stage.as_os_str().as_bytes())?;
        let to = CString::new(target.as_os_str().as_bytes())?;
        #[cfg(target_os = "macos")]
        // SAFETY: both strings are NUL terminated and live for this call.
        unsafe {
            libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) == 0
        }
        #[cfg(target_os = "linux")]
        unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            ) == 0
        }
    };
    #[cfg(windows)]
    let success = {
        use std::os::windows::ffi::OsStrExt;
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        let (from, to) = (wide(stage), wide(target));
        // SAFETY: canonical parent paths and validated filenames, terminated and retained.
        unsafe {
            windows_sys::Win32::Storage::FileSystem::MoveFileW(from.as_ptr(), to.as_ptr()) != 0
        }
    };
    if !success {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn copy_regular(src: &Path, dst: &Path) -> Result<()> {
    let mut input = fs::OpenOptions::new();
    input.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        input.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = input.open(src)?;
    let before = file.metadata()?;
    ensure!(before.is_file(), "资料中存在特殊文件。");
    let mut output = File::create_new(dst)?;
    let size = io::copy(&mut file, &mut output)?;
    output.sync_all()?;
    let after = file.metadata()?;
    ensure!(
        size == before.len() && size == after.len() && before.modified()? == after.modified()?,
        "复制期间文件发生变化，请保存后重试。"
    );
    Ok(())
}

fn collect(source: &Path, stage: &Path, mode: Mode) -> Result<Manifest> {
    let mut entries = BTreeMap::new();
    let mut paths = Vec::new();
    for &name in DIRECTORIES {
        if let Some(meta) = inspect(&source.join(name))? {
            ensure!(meta.is_dir(), "目录 {name} 已被同名文件占用。");
            paths.push(std::path::PathBuf::from(name));
        }
    }
    for name in [JOURNAL, CATALOG, PREFERENCES] {
        if let Some(meta) = inspect(&source.join(name))? {
            ensure!(meta.is_file(), "{name} 不是常规文件。");
            paths.push(std::path::PathBuf::from(name));
        } else {
            ensure!(name != JOURNAL, "找不到工作台数据库。");
        }
    }
    while let Some(path) = paths.pop() {
        let from = source.join(&path);
        let to = stage.join(&path);
        let meta = inspect(&from)?.context("复制期间目录内容发生变化。")?;
        let key = path
            .to_str()
            .context("文件路径无法编码为 UTF-8。")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        if meta.is_dir() {
            fs::create_dir(&to)?;
            for entry in fs::read_dir(&from)? {
                let entry = entry?;
                let name = entry.file_name();
                // Merely browsing a backup can regenerate these shell caches.
                if mode != Mode::Migrate
                    && (name == ".DS_Store" || name == "Thumbs.db")
                    && entry.file_type()?.is_file()
                {
                    continue;
                }
                paths.push(path.join(name));
            }
            entries.insert(key, None);
            continue;
        }
        if mode != Mode::Restore && matches!(key.as_str(), JOURNAL | CATALOG) {
            // Includes committed rows still in WAL. No live sidecar files are copied.
            database(source, &key)?.backup(rusqlite::MAIN_DB, &to, None)?;
            Connection::open(&to)?.execute_batch("PRAGMA journal_mode=DELETE;")?;
        } else {
            copy_regular(&from, &to).with_context(|| format!("无法复制 {key}。"))?;
        }
        if mode != Mode::Migrate {
            let mut hash = Sha256::new();
            io::copy(&mut File::open(&to)?, &mut hash)?;
            entries.insert(key, Some(format!("{:x}", hash.finalize())));
        }
    }
    Ok(Manifest {
        version: 1,
        entries,
    })
}

pub fn copy_workspace(source: &Path, target: &Path, mode: Mode) -> Result<()> {
    ensure!(
        source.is_absolute() && target.is_absolute(),
        "请使用绝对路径。"
    );
    ensure!(
        inspect(source)?.is_some_and(|m| m.is_dir()),
        "找不到原目录。"
    );
    let source = source.canonicalize()?;
    let parent = target.parent().context("请选择目标位置。")?;
    ensure!(
        inspect(parent)?.is_some_and(|m| m.is_dir()),
        "目标的上级目录不可用。"
    );
    let parent = parent.canonicalize()?;
    ensure!(!parent.starts_with(&source), "目标位置不能在原目录内。");
    let target = parent.join(target.file_name().context("缺少目标文件夹名称。")?);
    ensure!(
        inspect(&target)?.is_none(),
        "目标目录已存在，未覆盖任何文件。"
    );
    let marker = source.join(MANIFEST);
    let expected = if mode == Mode::Restore {
        ensure!(
            inspect(&marker)?.is_some_and(|m| m.is_file()),
            "请选择含有 {MANIFEST} 的备份目录。"
        );
        let manifest: Manifest = serde_json::from_reader(BufReader::new(File::open(marker)?))
            .context("无法读取备份清单。")?;
        ensure!(manifest.version == 1, "不支持此备份版本。");
        // A backup is deliberately self-contained. Never silently discard
        // edits made after someone opened its SQLite files in another app.
        for name in [JOURNAL, CATALOG] {
            for suffix in SIDECARS {
                ensure!(
                    inspect(&source.join(format!("{name}{suffix}")))?.is_none(),
                    "备份中出现了数据库辅助文件，请选择未被修改的备份。"
                );
            }
        }
        Some(manifest)
    } else {
        ensure!(inspect(&marker)?.is_none(), "这是备份，请使用恢复功能。");
        None
    };
    let stage = tempfile::Builder::new()
        .prefix(".mixwork-copy-")
        .tempdir_in(&parent)?;
    let manifest = collect(&source, stage.path(), mode)?;
    if let Some(expected) = expected {
        ensure!(
            expected.entries == manifest.entries,
            "备份校验失败，文件缺失或内容已改变。"
        );
    }
    check_idle(stage.path())?;
    if mode == Mode::Backup {
        let mut file = File::create_new(stage.path().join(MANIFEST))?;
        serde_json::to_writer(&mut file, &manifest)?;
        file.sync_all()?;
    }
    publish(stage.path(), &target).context("无法保存新目录，原目录已保留。")?;
    let _ = stage.keep();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn backup_preserves_live_wal_and_managed_files_without_runtime_state() -> Result<()> {
        let root = tempfile::tempdir()?;
        let src = root.path().join("测试 目录");
        let backup = root.path().join("我的备份");
        let restored = root.path().join("恢复");
        let migrated = root.path().join("新位置");
        fs::create_dir(&src)?;
        let mut store = Store::open(&src.join(JOURNAL), true)?;
        let audit = store.verify()?;
        assert!(audit["count"].as_i64().unwrap() > 0);
        assert!(src.join("mixwork.sqlite-wal").exists());
        let _catalog = crate::providers::catalog::Catalog::open(&src);
        for name in DIRECTORIES {
            fs::create_dir_all(src.join(name).join("保留空目录"))?;
            fs::write(src.join(name).join("原文.txt"), b"original")?;
        }
        fs::write(src.join(PREFERENCES), r#"{"local_exports":true}"#)?;
        fs::create_dir(src.join("Temp"))?;
        for name in [
            "owner.sqlite",
            "desktop-ipc-v20.json",
            "Temp/stale",
            "unmanaged",
        ] {
            fs::write(src.join(name), b"skip")?;
        }
        copy_workspace(&src, &backup, Mode::Backup)?;
        assert!(backup.join(MANIFEST).is_file());
        assert!(check_idle(&backup).is_err());
        fs::write(backup.join("Knowledge/.DS_Store"), b"cache")?;
        copy_workspace(&backup, &restored, Mode::Restore)?;
        copy_workspace(&src, &migrated, Mode::Migrate)?;
        for dir in [&restored, &migrated] {
            assert_eq!(Store::open(&dir.join(JOURNAL), false)?.verify()?, audit);
            assert!(dir.join(CATALOG).is_file());
            assert_eq!(
                fs::read(dir.join(PREFERENCES))?,
                fs::read(src.join(PREFERENCES))?
            );
            for name in DIRECTORIES {
                assert!(dir.join(name).join("保留空目录").is_dir());
                assert_eq!(fs::read(dir.join(name).join("原文.txt"))?, b"original");
            }
            for name in [
                "Temp",
                "owner.sqlite",
                "desktop-ipc-v20.json",
                "unmanaged",
                MANIFEST,
            ] {
                assert!(!dir.join(name).exists());
            }
        }
        assert_eq!(store.verify()?, audit);
        Ok(())
    }

    #[test]
    fn altered_snapshots_and_occupied_or_nested_destinations_fail_closed() -> Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("source");
        let target = root.path().join("target");
        let backup = root.path().join("backup");
        fs::create_dir(&source)?;
        Store::open(&source.join(JOURNAL), false)?;
        fs::create_dir(source.join("Knowledge"))?;
        fs::write(source.join("Knowledge/plan.md"), "ok")?;
        assert!(copy_workspace(&source, &source.join("Knowledge/sub"), Mode::Migrate).is_err());
        copy_workspace(&source, &backup, Mode::Backup)?;
        let sidecar = backup.join("mixwork.sqlite-wal");
        fs::write(&sidecar, b"changed")?;
        assert!(copy_workspace(&backup, &target, Mode::Restore).is_err());
        fs::remove_file(sidecar)?;
        fs::write(backup.join("Knowledge/plan.md"), "changed")?;
        assert!(copy_workspace(&backup, &target, Mode::Restore).is_err());
        assert!(!target.exists());
        fs::remove_file(backup.join("Knowledge/plan.md"))?;
        assert!(copy_workspace(&backup, &target, Mode::Restore).is_err());
        assert_eq!(fs::read_dir(root.path())?.count(), 2);
        fs::create_dir(&target)?;
        assert!(publish(&source, &target).is_err());
        assert!(copy_workspace(&source, &target, Mode::Migrate).is_err());
        assert_eq!(fs::read(source.join("Knowledge/plan.md"))?, b"ok");
        Ok(())
    }

    #[test]
    fn invalid_or_busy_source_is_not_published() -> Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("source");
        let target = root.path().join("target");
        fs::create_dir(&source)?;
        let db = source.join(JOURNAL);
        Connection::open(&db)?.execute_batch("CREATE TABLE unrelated(value INTEGER)")?;
        assert!(copy_workspace(&source, &target, Mode::Backup).is_err());
        let mut store = Store::open(&db, false)?;
        store.submit(None, "测试", "test-local", "run")?;
        assert!(copy_workspace(&source, &target, Mode::Backup).is_err());
        assert!(!target.exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn linked_files_in_managed_folders_are_rejected() -> Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("source");
        let target = root.path().join("target");
        fs::create_dir_all(source.join("Knowledge"))?;
        Store::open(&source.join(JOURNAL), false)?;
        std::os::unix::fs::symlink(root.path(), source.join("Knowledge/link"))?;
        assert!(copy_workspace(&source, &target, Mode::Backup).is_err());
        assert!(!target.exists());
        Ok(())
    }
}
