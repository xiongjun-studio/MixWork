//! Desktop-only workspace selection. A launch directory is a stable anchor.
//! Resolve it once: pointers inside a selected workspace are never followed.
use crate::{
    file_picker,
    runtime::Request,
    service::Client,
    snapshot::{self, Mode},
    Desktop,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use tauri::State;
use uuid::Uuid;

const POINTER: &str = "mixwork-location.json";
const DB: &str = "mixwork.sqlite";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Preference {
    directory: Option<PathBuf>,
}

fn read_pointer(home: &Path) -> Result<Option<Vec<u8>>> {
    let file = home.join(POINTER);
    match fs::symlink_metadata(&file) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        result => {
            let meta = result?;
            ensure!(
                meta.is_file() && meta.len() < 128 * 1024,
                "工作目录设置文件异常。"
            );
            Ok(Some(fs::read(file)?))
        }
    }
}

pub fn selected(home: &Path) -> Result<Option<PathBuf>> {
    let Some(bytes) = read_pointer(home)? else {
        return Ok(None);
    };
    let pref: Preference =
        serde_json::from_slice(&bytes).context("工作目录设置损坏，请重新选择已有工作区。")?;
    let dir = pref.directory.unwrap_or_else(|| home.to_owned());
    ensure!(
        dir.is_absolute() && dir.join(DB).is_file(),
        "上次工作目录不可用，请连接原磁盘后重试，或选择其他工作区。"
    );
    ensure!(
        !dir.join(snapshot::MANIFEST).try_exists()?,
        "备份不能直接打开，请先恢复。"
    );
    Ok(Some(dir))
}

fn save(home: &Path, target: &Path) -> Result<()> {
    fs::create_dir_all(home)?;
    let mut file = tempfile::NamedTempFile::new_in(home)?;
    let pref = Preference {
        directory: (home != target).then(|| target.to_owned()),
    };
    serde_json::to_writer(&mut file, &pref)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(home.join(POINTER))
        .context("无法保存工作目录，原设置未更改")?;
    Ok(())
}

#[derive(Copy, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Default,
    Open,
    Migrate,
    Backup,
    Restore,
}

#[derive(Serialize)]
struct Plan {
    action: Action,
    token: String,
    source: Option<PathBuf>,
    target: PathBuf,
    existing: bool,
}

fn valid_workspace(dir: &Path) -> Result<bool> {
    ensure!(dir.is_absolute(), "请选择绝对路径");
    ensure!(
        !dir.join(snapshot::MANIFEST).try_exists()?,
        "这是备份。请使用「恢复备份」。"
    );
    if dir.join(DB).try_exists()? {
        ensure!(
            fs::symlink_metadata(dir.join(DB))?.is_file(),
            "工作区数据库无效。"
        );
        return Ok(true);
    }
    for entry in fs::read_dir(dir)? {
        let file = entry?;
        ensure!(
            file.file_type()?.is_file()
                && matches!(
                    file.file_name().to_str(),
                    Some(
                        ".DS_Store"
                            | "desktop.ini"
                            | "Thumbs.db"
                            | "mixwork-location.lock"
                            | "mixwork-location.json"
                    )
                ),
            "请选择空文件夹或包含 mixwork.sqlite 的已有工作区。"
        );
    }
    Ok(false)
}

