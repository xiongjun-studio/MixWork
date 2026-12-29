//! Local CLI adapters. Task requests can only reference registered IDs.
pub mod catalog;
pub mod file;
mod wire;
use anyhow::{anyhow, bail, ensure, Result};
use regex::RegexSet;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, LazyLock,
    },
    thread,
    time::{Duration, Instant},
};

const LIMIT: usize = 2 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(30);
type Notify<'a> = dyn FnMut(&str, &str) + 'a;

#[derive(Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Provider {
    id: String,
    label: String,
    command: PathBuf,
    #[serde(default)]
    protocol: catalog::Protocol,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default = "yes")]
    structured: bool,
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "file::timeout"
    )]
    timeout_seconds: Option<u16>,
}

fn yes() -> bool {
    true
}

fn builtins() -> Vec<Provider> {
    let mut codex = vec![
        "--no-daemon",
        "-a",
        "never",
        "exec",
        "--ignore-user-config",
        "--skip-git-repo-check",
        "--ephemeral",
        "--sandbox",
        "read-only",
        "--json",
        "-c",
        "web_search=\"disabled\"",
        "-c",
        "agents.enabled=false",
        "-c",
        "project_doc_max_bytes=0",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    for key in [
        "apps",
        "plugins",
        "hooks",
        "shell_tool",
        "computer_use",
        "browser_use",
        "image_generation",
        "memories",
    ] {
        codex.extend(["-c".into(), format!("features.{key}=false")]);
    }
    codex.push("-".into());
    let claude = [
        "-p",
        "--safe-mode",
        "--restricted",
        "--strict-mcp-config",
        "--no-chrome",
        "--tools",
        "",
        "--permission-mode",
        "dontAsk",
        "--permission-prompts",
        "none",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--output-format",
        "stream-json",
        "--verbose",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    vec![
        Provider {
            protocol: Default::default(),
            id: "codex".into(),
            label: "Codex CLI".into(),
            command: "codex".into(),
            args: codex,
            structured: true,
            enabled: true,
            timeout_seconds: None,
        },
        Provider {
            protocol: Default::default(),
            id: "claude".into(),
            label: "Claude Code".into(),
            command: "claude".into(),
            args: claude,
            structured: true,
            enabled: true,
            timeout_seconds: None,
        },
    ]
}

fn registry() -> (Vec<Provider>, Option<String>) {
    let mut entries = builtins();
    match file::configured() {
        Ok(extra) => entries.extend(extra),
        Err(e) => return (entries, Some(e.to_string())),
    }
    (entries, None)
}

fn search_path() -> Vec<PathBuf> {
    let mut paths: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect();
    // Finder and Explorer need not inherit a user's terminal environment.
    if let Some(home) = env::home_dir() {
        paths.push(home.join(".local/bin"));
        #[cfg(unix)]
        {
            for bin in [
                ".npm-global/bin",
                ".volta/bin",
                ".bun/bin",
                "Library/pnpm",
                ".cargo/bin",
            ] {
                paths.push(home.join(bin));
            }
            let nvm = env::var_os("NVM_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".nvm"));
            if let Ok(entries) = fs::read_dir(nvm.join("versions/node")) {
                let mut versions: Vec<_> = entries.flatten().map(|e| e.path()).collect();
                versions.sort_by_cached_key(|p| {
                    p.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .trim_start_matches('v')
                        .split('.')
                        .map(|s| s.parse::<u32>().unwrap_or_default())
                        .collect::<Vec<_>>()
                });
                paths.extend(versions.iter().rev().map(|p| p.join("bin")));
            }
        }
        #[cfg(windows)]
        paths.push(home.join("scoop/shims"));
    }
    #[cfg(unix)]
    paths.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    #[cfg(windows)]
    for (var, suffix) in [
        ("APPDATA", "npm"),
        ("ProgramFiles", "nodejs"),
        ("ProgramFiles(x86)", "nodejs"),
        ("LOCALAPPDATA", "Programs/nodejs"),
        ("LOCALAPPDATA", "Volta/bin"),
        ("LOCALAPPDATA", "Microsoft/WinGet/Links"),
        ("NVM_SYMLINK", ""),
    ] {
        if let Some(path) = env::var_os(var) {
            paths.push(PathBuf::from(path).join(suffix));
        }
    }
    let mut seen = HashSet::new();
    paths.retain(|path| path.is_absolute() && seen.insert(path.clone()));
    paths
}

fn is_node(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case("node") || s.eq_ignore_ascii_case("node.exe"))
}

// A bare Node process treats stdin as JavaScript, not as the user's prompt.
// File registrations always use a script. Preserve explicit inline code in
// older, manually approved desktop entries.
fn check_entry(command: &Path, args: &[String], managed: bool) -> Result<()> {
    if !is_node(command) {
        return Ok(());
    }
    if managed && matches!(args, [flag, _, ..] if flag == "-e" || flag == "--eval") {
        return Ok(());
    }
    ensure!(
        args.first()
            .map(Path::new)
            .is_some_and(|p| p.is_absolute() && p.is_file()),
        "请在第一个参数填写已存在的 Node.js 入口脚本绝对路径。"
    );
    Ok(())
}

fn executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::CString::new(path.as_os_str().as_bytes())
            .is_ok_and(|p| unsafe { libc::access(p.as_ptr(), libc::X_OK) == 0 })
    }
    #[cfg(windows)]
    {
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
    }
}

