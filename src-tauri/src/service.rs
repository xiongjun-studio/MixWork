//! Per-data-directory worker process. UI clients hold one subscription each.
//! No HTTP listener, no network port and no credentials in launch arguments.
use crate::runtime::{Pool, Request};
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::{
    collections::HashMap,
    env, fs,
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

const ENDPOINT: &str = "desktop-ipc-v20.json";
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Serialize, Deserialize)]
struct Endpoint {
    path: PathBuf,
    key: String,
}
#[derive(Deserialize, Serialize)]
struct Frame {
    key: String,
    request: Option<Request>,
}

impl Endpoint {
    fn send(&self, request: Option<Request>) -> Result<UnixStream> {
        let mut stream = UnixStream::connect(&self.path)?;
        stream.set_read_timeout(Some(
            if matches!(&request, Some(Request::ProviderTest { .. })) {
                Duration::from_secs(40)
            } else {
                TIMEOUT
            },
        ))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        let frame = Frame {
            key: self.key.clone(),
            request,
        };
        let mut writer = BufWriter::new(&mut stream);
        serde_json::to_writer(&mut writer, &frame)?;
        writer.write_all(b"\n")?;
        writer.flush()?;
        drop(writer);
        Ok(stream)
    }
    fn listen(dir: &Path) -> Result<(Self, UnixStream)> {
        let ep: Self = serde_json::from_slice(&fs::read(dir.join(ENDPOINT))?)?;
        let mut sub = ep.send(None)?;
        let mut ack = [0];
        sub.read_exact(&mut ack)?;
        ensure!(ack == [1], "后台连接未确认");
        sub.set_read_timeout(None)?;
        Ok((ep, sub))
    }
}

pub struct Client {
    dir: PathBuf,
    downloads: Option<PathBuf>,
    import: AtomicBool,
    current: Arc<Mutex<Option<Endpoint>>>,
    subscription: Mutex<Option<UnixStream>>,
    needs_database: AtomicBool,
    notify: Arc<dyn Fn() + Send + Sync>,
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Ok(Some(stream)) = self.subscription.get_mut() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }
}