pub struct Locations {
    home: PathBuf,
    pub client: Option<Client>,
    active: Option<PathBuf>,
    downloads: Option<PathBuf>,
    error: Option<String>,
    plan: Option<Plan>,
    pub epoch: u32,
    previous: Option<Vec<u8>>,
    notify: Arc<dyn Fn() + Send + Sync>,
}
impl Locations {
    pub fn new(
        notify: impl Fn() + Send + Sync + 'static,
        home: PathBuf,
        downloads: Option<PathBuf>,
        explicit: bool,
        import: bool,
    ) -> Self {
        let mut state = Self {
            notify: Arc::new(notify),
            previous: read_pointer(&home).ok().flatten(),
            home,
            client: None,
            active: None,
            downloads,
            error: None,
            plan: None,
            epoch: 0,
        };
        let initial = state.initial(explicit, import);
        match initial {
            Ok(Some(dir)) => {
                state.client = Some(state.connect(&dir, import));
                state.active = Some(dir);
            }
            Err(e) => state.error = Some(e.to_string()),
            _ => {}
        }
        state
    }
    fn initial(&self, explicit: bool, import: bool) -> Result<Option<PathBuf>> {
        if let Some(dir) = selected(&self.home)? {
            ensure!(!import, "已有工作目录，不能再次导入。");
            return Ok(Some(dir));
        }
        ensure!(
            !self.home.join(snapshot::MANIFEST).try_exists()?,
            "备份只能通过恢复功能打开。"
        );
        Ok((explicit || import || self.home.join(DB).try_exists()?).then(|| self.home.clone()))
    }
    fn connect(&self, dir: &Path, import: bool) -> Client {
        let notify = self.notify.clone();
        Client::new(dir.into(), self.downloads.clone(), import, move || {
            notify();
        })
    }
    fn status(&self) -> Value {
        json!({"home":self.home,"active":self.active,"epoch":self.epoch,"error":self.error})
    }
    fn outside_current(&self, target: &Path) -> Result<()> {
        if let Some(active) = &self.active {
            let nearest = target
                .ancestors()
                .find(|p| p.exists())
                .context("目录不可用")?
                .canonicalize()?;
            ensure!(
                !nearest.starts_with(active.canonicalize()?),
                "请选择当前工作目录以外的位置。"
            );
        }
        Ok(())
    }

    fn prepare(
        &mut self,
        action: Action,
        mut pick: impl FnMut(&str) -> Result<Option<PathBuf>>,
    ) -> Result<Value> {
        use Action::*;
        self.plan = None;
        let mut source = self.active.clone();
        let mut existing = false;
        let target = match action {
            Default => {
                ensure!(
                    !self.home.join(snapshot::MANIFEST).try_exists()?,
                    "不能把备份当作工作区。"
                );
                existing = self.home.join(DB).try_exists()?;
                ensure!(
                    !self.home.join(POINTER).exists() || existing || self.error.is_none(),
                    "原数据库不可用，请选择已有工作区或新的空文件夹。"
                );
                self.home.clone()
            }
            Open => {
                let Some(path) = pick("选择已有工作区或新的空文件夹")? else {
                    return Ok(Value::Null);
                };
                existing = valid_workspace(&path)?;
                path
            }
            Backup | Migrate | Restore => {
                if action == Restore {
                    let Some(dir) = pick("第一步 · 选择 MixWork 备份文件夹")? else {
                        return Ok(Value::Null);
                    };
                    ensure!(
                        dir.join(snapshot::MANIFEST).is_file(),
                        "没有找到 mixwork-backup.json，请选择备份文件夹本身。"
                    );
                    source = Some(dir);
                }
                ensure!(source.is_some(), "请先打开工作区。");
                let (prompt, name) = match action {
                    Backup => ("选择备份存放位置，将新建备份文件夹", "Backup"),
                    Restore => ("第二步 · 选择恢复位置，将新建工作区", "Restored"),
                    _ => ("选择迁移位置，将新建工作区", "Data"),
                };
                let Some(parent) = pick(prompt)? else {
                    return Ok(Value::Null);
                };
                parent.join(format!(
                    "MixWork-{name}-{}-{}",
                    chrono::Local::now().format("%Y%m%d-%H%M%S"),
                    &Uuid::new_v4().to_string()[..6]
                ))
            }
        };
        ensure!(target.is_absolute(), "请选择本机文件夹。");
        self.outside_current(&target)?;
        let plan = Plan {
            token: Uuid::new_v4().to_string(),
            source,
            target,
            action,
            existing,
        };
        let result = serde_json::to_value(&plan)?;
        self.plan = Some(plan);
        Ok(result)
    }

