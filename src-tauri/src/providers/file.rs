//! User-level CLI registrations. Never discover an executable grant from a
//! conversation, a downloaded workspace, or the current working directory.
use super::*;
use anyhow::Context;

const LIMIT_BYTES: u64 = 65_536;

pub fn path() -> Result<PathBuf> {
    if let Some(p) = env::var_os("MIXWORK_PROVIDERS_FILE").filter(|p| !p.is_empty()) {
        return std::path::absolute(p).context("无法解析 MIXWORK_PROVIDERS_FILE。");
    }
    Ok(env::home_dir()
        .filter(|p| p.is_absolute())
        .context("找不到用户目录。")?
        .join(".mixwork")
        .join("providers.json"))
}

pub(super) fn timeout<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<u16>, D::Error> {
    u16::deserialize(d).map(Some)
}

fn validate(entries: &[Provider]) -> Result<()> {
    ensure!(entries.len() <= 32, "配置文件最多包含 32 个服务。");
    let mut ids = HashSet::from(["codex", "claude", "preview", "demo", "providers-file"]);
    let mut labels = HashSet::from([
        "codex cli".to_owned(),
        "claude code".to_owned(),
        "本地演示".to_owned(),
    ]);
    for (i, p) in entries.iter().enumerate() {
        let n = i + 1;
        ensure!(
            p.id.starts_with(|c: char| c.is_ascii_lowercase())
                && p.id.len() <= 40
                && p.id.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || b == b'-'
                    || b == b'_')
                && ids.insert(&p.id),
            "第 {n} 项 id 无效、重复或已保留。"
        );
        ensure!(
            catalog::clean(&p.label)
                && p.label.trim() == p.label
                && p.label.encode_utf16().count() <= 64
                && labels.insert(p.label.to_ascii_lowercase()),
            "第 {n} 项 label 无效或重名。"
        );
        let cmd = p.command.to_str().unwrap_or_default();
        ensure!(
            p.command.is_absolute() && catalog::clean(cmd) && cmd.len() <= 4096,
            "第 {n} 项 command 必须是可执行文件的绝对路径。"
        );
        #[cfg(windows)]
        ensure!(
            p.command
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("exe")),
            "第 {n} 项请选 .exe，脚本请通过 node.exe 启动。"
        );
        catalog::validate_args(&p.args).map_err(|e| anyhow!("第 {n} 项 args 无效。{e}"))?;
        ensure!(
            p.timeout_seconds.is_none_or(|t| (1..=900).contains(&t)),
            "第 {n} 项 timeoutSeconds 应为 1 至 900 的整数。"
        );
    }
    Ok(())
}

fn parse(input: impl Read) -> Result<Vec<Provider>> {
    let mut bytes = Vec::new();
    input
        .take(LIMIT_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("读取服务配置失败。")?;
    ensure!(
        bytes.len() as u64 <= LIMIT_BYTES,
        "服务配置不能超过 64 KiB。"
    );
    // Do not echo arbitrary values or command arguments in diagnostics.
    let data = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let entries: Vec<Provider> = serde_json::from_slice(data).map_err(|e| {
        anyhow!(
            "服务配置第 {} 行第 {} 列有误，请检查 JSON 数组、字段和类型。",
            e.line(),
            e.column()
        )
    })?;
    validate(&entries)?;
    Ok(entries)
}

pub(super) fn read(p: &Path) -> Result<Vec<Provider>> {
    let meta = fs::metadata(p).context("无法读取服务配置，请检查文件位置与权限。")?;
    ensure!(
        meta.is_file() && meta.len() <= LIMIT_BYTES,
        "服务配置必须是 64 KiB 以内的文件。"
    );
    parse(fs::File::open(p).context("无法打开服务配置。")?)
}

pub(super) fn configured() -> Result<Vec<Provider>> {
    let p = path()?;
    if env::var_os("MIXWORK_PROVIDERS_FILE").is_none_or(|s| s.is_empty())
        && !p.try_exists().context("无法访问用户服务配置。")?
    {
        return Ok(Vec::new());
    }
    read(&p)
}

fn check_commands(rows: &[Provider]) -> Result<()> {
    for (i, p) in rows.iter().enumerate() {
        ensure!(
            !p.enabled || executable(&p.command),
            "第 {} 项 command 找不到或不可执行。",
            i + 1
        );
        if p.enabled {
            check_entry(&p.command, &p.args, false).map_err(|e| anyhow!("第 {} 项 {e}", i + 1))?;
        }
    }
    Ok(())
}

fn add(p: &Path, additions: Vec<Provider>) -> Result<Value> {
    ensure!(!additions.is_empty(), "请提供至少一项服务。");
    check_commands(&additions)?;
    let dir = p.parent().context("服务配置路径无效。")?;
    fs::create_dir_all(dir).context("无法创建服务配置目录。")?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(p.with_extension("json.lock"))
        .context("无法锁定服务配置。")?;
    lock.try_lock()
        .context("其他进程正在写入服务配置，请稍后重试。")?;
    ensure!(!p.is_symlink(), "不能替换符号链接，请指定实际配置文件。");
    let exists = p.try_exists()?;
    let mut entries = if exists { read(p)? } else { vec![] };
    let mut added = Vec::new();
    for item in additions {
        if let Some(old) = entries.iter().find(|e| e.id == item.id) {
            ensure!(
                old == &item && old.command.as_os_str() == item.command.as_os_str(),
                "服务 {} 已有不同配置，未覆盖。请另取 id 或核对原文件。",
                item.id
            );
            continue;
        }
        added.push(item.id.clone());
        entries.push(item);
    }
    validate(&entries)?;
    if !added.is_empty() {
        let mut bytes = serde_json::to_vec_pretty(&entries)?;
        if bytes.len() as u64 >= LIMIT_BYTES {
            bytes = serde_json::to_vec(&entries)?;
        }
        bytes.push(b'\n');
        ensure!(
            bytes.len() as u64 <= LIMIT_BYTES,
            "合并后超过 64 KiB，原配置未改动。"
        );
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        if exists {
            tmp.persist(p)?;
        } else {
            tmp.persist_noclobber(p)?;
        }
    }
    Ok(json!({"ok":true,"path":p,"added":added,"count":entries.len()}))
}

pub fn cli() -> Result<Value> {
    let args: Vec<_> = env::args_os().skip(2).collect();
    let action = args.first().and_then(|a| a.to_str()).unwrap_or("");
    match (action, args.len()) {
        ("path", 1) => Ok(json!({"ok":true,"path":path()?})),
        ("check", 1 | 2) => {
            let rows = match args.get(1) {
                None => read(&path()?)?,
                Some(p) if p == "-" => parse(io::stdin().lock())?,
                Some(p) => read(Path::new(p))?,
            };
            check_commands(&rows)?;
            Ok(json!({"ok":true,"ids":rows.iter().map(|p|&p.id).collect::<Vec<_>>()}))
        }
        ("add", 1) => add(&path()?, parse(io::stdin().lock())?),
        _ => bail!(
            "用法：--mixwork-providers path | check [文件或 -] | add（从标准输入读取 JSON 数组）"
        ),
    }
}