struct Program {
    binary: PathBuf,
    script: Option<PathBuf>,
}

fn resolve_program(p: &Provider, paths: &[PathBuf]) -> Option<Program> {
    let native = |binary| Program {
        binary,
        script: None,
    };
    if p.command.is_absolute() {
        return executable(&p.command).then(|| native(p.command.clone()));
    }
    for dir in paths {
        let bin = dir.join(&p.command);
        #[cfg(windows)]
        let bin = bin.with_extension("exe");
        if executable(&bin) {
            return Some(native(bin));
        }
        #[cfg(windows)]
        {
            // npm's .cmd shims require a shell. Invoke only the known package entrypoints.
            let modules = dir.join("node_modules");
            let entry = if p.id == "codex" {
                modules.join("@openai/codex/bin/codex.js")
            } else {
                let package = modules.join("@anthropic-ai/claude-code");
                for rel in ["bin/claude.exe", "claude.exe"] {
                    let file = package.join(rel);
                    if executable(&file) {
                        return Some(native(file));
                    }
                }
                package.join("cli.js")
            };
            if entry.is_file() {
                let node = std::iter::once(dir)
                    .chain(paths)
                    .map(|p| p.join("node.exe"))
                    .find(|b| executable(b));
                if let Some(binary) = node {
                    return Some(Program {
                        binary,
                        script: Some(entry),
                    });
                }
            }
        }
    }
    None
}

pub fn list_providers() -> Vec<Value> {
    let paths = search_path();
    let (entries, invalid) = registry();
    let mut options: Vec<_> = entries
        .into_iter()
        .map(|p| {
            let from_file = !matches!(p.id.as_str(), "claude"|"codex");
            let entry = check_entry(&p.command, &p.args, false);
            let available = p.enabled && entry.is_ok() && resolve_program(&p, &paths).is_some();
            let detail = if !p.enabled {
                "已停用".to_owned()
            } else if let Err(e) = entry {
                e.to_string()
            } else if available {
                "已检测到命令，登录状态未验证".to_owned()
            } else {
                "未检测到可执行命令".to_owned()
            };
            json!({"id":p.id, "label":p.label, "available":available, "detail":detail, "fromFile":from_file,"enabled":p.enabled,"structured":p.structured})
        })
        .collect();
    if let Some(reason) = invalid {
        options.push(
            json!({"id":"providers-file","label":"服务配置文件","available":false,"detail":reason}),
        );
    }
    options
}

