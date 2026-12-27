//! Registry of trusted readers. Registering a reader never grants access to a goal.
//! Filesystem I/O runs on the detached wake, outside the workspace lock.
use super::*;
use std::path::PathBuf;

#[derive(Serialize)]
pub(super) struct Adapter {
    pub kind: &'static str,
    pub label: &'static str,
    description: &'static str,
    config: &'static str,
    #[serde(skip)]
    pub read: Reader,
}

pub(super) enum Reader {
    Local {
        validate: fn(&str) -> Result<PathBuf>,
        read: fn(&str) -> Result<String>,
    },
    Aggregate(fn(&Connection) -> Result<String>),
    Inbox,
}

pub(super) const CATALOG: &[Adapter] = &[
    Adapter {
        kind: "file",
        label: "指定文本文件",
        description: "按目标间隔读取所选 .md 或 .txt 文件的完整内容。",
        config: "path",
        read: Reader::Local {
            validate: goals::valid_file,
            read: goals::read_file,
        },
    },
    Adapter {
        kind: "workspace",
        label: "本机分析统计",
        description: "仅统计普通分析完成、失败和取消次数。",
        config: "none",
        read: Reader::Aggregate(statistics),
    },
    Adapter {
        kind: "inbox",
        label: "本机接收",
        description: "接收本机工具或手动投递的完整文本快照。新内容会替换上一份快照。",
        config: "inbox",
        read: Reader::Inbox,
    },
];

pub(super) fn adapter(kind: &str) -> Result<&'static Adapter> {
    CATALOG
        .iter()
        .find(|a| a.kind == kind)
        .context("未知渠道类型")
}

pub(super) fn prepare(kind: &str, location: &mut String) -> Result<()> {
    match adapter(kind)?.read {
        Reader::Local { validate, read } => {
            let path = validate(location.trim()).context("请检查本机文件路径和类型")?;
            *location = path.to_str().context("路径编码无效")?.to_owned();
            read(location).context("请选择可读取的 UTF-8 文本，最多 12000 字")?;
        }
        _ => ensure!(location.is_empty(), "此渠道不接受路径"),
    }
    Ok(())
}

fn statistics(db: &Connection) -> Result<String> {
    let (ok, failed, stopped): (i64, i64, i64) = db.query_row(
        "SELECT count(*) FILTER(WHERE r.status='done'),count(*) FILTER(WHERE r.status='failed'),
         count(*) FILTER(WHERE r.status='cancelled') FROM runs r JOIN items i ON r.item=i.id
         WHERE i.channel NOT IN ('goal','skill_demo')",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    Ok(format!(
        "本机普通分析累计完成 {ok} 次，失败 {failed} 次，取消 {stopped} 次。"
    ))
}