    fn apply(&mut self, token: &str) -> Result<Value> {
        let plan = self
            .plan
            .take()
            .filter(|p| p.token == token)
            .context("选择已过期，请重新选择。")?;
        use Action::*;
        let target = &plan.target;
        // Serialise preference commits from different windows using the same
        // launcher even when the selected directories differ.
        fs::create_dir_all(&self.home)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.home.join("mixwork-location.lock"))?;
        lock.try_lock().context("另一个窗口正在操作工作目录。")?;
        ensure!(
            read_pointer(&self.home)? == self.previous,
            "其他窗口已更改工作目录，请重新打开应用。"
        );
        let _lease = self.client.as_ref().map(Client::hold_storage).transpose()?;
        if let Some(dir) = self.active.as_ref() {
            snapshot::check_idle(dir)?;
        }
        self.outside_current(target)?;
        match plan.action {
            Migrate | Backup | Restore => {
                let mode = match plan.action {
                    Backup => Mode::Backup,
                    Restore => Mode::Restore,
                    _ => Mode::Migrate,
                };
                snapshot::copy_workspace(
                    plan.source.as_deref().context("缺少来源目录")?,
                    target,
                    mode,
                )?;
                if plan.action == Backup {
                    return Ok(json!({"saved":target}));
                }
            }
            Default | Open => {
                if plan.action == Open {
                    ensure!(
                        valid_workspace(target)? == plan.existing,
                        "工作目录内容已变化，请重新选择。"
                    );
                } else {
                    ensure!(
                        target.join(DB).try_exists()? == plan.existing,
                        "默认目录已变化，请重新选择。"
                    );
                }
                if plan.existing {
                    snapshot::check_idle(target)?
                }
            }
        }
        let next = self.connect(target, false);
        next.dispatch(Request::Overview)
            .context("新工作区启动失败，原工作区未切换")?;
        save(&self.home, target)?;
        self.previous = read_pointer(&self.home).ok().flatten();
        self.active = Some(target.clone());
        self.client = Some(next);
        self.error = None;
        self.epoch += 1;
        Ok(self.status())
    }
}

#[tauri::command]
pub fn location_status(state: State<'_, Desktop>) -> Result<Value, String> {
    let current = state.location.read().map_err(|_| "工作目录暂时不可用")?;
    Ok(current.as_ref().map_err(Clone::clone)?.status())
}

// Recovery is only possible before the first successful subscription.
// A live session must always pass the idle checks.
#[tauri::command]
pub fn location_recover(state: State<'_, Desktop>) -> Result<Value, String> {
    let mut current = state.location.try_write().map_err(|_| "工作区仍在启动")?;
    let session = current.as_mut().map_err(|s| s.clone())?;
    if session.client.as_ref().is_some_and(Client::has_connected) {
        return Err("请先检查原工作区".into());
    }
    session.client = None;
    session.active = None;
    session.plan = None;
    session.epoch += 1;
    Ok(session.status())
}