// Pass only a path to Claude. Never read a settings file into memory or copy its contents to argv.
fn claude_settings(cmd: &mut Command, dir: &Path) -> Result<()> {
    const MSG: &str = "无法读取 Claude Code 用户设置，请检查 settings.json 的路径和读取权限。";
    let file = std::path::absolute(dir.join("settings.json")).map_err(|_| anyhow!(MSG))?;
    match fs::metadata(&file) {
        Ok(meta) if meta.is_file() && fs::File::open(&file).is_ok() => {
            cmd.arg("--settings").arg(file);
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        _ => bail!(MSG),
    }
    Ok(())
}

fn claude_effort(cmd: &mut Command, level: &str) -> Result<()> {
    match level {
        "" => (),
        "low" | "medium" | "high" | "xhigh" | "max" => {
            cmd.args(["--effort", level]);
        }
        _ => bail!("MIXWORK_CLAUDE_EFFORT 设置无效。"),
    }
    Ok(())
}

fn command(p: &Provider, program: &Program, cwd: &Path, paths: &[PathBuf]) -> Result<Command> {
    let mut cmd = Command::new(&program.binary);
    if let Some(script) = &program.script {
        cmd.arg(script);
    }
    cmd.args(&p.args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        .env(
            "PATH",
            env::join_paths(paths).map_err(|_| anyhow!("CLI 的 PATH 无效。"))?,
        )
        .env("TMPDIR", cwd)
        .env("NO_COLOR", "1");
    let copy_env = |cmd: &mut Command, names: &[&str]| {
        for key in names {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
    };
    copy_env(
        &mut cmd,
        &[
            "HOME",
            "USER",
            "LANG",
            "LC_ALL",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
        ],
    );
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        cmd.creation_flags(CREATE_NO_WINDOW)
            .env("TEMP", cwd)
            .env("TMP", cwd);
        copy_env(
            &mut cmd,
            &[
                "SystemRoot",
                "WINDIR",
                "USERPROFILE",
                "USERNAME",
                "APPDATA",
                "LOCALAPPDATA",
                "HOMEDRIVE",
                "HOMEPATH",
                "ProgramFiles",
                "ProgramData",
                "ComSpec",
                "PATHEXT",
            ],
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    Ok(cmd)
}

#[cfg(windows)]
fn attach_job(child: &Child) -> Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    // The handle is private to this run. Closing the last handle also stops its descendants.
    unsafe {
        let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        ensure!(!raw.is_null(), "无法创建 CLI 进程组。");
        let job = OwnedHandle::from_raw_handle(raw);
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        ensure!(
            SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&info) as u32
            ) != 0
                && AssignProcessToJobObject(raw, child.as_raw_handle()) != 0,
            "无法隔离 CLI 进程组。"
        );
        Ok(job)
    }
}

// Cancellation, timeouts, malformed streams and early returns all take the same cleanup path.
struct Running {
    child: Child,
    reaped: bool,
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
}

impl Drop for Running {
    fn drop(&mut self) {
        #[cfg(windows)]
        drop(self.job.take());
        if self.reaped {
            return;
        }
        #[cfg(unix)]
        // This child leads its own group. It has not yet been reaped, so the PID is still reserved.
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Debug)]
pub struct DeliveryIssue(pub &'static str, pub String);
impl std::fmt::Display for DeliveryIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}
impl std::error::Error for DeliveryIssue {}

fn error_hint(text: &str) -> &'static str {
    static PATTERNS: LazyLock<RegexSet> = LazyLock::new(|| {
        RegexSet::new([
        r"(?i)oauth session expired|token (has )?expired|could not refresh (the )?token",
        r"(?i)unauthorized|not logged in|authenticat(e|ion)|invalid api key|login required|\b401\b",
        r"(?i)quota|rate.?limit|credit balance|\b429\b",
        r"(?i)ECONNREFUSED|ETIMEDOUT|ENOTFOUND|unable to connect|connection error|fetch failed",
        r"(?i)unknown option|unexpected argument|unrecognized arguments",
    ]).unwrap()
    });
    match PATTERNS.matches(text).iter().next() {
        Some(0) => {
            "登录会话已过期，无法自动刷新。请在终端重新登录，或检查用户配置中的模型网关认证。"
        }
        Some(1) => "认证失败，请确认 CLI 的登录状态或网关凭据。",
        Some(2) => "请检查可用额度或稍后重试。",
        Some(3) => "无法连接模型服务，请检查网络或模型网关地址。",
        Some(4) => "CLI 版本可能不支持当前只读参数，请检查版本。",
        _ => "请检查 CLI 的登录、版本与网络连接。",
    }
}