impl Client {
    pub fn new(
        dir: PathBuf,
        downloads: Option<PathBuf>,
        import: bool,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            needs_database: AtomicBool::new(dir.join("mixwork.sqlite").is_file()),
            dir,
            downloads,
            import: AtomicBool::new(import),
            current: Default::default(),
            subscription: Default::default(),
            notify: Arc::new(notify),
        }
    }
    pub fn has_connected(&self) -> bool {
        self.subscription.lock().unwrap().is_some()
    }
    fn launch(&self) -> Result<(Endpoint, UnixStream)> {
        ensure!(
            !self.needs_database.load(Ordering::Relaxed)
                || self.dir.join("mixwork.sqlite").is_file(),
            "原工作目录不可用，请重新连接磁盘。"
        );
        if let Ok(c) = Endpoint::listen(&self.dir) {
            ensure!(
                !self.import.load(Ordering::Relaxed),
                "目标数据已存在，未覆盖任何记录。"
            );
            return Ok(c);
        }
        #[cfg(not(test))]
        let binary = env::current_exe()?;
        #[cfg(test)]
        let binary = match env::var_os("MIXWORK_TEST_BINARY") {
            Some(path) => PathBuf::from(path),
            None => env::current_exe()?
                .parent()
                .and_then(Path::parent)
                .context("请先构建桌面服务")?
                .join(format!("mixwork{}", env::consts::EXE_SUFFIX)),
        };
        let mut command = Command::new(binary);
        #[cfg(test)]
        command
            .env_remove("MIXWORK_PROVIDERS_FILE")
            .env("MIXWORK_SEED", "0");
        if !self.import.load(Ordering::Relaxed) {
            command.env_remove("MIXWORK_IMPORT_DIR");
        }
        command
            .arg("--mixwork-service")
            .env("MIXWORK_DATA", &self.dir)
            .env_remove("MIXWORK_DESKTOP_DOWNLOADS")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(path) = &self.downloads {
            command.env("MIXWORK_DESKTOP_DOWNLOADS", path);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().context("无法启动本地后台服务")?;
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Ok(client) = Endpoint::listen(&self.dir) {
                thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(client);
            }
            if child.try_wait()?.is_some() {
                if let Ok(client) = Endpoint::listen(&self.dir) {
                    return Ok(client);
                }
                if let Some(msg) = fs::read_to_string(self.dir.join("desktop-start-error.txt"))
                    .ok()
                    .filter(|s| !s.is_empty())
                {
                    bail!("{msg}");
                }
                bail!("无法启动后台服务。请检查数据目录是否正由旧版本使用。")
            }
            if Instant::now() >= deadline {
                bail!("后台服务启动超时，请重新打开工作台。")
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
    fn endpoint(&self) -> Result<Endpoint> {
        let mut active = self.current.lock().unwrap();
        if let Some(ep) = active.as_ref() {
            return Ok(ep.clone());
        }
        let (ep, mut stream) = self.launch()?;
        self.needs_database.store(true, Ordering::Relaxed);
        self.import.store(false, Ordering::Relaxed);
        *self.subscription.lock().unwrap() = Some(stream.try_clone()?);
        let notify = self.notify.clone();
        let handle = Arc::downgrade(&self.current);
        let key = ep.key.clone();
        *active = Some(ep.clone());
        thread::spawn(move || {
            let mut bytes = [0; 64];
            while let Ok(n) = stream.read(&mut bytes) {
                if n == 0 {
                    break;
                }
                notify();
            }
            // A read-only overview refresh can reconnect. Never replay an
            // interrupted mutation without checking what actually committed.
            if let Some(handle) = handle.upgrade() {
                let mut current = handle.lock().unwrap();
                if current.as_ref().is_some_and(|e| e.key == key) {
                    *current = None;
                    drop(current);
                    notify();
                }
            }
        });
        Ok(ep)
    }
    // Closing this socket (including on process death) releases the lock.
    pub fn hold_storage(&self) -> Result<impl Read> {
        let mut stream = self.endpoint()?.send(Some(Request::StorageHold))?;
        let mut line = String::new();
        BufReader::new(&mut stream).read_line(&mut line)?;
        let ack: Result<(), String> = serde_json::from_str(&line).context("无法锁定工作目录")?;
        ack.map_err(|e| anyhow!(e))?;
        Ok(BufReader::new(stream))
    }
    pub fn dispatch(&self, request: Request) -> Result<Value> {
        ensure!(
            !matches!(request, Request::StorageHold),
            "不能直接请求目录锁。"
        );
        let ep = self.endpoint()?;
        let stream = ep
            .send(Some(request))
            .context("后台连接中断，请重新核对任务状态")?;
        let reply: Result<Value, String> = serde_json::from_reader(BufReader::new(stream))
            .context("未获得后台回执，请先查看操作记录")?;
        reply.map_err(|e| anyhow!(e))
    }
}

enum Signal {
    Connect(UnixStream),
    Leave(u64),
    ProbeDone(UnixStream, Result<Value, String>),
    Change,
}

fn handle(
    mut stream: UnixStream,
    ep: &Endpoint,
    pool: &Pool,
    clients: &mut HashMap<u64, UnixStream>,
    seq: u64,
    tx: &mpsc::Sender<Signal>,
    probing: &mut bool,
) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut buf = Vec::new();
    BufReader::new(&stream)
        .take(180_000)
        .read_until(b'\n', &mut buf)?;
    ensure!(buf.last() == Some(&b'\n'), "请求太大或已中断");
    let frame: Frame = serde_json::from_slice(&buf)?;
    ensure!(frame.key == ep.key, "无效连接");
    if let Some(request) = frame.request {
        if matches!(&request, Request::StorageHold) {
            let guard = if clients.len() != 1 || *probing {
                Err(anyhow!("请先关闭此工作区的其他窗口并等待模型测试结束。"))
            } else {
                pool.workspace.hold_storage()
            };
            let reply = guard.as_ref().map(|_| ()).map_err(|e| e.to_string());
            serde_json::to_writer(&mut stream, &reply)?;
            stream.write_all(b"\n")?;
            if guard.is_ok() {
                stream.set_read_timeout(None)?;
                let _ = (&stream).read(&mut [0]);
            }
            return Ok(());
        }
        if matches!(&request, Request::ProviderTest { .. }) {
            // A probe may wait on an internal network. Keep the IPC event loop
            // free for cancellation, progress and other windows.
            if *probing {
                serde_json::to_writer(
                    stream,
                    &Result::<Value, _>::Err("已有服务正在测试，请稍后再试。"),
                )?;
                return Ok(());
            }
            let workspace = pool.workspace.clone();
            let sender = tx.clone();
            thread::Builder::new()
                .name("mixwork-provider-test".into())
                .spawn(move || {
                    let reply = workspace.dispatch(request).map_err(|e| e.to_string());
                    let _ = sender.send(Signal::ProbeDone(stream, reply));
                })?;
            *probing = true;
            return Ok(());
        }
        let reply = pool.workspace.dispatch(request).map_err(|e| e.to_string());
        let mut out = BufWriter::new(stream);
        serde_json::to_writer(&mut out, &reply)?;
        out.flush()?;
    } else {
        let mut sub = stream;
        sub.set_read_timeout(None)?;
        sub.set_write_timeout(Some(Duration::from_millis(500)))?;
        sub.write_all(&[1])?;
        clients.insert(seq, sub.try_clone()?);
        let sender = tx.clone();
        thread::spawn(move || {
            let _ = sub.read(&mut [0u8]);
            let _ = sender.send(Signal::Leave(seq));
        });
    }
    Ok(())
}

fn run(dir: &Path) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    let change = tx.clone();
    let import = env::var_os("MIXWORK_IMPORT_DIR").map(PathBuf::from);
    let pool = Pool::start(
        dir,
        import.as_deref(),
        env::var_os("MIXWORK_DESKTOP_DOWNLOADS").map(PathBuf::from),
        env::var("MIXWORK_SEED").as_deref() != Ok("0"),
        move || {
            let _ = change.send(Signal::Change);
        },
    )?;
    #[cfg(unix)]
    let temp = tempfile::Builder::new()
        .prefix("mixwork-")
        .tempdir_in("/tmp")?;
    #[cfg(windows)]
    let temp = tempfile::Builder::new().prefix("mw-").tempdir()?;
    let ep = Endpoint {
        path: temp.path().join("s"),
        key: uuid::Uuid::new_v4().to_string(),
    };
    let listener = UnixListener::bind(&ep.path).context("无法建立本地进程连接")?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut file, &ep)?;
    file.flush()?;
    file.persist(dir.join(ENDPOINT))?;
    let _ = fs::remove_file(dir.join("desktop-start-error.txt"));
    let events = tx.clone();
    thread::spawn(move || {
        while let Ok((stream, _)) = listener.accept() {
            if events.send(Signal::Connect(stream)).is_err() {
                break;
            }
        }
    });
    let mut clients = HashMap::new();
    let mut seq = 0;
    let mut idle = None;
    let mut probing = false;
    loop {
        // No periodic IPC polling. Only exit after an idle grace period if
        // nobody is connected AND there is no active long-term goal.
        let event = if !probing && clients.is_empty() && !pool.workspace.watching() {
            let since = idle.get_or_insert_with(Instant::now);
            let grace = Duration::from_secs(2).saturating_sub(since.elapsed());
            if grace.is_zero() {
                break;
            }
            match rx.recv_timeout(grace) {
                Ok(event) => event,
                Err(_) => break,
            }
        } else {
            idle = None;
            rx.recv()?
        };
        match event {
            Signal::Connect(stream) => {
                seq += 1;
                let _ = handle(stream, &ep, &pool, &mut clients, seq, &tx, &mut probing);
            }
            Signal::ProbeDone(stream, reply) => {
                probing = false;
                let _ = serde_json::to_writer(BufWriter::new(stream), &reply);
            }
            Signal::Leave(id) => {
                clients.remove(&id);
            }
            Signal::Change => clients.retain(|_, client| client.write_all(&[1]).is_ok()),
        }
    }
    let _ = fs::remove_file(dir.join(ENDPOINT));
    pool.shutdown();
    Ok(())
}