#[tauri::command]
pub fn location_plan(
    window: tauri::Window,
    state: State<'_, Desktop>,
    action: Action,
) -> Result<Value, String> {
    let mut current = state
        .location
        .try_write()
        .map_err(|_| "正在处理其他请求，请稍后再试。")?;
    current
        .as_mut()
        .map_err(|s| s.clone())?
        .prepare(action, |title| file_picker::directory(&window, title))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn location_apply(state: State<'_, Desktop>, token: String) -> Result<Value, String> {
    let state = state.location.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut current = state.write().map_err(|_| "工作目录暂时不可用")?;
        current
            .as_mut()
            .map_err(|s| s.clone())?
            .apply(&token)
            .map_err(|e| format!("{e:#}"))
    })
    .await
    .map_err(|_| "操作中断，请重新检查工作目录。".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choose(state: &mut Locations, action: Action, paths: &[&Path]) -> Result<Value> {
        let mut dirs = paths.iter();
        let plan = state.prepare(action, |_| Ok(dirs.next().map(|d| d.to_path_buf())))?;
        state.apply(plan["token"].as_str().context("未创建计划")?)
    }

    #[test]
    fn missing_disk_does_not_create_an_empty_journal_or_change_the_pointer() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path().join("设置");
        let target = dir.path().join("offline");
        save(&home, &target)?;
        let previous = read_pointer(&home)?;
        let mut session = Locations::new(|| {}, home.clone(), None, false, false);
        assert!(session.client.is_none() && session.error.is_some());
        assert_eq!(session.prepare(Action::Open, |_| Ok(None))?, Value::Null);
        assert!(session.apply("unapproved").is_err());
        assert_eq!(read_pointer(&home)?, previous);
        assert!(!target.exists() && !home.join(DB).exists());
        Ok(())
    }

    #[test]
    fn first_run_only_accepts_a_confirmed_plan_and_rechecks_emptiness() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path().join("anchor");
        let mut session = Locations::new(|| {}, home.clone(), None, false, false);
        assert!(session.active.is_none() && !home.exists());
        let target = dir.path().join("empty");
        fs::create_dir(&target)?;
        let pick = |_: &str| Ok(Some(target.clone()));
        session.prepare(Action::Open, pick)?;
        assert!(session.apply("wrong").is_err());
        let plan = session.prepare(Action::Open, pick)?;
        fs::write(target.join("personal.txt"), b"test")?;
        assert!(session.apply(plan["token"].as_str().unwrap()).is_err());
        assert!(session.prepare(Action::Open, pick).is_err());
        assert!(!target.join(DB).exists() && !home.join(POINTER).exists());
        Ok(())
    }

    #[test]
    #[ignore = "requires MIXWORK_TEST_BINARY pointing to the built desktop service"]
    fn real_service_switch_migrate_backup_restore_and_reopen() -> Result<()> {
        use std::time::{Duration, Instant};
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let home = root.join("工作台 甲");
        let open = || Locations::new(|| {}, home.clone(), None, false, false);
        let mut session = open();
        let start = choose(&mut session, Action::Default, &[])?;
        assert_eq!(start["active"], json!(home));
        assert_eq!(selected(&home)?, Some(home.clone()));
        let file = Path::new("Knowledge").join("记录.md");
        fs::create_dir(home.join("Knowledge"))?;
        fs::write(home.join(&file), "版本一")?;
        let backup = choose(&mut session, Action::Backup, &[root])?;
        let backup = PathBuf::from(backup["saved"].as_str().unwrap());
        assert!(backup.join(snapshot::MANIFEST).is_file());
        assert!(session
            .prepare(Action::Open, |_| Ok(Some(backup.clone())))
            .is_err());
        fs::write(home.join(&file), "版本二")?;
        assert!(session
            .prepare(Action::Migrate, |_| Ok(Some(home.clone())))
            .is_err());
        let moved = choose(&mut session, Action::Migrate, &[root])?;
        let target = PathBuf::from(moved["active"].as_str().unwrap());
        assert_eq!(fs::read_to_string(target.join(&file))?, "版本二");
        assert_eq!(fs::read_to_string(home.join(&file))?, "版本二");
        assert_eq!(selected(&home)?, Some(target.clone()));
        let second = Client::new(target.clone(), None, false, || {});
        second.dispatch(Request::Overview)?;
        assert!(choose(&mut session, Action::Backup, &[root]).is_err());
        drop(second);
        std::thread::sleep(Duration::from_millis(100));
        let restore = choose(&mut session, Action::Restore, &[&backup, root])?;
        let restored = PathBuf::from(restore["active"].as_str().unwrap());
        assert_eq!(fs::read_to_string(restored.join(&file))?, "版本一");
        fs::write(backup.join(&file), "损坏")?;
        assert!(choose(&mut session, Action::Restore, &[&backup, root]).is_err());
        assert_eq!(selected(&home)?, Some(restored.clone()));
        session
            .client
            .as_ref()
            .unwrap()
            .dispatch(Request::Overview)?;
        let empty = root.join("项目 B");
        fs::create_dir(&empty)?;
        choose(&mut session, Action::Open, &[&empty])?;
        assert!(!empty.join(&file).exists());
        choose(&mut session, Action::Open, &[&home])?;
        assert_eq!(session.active.as_ref(), Some(&home));
        drop(session);
        let again = open();
        assert_eq!(again.active.as_ref(), Some(&home));
        again.client.as_ref().unwrap().dispatch(Request::Overview)?;
        drop(again);
        let end = Instant::now() + Duration::from_secs(7);
        while [&home, &target, &restored, &empty]
            .iter()
            .any(|d| d.join("desktop-ipc-v20.json").exists())
        {
            assert!(Instant::now() < end, "a subscription remained open");
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
}