#[derive(Default)]
struct Output {
    wire: Option<wire::Decoder>,
    raw: Vec<u8>,
    pending: Vec<u8>,
    result: String,
    diagnostic: String,
    failed: bool,
    reply_model: Option<String>,
}

// Keep only short, plain model IDs. Never serialize the init or assistant event.
fn model_id(value: &Value) -> Option<&str> {
    static ID: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^[A-Za-z][A-Za-z0-9._-]{0,63}(?:\[[0-9]{1,3}[kKmM]\])?$").unwrap()
    });
    value
        .as_str()
        .filter(|s| ID.is_match(s) && !s.to_ascii_lowercase().starts_with("sk-"))
}

impl Output {
    fn consume(
        &mut self,
        provider: &Provider,
        bytes: &[u8],
        notify: &mut Notify<'_>,
    ) -> Result<()> {
        if let Some(decoder) = self.wire.as_mut() {
            return decoder.push(bytes, notify);
        }
        if !matches!(provider.id.as_str(), "codex" | "claude") {
            if self.raw.is_empty() {
                notify("收到输出", &format!("{} 已开始返回内容", provider.label));
            }
            self.raw.extend_from_slice(bytes);
            return Ok(());
        }
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            self.pending.extend_from_slice(part);
            if part.last() == Some(&b'\n') {
                self.flush_line(&provider.id, notify)?;
            }
        }
        Ok(())
    }

    fn flush_line(&mut self, provider: &str, notify: &mut Notify<'_>) -> Result<()> {
        if self.pending.iter().all(u8::is_ascii_whitespace) {
            self.pending.clear();
            return Ok(());
        }
        let event: Value = serde_json::from_slice(&self.pending)
            .map_err(|_| anyhow!("CLI 事件格式异常，请检查版本。"))?;
        self.pending.clear();
        let ty = event["type"].as_str().unwrap_or_default();
        let item = event["item"]["type"].as_str().unwrap_or_default();
        let tool = matches!(
            item,
            "command_execution"
                | "file_change"
                | "mcp_tool_call"
                | "web_search"
                | "collab_tool_call"
                | "dynamic_tool_call"
        ) || ty == "assistant"
            && event["message"]["content"]
                .as_array()
                .is_some_and(|blocks| {
                    blocks
                        .iter()
                        .any(|b| matches!(b["type"].as_str(), Some("tool_use" | "server_tool_use")))
                });
        if tool {
            notify("检测到意外工具调用", "已终止只读分析，请检查 CLI 配置。");
            bail!("CLI 请求了分析范围外的工具，本轮已终止。");
        }
        match (provider, ty) {
            ("codex", "turn.started") => notify("开始分析", "Codex CLI 已开始处理输入"),
            ("codex", "item.completed") if item == "agent_message" => {
                self.result = event["item"]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
            }
            ("codex", "turn.failed" | "error") => {
                self.failed |= ty == "turn.failed";
                self.diagnostic = event.to_string();
            }
            ("claude", "system") if event["subtype"] == "init" => {
                let mut detail = String::from("Claude Code 已建立临时会话");
                if let Some(id) = model_id(&event["model"]) {
                    detail.push_str(&format!(" · 会话模型 {id}"));
                }
                notify("开始分析", &detail)
            }
            ("claude", "assistant") => {
                let message = &event["message"];
                if message["content"].as_array().is_some_and(|blocks| {
                    blocks.iter().any(|b| {
                        b["type"] == "text"
                            && b["text"].as_str().is_some_and(|s| !s.trim().is_empty())
                    })
                }) {
                    self.reply_model = model_id(&message["model"]).map(str::to_owned);
                }
            }
            ("claude", "result") => {
                self.failed = event["is_error"] == true
                    || event["subtype"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty() && s != "success");
                if self.failed {
                    // Never classify unrelated token counters or session IDs as HTTP status codes.
                    self.diagnostic = format!(
                        "{} {} {} {}",
                        event["api_error_status"],
                        event["result"],
                        event["errors"],
                        self.diagnostic
                    );
                } else {
                    self.result = event["result"].as_str().unwrap_or_default().to_owned();
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn finish(
        mut self,
        p: &Provider,
        success: bool,
        elapsed: Duration,
        notify: &mut Notify<'_>,
    ) -> Result<String> {
        self.flush_line(&p.id, notify)?;
        if let Some(decoder) = self.wire.take() {
            (self.result, self.reply_model) = decoder.finish(notify)?;
        }
        if !success || self.failed {
            let hint = error_hint(&self.diagnostic);
            let message = format!("{} 调用失败。{}", p.label, hint);
            if hint.starts_with("登录会话") || hint.starts_with("认证失败") {
                return Err(DeliveryIssue("login", message).into());
            }
            bail!(message);
        }
        if !self.raw.is_empty() {
            self.result = String::from_utf8_lossy(&self.raw).into_owned();
        }
        ensure!(
            !self.result.trim().is_empty(),
            "{} 没有返回最终答复。",
            p.label
        );
        let model = self
            .reply_model
            .map(|id| format!(" · 回复模型 {id}"))
            .unwrap_or_default();
        notify(
            "已接收模型答复",
            &format!(
                "{}{model} · {} 字节 · 耗时 {} 毫秒",
                p.label,
                self.result.len(),
                elapsed.as_millis()
            ),
        );
        Ok(self.result)
    }
}

enum PipeEvent {
    Chunk { stderr: bool, bytes: Vec<u8> },
    Error(&'static str),
}

fn read_pipe(mut pipe: impl Read + Send + 'static, stderr: bool, tx: mpsc::SyncSender<PipeEvent>) {
    thread::spawn(move || {
        let mut buf = [0; 8192];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let bytes = buf[..n].to_vec();
                    if tx.send(PipeEvent::Chunk { stderr, bytes }).is_err() {
                        break;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    let _ = tx.send(PipeEvent::Error("CLI 输出中断。"));
                    break;
                }
            }
        }
    });
}

fn check_running(cancel: &AtomicBool, deadline: Instant) -> Result<()> {
    ensure!(!cancel.load(Ordering::Acquire), "调用已取消");
    if Instant::now() >= deadline {
        return Err(DeliveryIssue("timeout", "CLI 响应超时，已停止本次调用。".into()).into());
    }
    Ok(())
}

fn execute(
    mut cmd: Command,
    p: &Provider,
    prompt: &str,
    cancel: &AtomicBool,
    timeout: Duration,
    notify: &mut Notify<'_>,
) -> Result<String> {
    let started = Instant::now();
    let deadline = started + timeout;
    let mode = if matches!(p.id.as_str(), "codex" | "claude") {
        "临时工作目录 · 只读分析"
    } else {
        "第三方命令 · 标准输入输出"
    };
    notify(&format!("准备调用 {}", p.label), mode);
    check_running(cancel, deadline)?;
    let mut run = Running {
        child: cmd
            .spawn()
            .map_err(|_| DeliveryIssue("not_started", "CLI 启动失败，请检查可执行文件。".into()))?,
        reaped: false,
        #[cfg(windows)]
        job: None,
    };
    #[cfg(windows)]
    {
        run.job = Some(attach_job(&run.child)?);
    }

    // Run all three pipes independently. A CLI may write before reading or never consume stdin.
    let (tx, rx) = mpsc::sync_channel(8);
    read_pipe(run.child.stdout.take().unwrap(), false, tx.clone());
    read_pipe(run.child.stderr.take().unwrap(), true, tx.clone());
    let mut stdin = run.child.stdin.take().unwrap();
    let input = prompt.to_owned();
    thread::spawn(move || {
        if let Err(err) = stdin.write_all(input.as_bytes()) {
            if err.kind() != io::ErrorKind::BrokenPipe {
                let _ = tx.send(PipeEvent::Error("无法写入 CLI 输入。"));
            }
        }
    });
    let mut output = Output {
        wire: (p.protocol == catalog::Protocol::V1).then(wire::Decoder::default),
        ..Default::default()
    };
    let mut size = 0;
    let status: ExitStatus = loop {
        check_running(cancel, deadline)?;
        match rx.recv_timeout(POLL) {
            Ok(PipeEvent::Error(msg)) => bail!(msg),
            Ok(PipeEvent::Chunk { stderr, bytes }) => {
                size += bytes.len();
                if size > LIMIT {
                    return Err(DeliveryIssue(
                        "output_limit",
                        "CLI 输出超过 2 MiB，已停止本次调用。".into(),
                    )
                    .into());
                }
                if stderr {
                    output.diagnostic.push_str(&String::from_utf8_lossy(&bytes));
                    if output.diagnostic.len() > 8192 {
                        let mut start = output.diagnostic.len() - 8192;
                        while !output.diagnostic.is_char_boundary(start) {
                            start += 1;
                        }
                        output.diagnostic.drain(..start);
                    }
                } else {
                    output.consume(p, &bytes, notify)?;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(status) = run
                    .child
                    .try_wait()
                    .map_err(|_| anyhow!("无法确认 CLI 退出状态。"))?
                {
                    run.reaped = true;
                    break status;
                }
                thread::sleep(POLL);
            }
        }
    };
    check_running(cancel, deadline)?;
    output.finish(p, status.success(), started.elapsed(), notify)
}

pub fn run_provider(
    storage: &crate::storage::Storage,
    provider: &str,
    managed: Option<&catalog::Spec>,
    stage: &str,
    prompt: &str,
    cancel: &AtomicBool,
    mut on_event: impl FnMut(&str, &str),
) -> Result<String> {
    ensure!(!cancel.load(Ordering::Acquire), "调用已取消");
    ensure!(!prompt.trim().is_empty(), "缺少模型输入。");
    let paths = search_path();
    let selected = match managed {
        Some(s) => Some(Provider {
            id: provider.into(),
            label: s.label.clone(),
            command: s.command.clone(),
            args: s.args.clone(),
            protocol: s.protocol,
            structured: s.structured,
            enabled: true,
            timeout_seconds: Some(s.timeout_seconds),
        }),
        None => registry().0.into_iter().find(|p| p.id == provider),
    };
    let (spec, program) = selected
        .filter(|p| p.enabled && (stage == "chat" || stage == "probe" || p.structured))
        .and_then(|p| resolve_program(&p, &paths).map(|exe| (p, exe)))
        .ok_or_else(|| {
            DeliveryIssue(
                "not_started",
                "未找到所选 CLI，请检查安装及应用进程的 PATH。".into(),
            )
        })?;
    check_entry(&spec.command, &spec.args, managed.is_some())
        .map_err(|e| DeliveryIssue("not_started", e.to_string()))?;
    let cwd = storage.scratch()?;
    let mut cmd = command(&spec, &program, cwd.path(), &paths)?;
    if spec.id == "claude" {
        claude_effort(
            &mut cmd,
            &env::var("MIXWORK_CLAUDE_EFFORT").unwrap_or_default(),
        )?;
        if let Some(dir) = env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| env::home_dir().map(|home| home.join(".claude")))
        {
            claude_settings(&mut cmd, &dir)?;
        }
    }
    let timeout = env::var("MIXWORK_CLI_TIMEOUT_MS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(120000)
        .min(900000);
    let timeout = spec
        .timeout_seconds
        .map_or(timeout, |s| u64::from(s) * 1000);
    let timeout = if stage == "probe" {
        timeout.min(30_000)
    } else {
        timeout
    };
    let request;
    let prompt = if spec.protocol == catalog::Protocol::V1 {
        request = wire::request(stage, prompt);
        &request
    } else {
        prompt
    };
    execute(
        cmd,
        &spec,
        prompt,
        cancel,
        Duration::from_millis(timeout),
        &mut on_event,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn third_party_registry_is_local_and_validated_as_a_unit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("providers.json");
        let row = json!({"id":"example","label":"示例","command":dir.path().join("program.exe")});
        fs::write(&path, json!([row]).to_string()).unwrap();
        assert_eq!(file::read(&path).unwrap()[0].id, "example");
        for bad in [
            json!([row, row]),
            json!([{"id":"codex","label":"重复","command":dir.path()}]),
            json!([{"id":"example","label":"相对","command":"relative.exe"}]),
            json!([{"id":"example","label":"参数","command":dir.path(),"args":[1]}]),
        ] {
            fs::write(&path, bad.to_string()).unwrap();
            assert!(file::read(&path).is_err());
        }
    }

    #[test]
    fn claude_uses_only_settings_path_in_restricted_mode() {
        let dir = tempfile::tempdir().unwrap();
        let provider = &builtins()[1];
        let file = dir.path().join("settings.json");
        let mut cmd = Command::new("mock");
        cmd.args(&provider.args);
        claude_settings(&mut cmd, dir.path()).unwrap();
        assert!(!cmd.get_args().any(|a| a == "--settings"));
        fs::write(
            &file,
            r#"{"env":{"ANTHROPIC_AUTH_TOKEN":"example-secret"}}"#,
        )
        .unwrap();
        claude_settings(&mut cmd, dir.path()).unwrap();
        let args = cmd.get_args().collect::<Vec<_>>();
        for flag in [
            "--safe-mode",
            "--restricted",
            "--strict-mcp-config",
            "--settings",
        ] {
            assert!(args.iter().any(|&a| a == flag));
        }
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--tools" && w[1].is_empty()));
        assert_eq!(*args.last().unwrap(), file.as_os_str());
        assert!(args
            .iter()
            .all(|a| !a.to_string_lossy().contains("example-secret")));
    }

    #[test]
    fn both_json_lines_decoders_handle_split_utf8_and_missing_final_newline() {
        let reply = r#"{"body":"夜班🌙"}"#;
        let cases = [
            vec![
                json!({"type":"turn.started"}),
                json!({"type":"item.completed","item":{"type":"reasoning","text":"hidden"}}),
                json!({"type":"item.completed","item":{"type":"agent_message","text":reply}}),
                json!({"type":"turn.completed"}),
            ],
            vec![
                json!({"type":"system","subtype":"init","model":"glm-5.4[1m]","session_id":"hidden"}),
                json!({"type":"assistant","message":{"model":"hidden","content":[{"type":"thinking","thinking":"hidden"}]}}),
                json!({"type":"assistant","message":{"model":"glm-5.4","content":[{"type":"text","text":reply}]}}),
                json!({"type":"result","subtype":"success","result":reply}),
            ],
        ];
        for (p, lines) in builtins().into_iter().zip(cases) {
            let mut audit = String::new();
            let mut notify =
                |title: &str, detail: &str| audit.push_str(&format!("{title} {detail}"));
            let mut out = Output::default();
            let stream = lines
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\r\n");
            for byte in stream.as_bytes().chunks(1) {
                out.consume(&p, byte, &mut notify).unwrap();
            }
            assert_eq!(
                out.finish(&p, true, Duration::from_millis(1234), &mut notify)
                    .unwrap(),
                reply
            );
            assert!(audit.contains("开始分析") && !audit.contains("hidden"));
            assert!(audit.contains("耗时 1234 毫秒"));
            if p.id == "claude" {
                assert!(audit.contains("会话模型 glm-5.4[1m]"));
                assert!(audit.contains("回复模型 glm-5.4 ·"));
            }
        }
    }

    #[test]
    fn claude_effort_is_explicit_and_validated() {
        let mut cmd = Command::new("claude");
        claude_effort(&mut cmd, "").unwrap();
        assert!(claude_effort(&mut cmd, "--tools").is_err());
        assert_eq!(cmd.get_args().count(), 0);
        claude_effort(&mut cmd, "low").unwrap();
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["--effort", "low"]);
    }

    #[test]
    fn model_metadata_cannot_be_an_endpoint_or_credentials() {
        for invalid in [
            json!(null),
            json!("sk-secret"),
            json!("gateway/path"),
            json!("https://user:secret@host"),
            json!("a".repeat(65)),
            json!("id\nother"),
        ] {
            assert!(model_id(&invalid).is_none());
        }
    }

    #[test]
    fn errors_never_relay_private_diagnostics_or_tool_arguments() {
        let mut audit = String::new();
        let mut log = |_: &str, detail: &str| audit.push_str(detail);
        for (p, event) in builtins().iter().zip([
            json!({"type":"item.started","item":{"type":"command_execution","command":"hidden"}}),
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","input":"hidden"}]}}),
        ]) {
            let mut out = Output::default();
            out.consume(p, event.to_string().as_bytes(), &mut log).unwrap();
            let err = out.finish(p, true, Duration::ZERO, &mut log).unwrap_err().to_string();
            assert!(err.contains("工具") && !err.contains("hidden"));
        }
        let p = &builtins()[1];
        let mut out = Output::default();
        let event = json!({"type":"result","subtype":"success","is_error":true,"session_id":"429",
                           "result":"OAuth session expired, hidden"});
        out.consume(p, event.to_string().as_bytes(), &mut log)
            .unwrap();
        let err = out
            .finish(p, false, Duration::ZERO, &mut log)
            .unwrap_err()
            .to_string();
        assert!(err.contains("登录会话已过期") && !err.contains("hidden"));
        assert!(!audit.contains("hidden"));
        assert!(error_hint("status 401").contains("认证"));
        assert!(error_hint("ETIMEDOUT").contains("网络"));
        assert!(error_hint("Unknown option").contains("版本"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_npm_shim_uses_known_script_and_not_cmd() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let paths = vec![root.to_owned()];
        for (p, js) in builtins().iter().zip([
            "@openai/codex/bin/codex.js",
            "@anthropic-ai/claude-code/cli.js",
        ]) {
            let script = root.join("node_modules").join(js);
            fs::write(root.join(&p.command).with_extension("cmd"), "stub").unwrap();
            assert!(resolve_program(p, &paths).is_none());
            fs::create_dir_all(script.parent().unwrap()).unwrap();
            fs::write(&script, "").unwrap();
            fs::write(root.join("node.exe"), "").unwrap();
            let program = resolve_program(p, &paths).unwrap();
            assert_eq!(program.binary, root.join("node.exe"));
            assert_eq!(program.script, Some(script));
            fs::write(root.join(&p.command).with_extension("exe"), "").unwrap();
            assert!(resolve_program(p, &paths).unwrap().script.is_none());
        }
    }

    #[cfg(unix)]
    #[test]
    fn mock_cli_isolated_env_stdin_and_args() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("example-cli");
        fs::write(
            &path,
            r#"#!/bin/sh
[ "$1" = '$(echo test)' ] && [ "$2" = 'x; y' ] && [ "$TMPDIR" = "$PWD" ] || exit 2
/bin/cat
"#,
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        // Canonical cwd handles the /var -> /private/var symlink on macOS.
        let cwd = dir.path().canonicalize().unwrap();
        let p = Provider {
            enabled: true,
            structured: true,
            timeout_seconds: None,
            protocol: Default::default(),
            id: "example".into(),
            label: "示例".into(),
            command: path.clone(),
            args: vec!["$(echo test)".into(), "x; y".into()],
        };
        let program = resolve_program(&p, &[]).unwrap();
        let cmd = command(&p, &program, &cwd, &[]).unwrap();
        assert!(!cmd
            .get_envs()
            .any(|(key, _)| key == "MIXWORK_PROVIDERS_FILE" || key == "ANTHROPIC_API_KEY"));
        let prompt = "问题🌙".repeat(30000);
        let output = execute(
            cmd,
            &p,
            &prompt,
            &AtomicBool::new(false),
            Duration::from_secs(5),
            &mut |_, _| {},
        )
        .unwrap();
        assert_eq!(output, prompt);
    }

    #[cfg(unix)]
    #[test]
    fn overloaded_hung_and_cancelled_commands_stop() {
        let dir = tempfile::tempdir().unwrap();
        let p = Provider {
            enabled: true,
            structured: true,
            timeout_seconds: None,
            protocol: Default::default(),
            id: "example".into(),
            label: "示例".into(),
            command: "/bin/sh".into(),
            args: vec![],
        };
        let program = resolve_program(&p, &[]).unwrap();
        for (script, ms, message) in [
            ("exec /usr/bin/yes", 5000, "超过"),
            ("exec /bin/sleep 10", 100, "超时"),
            ("echo ready; /bin/sleep 10", 5000, "取消"),
        ] {
            let mut cmd = command(&p, &program, dir.path(), &[]).unwrap();
            cmd.args(["-c", script]);
            let cancel = AtomicBool::new(false);
            let err = execute(
                cmd,
                &p,
                &"a".repeat(300000),
                &cancel,
                Duration::from_millis(ms),
                &mut |title, _| {
                    if message == "取消" && title == "收到输出" {
                        cancel.store(true, Ordering::Release);
                    }
                },
            )
            .unwrap_err();
            assert!(err.to_string().contains(message), "{err}");
        }
    }
}