pub fn entry() -> Result<()> {
    let dir = PathBuf::from(env::var_os("MIXWORK_DATA").context("请从桌面应用启动服务")?);
    ensure!(
        !dir.join(crate::snapshot::MANIFEST).try_exists()?,
        "请先将备份恢复到新工作区。"
    );
    let result = run(&dir);
    if let Err(error) = &result {
        let _ = fs::write(dir.join("desktop-start-error.txt"), error.to_string());
    }
    result
}

// Only a delivery is accepted here. This command cannot dispatch an arbitrary
// workspace request, start a service, or grant a new data source.
pub fn deliver_input() -> Result<Value> {
    use std::io::Read;
    let mut data = Vec::new();
    std::io::stdin()
        .take(128 * 1024 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= 128 * 1024, "输入不能超过 128 KiB");
    let crate::store::channels::Delivery {
        id,
        key,
        revision,
        input,
    } = serde_json::from_slice(&data).context("请提供单个有效渠道投递 JSON")?;
    let dir = if let Some(path) = env::var_os("MIXWORK_DATA") {
        PathBuf::from(path)
    } else {
        #[cfg(windows)]
        let base = PathBuf::from(env::var_os("LOCALAPPDATA").context("缺少用户目录")?);
        #[cfg(not(windows))]
        let base = PathBuf::from(env::var_os("HOME").context("缺少用户目录")?)
            .join("Library/Application Support");
        base.join("app.mixwork.desktop")
    };
    let dir = crate::location::selected(&dir)?.unwrap_or(dir);
    let ep: Endpoint =
        serde_json::from_slice(&fs::read(dir.join(ENDPOINT)).context("请先启动桌面服务")?)?;
    let stream = ep
        .send(Some(Request::ChannelInput {
            id,
            key,
            revision,
            input,
        }))
        .context("无法连接桌面服务")?;
    let response: Result<Value, String> = serde_json::from_reader(BufReader::new(stream))
        .context("未获得投递回执，请用原事件编号重试")?;
    response.map_err(|e| anyhow!(e))
}
