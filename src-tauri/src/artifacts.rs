//! Per-conversation library. Immutable text files, their references and the
//! committed answer share one SQLite transaction, including receipt recovery.
//! No path or command from the model ever reaches a filesystem API.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const DAY: i64 = 86_400_000;
pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS artifact_projects(
 item TEXT PRIMARY KEY REFERENCES items, revision INTEGER NOT NULL, rules TEXT NOT NULL, undo TEXT);
CREATE TABLE IF NOT EXISTS artifact_files(
 item TEXT REFERENCES items,key TEXT,meta TEXT NOT NULL,due INTEGER,PRIMARY KEY(item,key));
CREATE INDEX IF NOT EXISTS artifact_due ON artifact_files(due,item) WHERE due IS NOT NULL;
CREATE TABLE IF NOT EXISTS artifact_content(
 id INTEGER PRIMARY KEY,item TEXT REFERENCES items,digest TEXT,body TEXT NOT NULL,UNIQUE(item,digest));
CREATE VIRTUAL TABLE IF NOT EXISTS artifact_terms USING fts5(
 tokens,content='',columnsize=0,detail=none,tokenize='ascii');
CREATE TABLE IF NOT EXISTS artifact_versions(
 item TEXT, key TEXT, version INTEGER, seq INTEGER REFERENCES events, run TEXT, provider TEXT,
 title TEXT, at INTEGER, digest TEXT,bytes INTEGER, PRIMARY KEY(item,key,version),
 UNIQUE(item,key,seq), FOREIGN KEY(item,digest) REFERENCES artifact_content(item,digest),
 FOREIGN KEY(item,key) REFERENCES artifact_files(item,key));
CREATE INDEX IF NOT EXISTS artifact_results ON events(item,seq) WHERE kind='result';
CREATE INDEX IF NOT EXISTS artifact_digest ON artifact_versions(item,digest);
CREATE INDEX IF NOT EXISTS artifact_history ON events(item,seq DESC) WHERE kind='artifact';
";

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    folder: String,
    days: i64,
    mode: String,
}
impl Default for Rules {
    fn default() -> Self {
        Self {
            folder: "tests".into(),
            days: 30,
            mode: "auto".into(),
        }
    }
}
fn folder_name(s: &str) -> Result<&'static str> {
    Ok(match s {
        "delivery" => "正式交付",
        "design" => "设计资料",
        "tests" => "测试验证",
        "evidence" => "证据材料",
        "process" => "过程材料",
        _ => bail!("未知成果目录"),
    })
}
impl Rules {
    fn validate(&self) -> Result<()> {
        folder_name(&self.folder)?;
        ensure!(
            matches!(self.days, 0 | 7 | 30 | 90)
                && matches!(self.mode.as_str(), "auto" | "confirm"),
            "整理规则无效"
        );
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Lock {
        key: String,
        value: bool,
    },
    Folder {
        key: String,
        folder: String,
    },
    Adopt {
        key: String,
        version: i64,
    },
    Defer {
        key: String,
    },
    Archive {
        key: String,
        value: bool,
    },
    Resume {
        key: String,
    },
    Undo,
    Backfill,
    Rules {
        rules: Rules,
        existing: bool,
        token: String,
    },
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct File {
    key: String,
    name: String,
    kind: String,
    folder: String,
    manual: bool,
    locked: bool,
    archived: bool,
    keep: bool,
    current: i64,
    latest: i64,
    pending: bool,
    awaiting: bool,
    at: i64,
    size: i64,
    days: i64,
}
impl File {
    fn location(&self, rules: &Rules) -> String {
        match self.kind.as_str() {
            "answer" => "delivery",
            "review" => &rules.folder,
            "evidence" => "evidence",
            _ => "process",
        }
        .to_string()
    }
    fn due(&self) -> Option<i64> {
        (self.kind == "process" && !self.locked && !self.keep && !self.archived && self.days > 0)
            .then(|| self.at.saturating_add(self.days * DAY))
    }
    fn save(&self, tx: &Transaction<'_>, id: &str) -> Result<()> {
        tx.execute("INSERT INTO artifact_files VALUES(?,?,?,?) ON CONFLICT(item,key) DO UPDATE SET meta=excluded.meta,due=excluded.due",
 params![id,self.key,serde_json::to_string(self)?,self.due()])?;
        Ok(())
    }
}
fn find(db: &Connection, id: &str, key: &str) -> Result<Option<File>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT meta FROM artifact_files WHERE item=? AND key=?",
            params![id, key],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(|s| Ok(serde_json::from_str(&s)?)).transpose()
}
fn files(db: &Connection, id: &str) -> Result<Vec<File>> {
    let mut stmt = db.prepare("SELECT meta FROM artifact_files WHERE item=?")?;
    let mut out = Vec::new();
    let mut cur = stmt.query([id])?;
    while let Some(r) = cur.next()? {
        out.push(serde_json::from_str(&r.get::<_, String>(0)?)?)
    }
    Ok(out)
}

#[derive(Serialize, Deserialize)]
struct Undo {
    rules: Rules,
    files: Vec<File>,
}
#[derive(Default)]
struct Project {
    revision: i64,
    rules: Rules,
    undo: Option<String>,
}
impl Project {
    fn load(db: &Connection, id: &str) -> Result<Self> {
        let saved: Option<(i64, String, Option<String>)> = db
            .query_row(
                "SELECT revision,rules,undo FROM artifact_projects WHERE item=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        Ok(if let Some((revision, s, undo)) = saved {
            Self {
                revision,
                rules: serde_json::from_str(&s)?,
                undo,
            }
        } else {
            item(db, id)?;
            Self::default()
        })
    }
    fn check(&self, revision: i64) -> Result<()> {
        ensure!(self.revision == revision, "成果已变化，请刷新后再操作");
        Ok(())
    }
    fn save(&self, tx: &Transaction<'_>, id: &str, undo: Option<Undo>) -> Result<()> {
        // Call immediately after appending the audit event that describes this batch.
        let revision = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO artifact_projects VALUES(?,?,?,?) ON CONFLICT(item) DO UPDATE SET
 revision=excluded.revision,rules=excluded.rules,undo=excluded.undo",
            params![
                id,
                revision,
                serde_json::to_string(&self.rules)?,
                undo.as_ref().map(serde_json::to_string).transpose()?
            ],
        )?;
        Ok(())
    }
}

struct Document {
    kind: &'static str,
    label: &'static str,
    body: String,
}
fn documents(seq: i64, answer: &Value, team: &Value) -> Result<Vec<Document>> {
    let title = answer["title"].as_str().unwrap_or("分析答复");
    let body = answer["body"]
        .as_str()
        .or_else(|| answer["summary"].as_str())
        .unwrap_or("");
    let mut report = format!("# {title}\n\n{body}\n");
    if let Some(q) = answer["question"].as_str().filter(|s| !s.is_empty()) {
        report += &format!("\n## 待裁决\n\n{q}\n");
    }
    let mut docs = vec![Document {
        kind: "answer",
        label: "分析答复.md",
        body: report,
    }];
    let mut process = json!({"result":seq,"title":title,"round":team["round"],"calls":team["calls"],
 "owner":team["owner"],"voters":team["voters"],"organization":team["organization"]});
    if let Some(repair) = team.get("repair") {
        process["repair"] = repair.clone();
    }
    docs.push(Document {
        kind: "process",
        label: "运行摘要.json",
        body: serde_json::to_string_pretty(&process)?,
    });
    if team["check"]["accept"] == true {
        let check = &team["check"];
        let mut review = format!(
            "# 复核报告 · {title}\n\n结果记录 #{seq}\n\n{}\n",
            check["reason"].as_str().unwrap_or("复核通过")
        );
        let mut evidence = Vec::new();
        for r in team["reports"].as_array().into_iter().flatten() {
            let member = r["task"]["key"].as_str().unwrap_or("成员");
            let opinion = &r["opinion"];
            review += &format!(
                "\n## {member}\n\n{}\n",
                opinion["finding"].as_str().unwrap_or("")
            );
            if let Some(d) = opinion["dissent"].as_str().filter(|s| !s.is_empty()) {
                review += &format!("\n保留意见　{d}\n");
            }
            // Never copy prompts, full source documents or member memory into evidence.
            evidence.push(json!({"member":member,"source":r["evidence"],"quote":opinion["quote"]}));
        }
        docs.push(Document {
            kind: "review",
            label: "复核报告.md",
            body: review,
        });
        if !evidence.is_empty() {
            docs.push(Document {
                kind: "evidence",
                label: "核查引文.json",
                body: serde_json::to_string_pretty(&evidence)?,
            });
        }
    }
    Ok(docs)
}

fn sha(body: &str) -> String {
    format!("{:x}", Sha256::digest(body.as_bytes()))
}

// Only encoded adjacent characters ever reach MATCH. Punctuation and FTS
// operators remain literal. Check candidates against the exact substring too.
fn pairs(text: &str) -> impl Iterator<Item = String> + '_ {
    let chars = text.chars().map(|c| c.to_ascii_lowercase() as u32);
    chars
        .clone()
        .zip(chars.skip(1))
        .map(|(a, b)| format!("p{a:x}z{b:x}"))
}

fn index_terms(id: &str, body: &str) -> String {
    use std::collections::HashSet;
    let unique: HashSet<_> = pairs(body).collect();
    let mut tokens = format!("s{}", sha(id));
    for pair in unique {
        tokens.push(' ');
        tokens.push_str(&pair);
    }
    tokens
}

const MISSING: &str =
    "SELECT count(*) FROM events e JOIN runs r ON r.id=e.run AND r.item=e.item AND r.status='done' WHERE e.item=? AND e.kind='result' AND NOT EXISTS(
 SELECT 1 FROM artifact_versions v WHERE v.item=e.item AND v.key='answer' AND v.seq=e.seq)";

fn ingest(tx: &Transaction<'_>, id: &str, seq: i64, rules: &Rules) -> Result<Value> {
    let (run,provider,at,raw):(String,String,i64,String)=tx.query_row(
 "SELECT e.run,e.actor,e.at,e.detail FROM events e JOIN runs r ON r.id=e.run AND r.item=e.item
 WHERE e.seq=? AND e.item=? AND e.kind='result' AND r.status='done'",params![seq,id],
 |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    let answer: Value = serde_json::from_str(&raw)?;
    let team: String = tx
        .query_row(
            "SELECT detail FROM events WHERE run=? AND item=? AND kind='team_round'",
            params![run, id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_else(|| "null".into());
    let team: Value = serde_json::from_str(&team)?;
    let title = answer["title"].as_str().unwrap_or("分析答复");
    let awaiting = answer["question"].as_str().is_some_and(|q| !q.is_empty());
    // The answer and any review share a round number. Older results may be
    // imported later, so reserve their positions before accepting a new result.
    let round = if let Some((last,last_seq)) = tx.query_row(
        "SELECT version,seq FROM artifact_versions WHERE item=? AND key='answer' ORDER BY version DESC LIMIT 1",
        [id], |r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?))).optional()?.filter(|(_,last_seq)| *last_seq<seq) {
        last + tx.query_row("SELECT count(*) FROM events WHERE item=? AND kind='result' AND seq>? AND seq<=?",
            params![id,last_seq,seq],|r|r.get::<_,i64>(0))?
    } else {
        tx.query_row("SELECT count(*) FROM events WHERE item=? AND kind='result' AND seq<=?",
            params![id,seq],|r|r.get::<_,i64>(0))?
    };
    let mut created = Vec::new();
    for doc in documents(seq, &answer, &team)? {
        let per_run = matches!(doc.kind, "process" | "evidence");
        let (key, name) = if per_run {
            (
                format!("{}-{seq}", doc.kind),
                format!("#{seq} {}", doc.label),
            )
        } else {
            (doc.kind.into(), doc.label.to_string())
        };
        let previous = find(tx, id, &key)?;
        let version = if per_run { 1 } else { round };
        let mut file = previous.unwrap_or(File {
            key: key.clone(),
            name,
            kind: doc.kind.into(),
            folder: String::new(),
            manual: false,
            locked: false,
            archived: false,
            keep: false,
            current: 0,
            latest: 0,
            pending: false,
            awaiting,
            at,
            size: 0,
            days: rules.days,
        });
        let digest = sha(&doc.body);
        let bytes = doc.body.len() as i64;
        let outcome = if version > file.latest {
            file.awaiting = awaiting;
            file.latest = version;
            file.at = at;
            file.size = bytes;
            if !file.manual && !file.locked && !file.archived {
                file.folder = file.location(rules);
            }
            file.pending =
                !per_run && (file.locked || file.archived || awaiting || rules.mode == "confirm");
            if !file.pending {
                file.current = version;
            }
            file.save(tx, id)?;
            if file.locked {
                "锁定保留"
            } else if file.archived {
                "已归档，保留候选"
            } else if file.pending {
                "等待确认"
            } else {
                "自动收录"
            }
        } else {
            "历史补录"
        };
        let inserted = tx.execute(
            "INSERT INTO artifact_content(item,digest,body) VALUES(?,?,?) ON CONFLICT(item,digest) DO NOTHING",
            params![id, digest, doc.body],
        )?;
        if inserted == 1 {
            let rowid = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO artifact_terms(rowid,tokens) VALUES(?,?)",
                params![rowid, index_terms(id, &doc.body)],
            )?;
        } else {
            let intact: bool = tx.query_row(
                "SELECT body=? FROM artifact_content WHERE item=? AND digest=?",
                params![doc.body, id, digest],
                |r| r.get(0),
            )?;
            ensure!(intact, "已保存的同名摘要内容不一致，无法复用");
        }
        let author = if doc.kind == "review" {
            team["organization"]["reviewer"]
                .as_str()
                .unwrap_or(&provider)
        } else {
            &provider
        };
        tx.execute(
            "INSERT INTO artifact_versions(item,key,version,seq,run,provider,title,at,digest,bytes)
             VALUES(?,?,?,?,?,?,?,?,?,?)",
            params![id, key, version, seq, run, author, title, at, digest, bytes],
        )?;
        created.push(json!({"key":key,"version":version,"digest":digest,"outcome":outcome,"folder":file.folder}));
    }
    Ok(json!({"source":seq,"created":created}))
}

pub(super) fn capture(tx: &Transaction<'_>, r: &Run) -> Result<()> {
    let seq: i64 = tx.query_row(
        "SELECT seq FROM events WHERE run=? AND item=? AND kind='result'",
        params![r.id, r.item],
        |row| row.get(0),
    )?;
    let p = Project::load(tx, &r.item)?;
    let mut detail = ingest(tx, &r.item, seq, &p.rules)?;
    detail["summary"] = json!(format!(
        "答复记录 #{seq} · {}",
        detail["created"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                let s = v["key"].as_str().unwrap_or("");
                let label = match s {
                    "answer" => "答复",
                    "review" => "复核报告",
                    _ if s.starts_with("evidence") => "引文",
                    _ => "运行摘要",
                };
                format!("{label}{}", v["outcome"].as_str().unwrap_or(""))
            })
            .collect::<Vec<_>>()
            .join("，")
    ));
    append(
        tx,
        &r.item,
        Some(&r.id),
        "运行层",
        "artifact",
        "已收录本轮成果",
        &detail,
    )?;
    p.save(tx, &r.item, None)
}

struct Plan {
    edits: Vec<(File, File)>,
    changes: Vec<String>,
    skipped: usize,
}
impl Plan {
    fn token(&self, id: &str, rev: i64, rules: &Rules, existing: bool) -> String {
        digest(&json!([id, rev, rules, existing, self.edits]))
    }
}
fn plan(db: &Connection, id: &str, rules: &Rules, existing: bool, at: i64) -> Result<Plan> {
    rules.validate()?;
    let mut result = Plan {
        edits: vec![],
        changes: vec![],
        skipped: 0,
    };
    if !existing {
        return Ok(result);
    }
    for old in files(db, id)? {
        if old.locked || old.archived {
            result.skipped += 1;
            continue;
        }
        let mut file = old.clone();
        let mut why = Vec::new();
        if !file.manual {
            file.folder = file.location(rules);
            if file.folder != old.folder {
                why.push(format!(
                    "{} → {}",
                    folder_name(&old.folder)?,
                    folder_name(&file.folder)?
                ));
            }
        }
        if file.kind == "process" && !file.keep {
            file.days = rules.days;
            if file.due().is_some_and(|d| d <= at) {
                file.archived = true;
                why.push("移入归档".to_string())
            } else if file.days != old.days {
                why.push(if file.days == 0 {
                    "只手动归档".to_string()
                } else {
                    format!("生成 {} 天后归档", file.days)
                })
            }
        }
        if !file.awaiting && file.pending && rules.mode == "auto" {
            file.current = file.latest;
            file.pending = false;
            why.push(format!("采用 v{}", file.latest));
        }
        if !why.is_empty() {
            result
                .changes
                .push(format!("{} · {}", file.name, why.join("，")));
            result.edits.push((old, file));
        }
    }
    Ok(result)
}

fn apply_one(
    tx: &Transaction<'_>,
    id: &str,
    p: &Project,
    change: &Change,
) -> Result<(String, String, File)> {
    use Change::*;
    let key = match change {
        Lock { key, .. }
        | Folder { key, .. }
        | Adopt { key, .. }
        | Defer { key }
        | Archive { key, .. }
        | Resume { key } => key,
        _ => bail!("未知操作"),
    };
    let old = find(tx, id, key)?.context("找不到该事项的成果")?;
    let mut f = old.clone();
    ensure!(
        !f.archived || matches!(change, Archive { value: false, .. }),
        "请先恢复归档成果"
    );
    let title = match change {
        Lock { value, .. } => {
            f.locked = *value;
            if *value {
                "锁定成果"
            } else {
                "解除锁定"
            }
        }
        Folder { folder, .. } => {
            ensure!(!f.locked, "请先解锁再调整归类");
            f.manual = folder != "auto";
            f.folder = if f.manual {
                folder_name(folder)?;
                folder.clone()
            } else {
                f.location(&p.rules)
            };
            if f.manual {
                "指定成果归类"
            } else {
                "恢复自动归类"
            }
        }
        Adopt { version, .. } => {
            ensure!(
                matches!(f.kind.as_str(), "answer" | "review"),
                "此类成果不支持切换版本"
            );
            ensure!(tx.query_row("SELECT EXISTS(SELECT 1 FROM artifact_versions WHERE item=? AND key=? AND version=?)",params![id,key,version],|r|r.get::<_,bool>(0))?,"没有这个版本");
            f.current = *version;
            f.locked = true;
            f.pending = false;
            "采用并锁定版本"
        }
        Defer { .. } => {
            ensure!(f.pending, "没有待确认的版本");
            f.pending = false;
            "保留原有版本"
        }
        Archive { value, .. } => {
            ensure!(!f.locked, "请先解锁再归档");
            ensure!(f.archived != *value, "归档状态已变化");
            f.archived = *value;
            f.keep = !*value;
            if *value {
                "归档成果"
            } else {
                "恢复成果"
            }
        }
        Resume { .. } => {
            ensure!(
                !f.locked && f.keep && f.kind == "process",
                "没有可恢复的自动归档规则"
            );
            f.keep = false;
            f.days = p.rules.days;
            "恢复自动归档"
        }
        _ => bail!("未知操作"),
    };
    ensure!(old != f, "成果状态没有变化");
    f.save(tx, id)?;
    let detail = format!(
        "{} · {} · {}",
        f.name,
        folder_name(&f.folder)?,
        if f.current > 0 {
            format!("当前 v{}", f.current)
        } else {
            "暂未采用".into()
        }
    );
    Ok((title.to_string(), detail, old))
}

fn backfill(tx: &Transaction<'_>, id: &str, rules: &Rules) -> Result<Vec<Value>> {
    let batch = rows(
        tx,
        "SELECT e.seq FROM events e JOIN runs r ON e.run=r.id AND r.item=e.item AND r.status='done'
 WHERE e.item=? AND e.kind='result' AND NOT EXISTS(SELECT 1 FROM artifact_versions v
 WHERE v.item=e.item AND v.key='answer' AND v.seq=e.seq) ORDER BY e.seq LIMIT 30",
        [id],
    )?;
    ensure!(!batch.is_empty(), "没有需要补录的已完成答复");
    batch
        .iter()
        .map(|e| ingest(tx, id, e["seq"].as_i64().context("缺少结果编号")?, rules))
        .collect()
}

impl Store {
    pub fn artifact_search(&self, id: &str, query: &str) -> Result<Value> {
        let term = query.trim();
        ensure!(
            (1..=96).contains(&term.chars().count()) && !term.contains('\0'),
            "请输入 1 至 96 个字符"
        );
        let mut tokens = format!("s{}", sha(id));
        for pair in pairs(term).take(12) {
            tokens.push_str(" AND ");
            tokens.push_str(&pair);
        }
        let mut hits = rows(
            &self.db,
            "SELECT v.key,v.version,v.seq,
             substr(c.body,max(1,instr(lower(c.body),lower(?2))-32),length(?2)+70) AS snippet
             FROM artifact_terms t
             JOIN artifact_content c ON c.id=t.rowid AND c.item=?1
             JOIN artifact_versions v ON v.item=c.item AND v.digest=c.digest
             WHERE artifact_terms MATCH ?3 AND instr(lower(c.body),lower(?2))>0
             ORDER BY v.seq DESC,v.key LIMIT 41",
            params![id, term, tokens],
        )?;
        let more = hits.len() > 40;
        hits.truncate(40);
        Ok(json!({"hits":hits,"more":more}))
    }

    pub fn artifact_preview(
        &self,
        id: &str,
        rev: i64,
        rules: &Rules,
        existing: bool,
    ) -> Result<Value> {
        let p = Project::load(&self.db, id)?;
        p.check(rev)?;
        let preview = plan(&self.db, id, rules, existing, now()?)?;
        Ok(
            json!({"token":preview.token(id,rev,rules,existing),"changes":preview.changes,"skipped":preview.skipped}),
        )
    }

    pub fn artifact_change(&mut self, id: &str, rev: i64, change: Change) -> Result<Value> {
        self.write(|tx| {
            let mut p = Project::load(tx, id)?;
            p.check(rev)?;
            let mut prior = Undo {
                rules: p.rules.clone(),
                files: Vec::new(),
            };
            let mut extra = Value::Null;
            let (title, summary, can_undo) = match &change {
                Change::Undo => {
                    let saved: Undo =
                        serde_json::from_str(p.undo.as_deref().context("没有可撤销的整理操作")?)?;
                    p.rules = saved.rules;
                    for mut f in saved.files {
                        // A restored overdue file must not immediately disappear on the next tick.
                        if f.due()
                            .is_some_and(|t| t <= chrono::Utc::now().timestamp_millis())
                        {
                            f.keep = true;
                        }
                        f.save(tx, id)?;
                    }
                    (
                        "撤销整理".into(),
                        format!("恢复操作 #{} 前的设置和归类，保留文件版本", p.revision),
                        false,
                    )
                }
                Change::Backfill => {
                    let list = backfill(tx, id, &p.rules)?;
                    let count = list.len();
                    extra = json!(list);
                    (
                        "补录历史成果".into(),
                        format!("收录 {count} 轮历史答复，原始记录不变"),
                        false,
                    )
                }
                Change::Rules {
                    rules,
                    existing,
                    token,
                } => {
                    let preview = plan(tx, id, rules, *existing, now()?)?;
                    ensure!(
                        token == &preview.token(id, rev, rules, *existing),
                        "整理范围已变化，请重新预览"
                    );
                    ensure!(
                        *rules != p.rules || !preview.edits.is_empty(),
                        "规则和文件没有变化"
                    );
                    for (old, new) in preview.edits {
                        prior.files.push(old);
                        new.save(tx, id)?;
                    }
                    p.rules = rules.clone();
                    let summary = format!(
                        "复核报告归入{} · {} · {} · 整理 {} 份已有文件",
                        folder_name(&rules.folder)?,
                        if rules.days == 0 {
                            "只手动归档".into()
                        } else {
                            format!("过程记录 {} 天归档", rules.days)
                        },
                        if rules.mode == "auto" {
                            "自动采用"
                        } else {
                            "等待确认"
                        },
                        prior.files.len()
                    );
                    extra = json!(preview.changes);
                    ("调整项目规则".into(), summary, true)
                }
                _ => {
                    let (title, summary, old) = apply_one(tx, id, &p, &change)?;
                    prior.files.push(old);
                    (title, summary, true)
                }
            };
            let detail =
                json!({"summary":summary,"before":p.revision,"change":change,"records":extra});
            append(tx, id, None, "我", "artifact", &title, &detail)?;
            p.save(tx, id, can_undo.then_some(prior))
        })?;
        self.artifacts(id)
    }

    pub fn artifacts(&self, id: &str) -> Result<Value> {
        let db = &self.db;
        let p = Project::load(db, id)?;
        let mut all = files(db, id)?;
        all.sort_by_key(|f| {
            (
                !f.pending,
                f.archived,
                match f.kind.as_str() {
                    "answer" => 0,
                    "review" => 1,
                    "evidence" => 2,
                    _ => 3,
                },
                std::cmp::Reverse(f.at),
            )
        });
        let mut versions: HashMap<String, Vec<Value>> = HashMap::new();
        let metadata = rows(
            db,
            "SELECT key,version,seq,run,provider,title,at,digest,bytes
             FROM artifact_versions WHERE item=? ORDER BY key,version DESC",
            [id],
        )?;
        for mut v in metadata {
            let key = v["key"].as_str().context("缺少成果编号")?.to_owned();
            v.as_object_mut().unwrap().remove("key");
            versions.entry(key).or_default().push(v);
        }
        let mut output = Vec::new();
        for f in all {
            let mut entry = json!(f);
            entry["versions"] = json!(versions.remove(&f.key).unwrap_or_default());
            output.push(entry);
        }
        let history = rows(
            db,
            "SELECT seq,at,actor,title,json_extract(detail,'$.summary') AS detail FROM events
 WHERE item=? AND kind='artifact' ORDER BY seq DESC LIMIT 80",
            [id],
        )?;
        let missing: i64 = db.query_row(MISSING, [id], |r| r.get(0))?;
        Ok(
            json!({"id":id,"revision":p.revision,"rules":p.rules,"files":output,"undo":p.undo.is_some(),"missing":missing,"history":history}),
        )
    }

    pub fn artifact_read(&self, id: &str, key: &str, version: i64) -> Result<Value> {
        let (body,digest,bytes,seq):(String,String,i64,i64)=self.db.query_row("SELECT c.body,c.digest,v.bytes,v.seq FROM artifact_versions v
 JOIN artifact_content c ON c.item=v.item AND c.digest=v.digest WHERE v.item=? AND v.key=? AND v.version=?",params![id,key,version],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))).context("未找到对应成果版本")?;
        ensure!(
            sha(&body) == digest && body.len() as i64 == bytes,
            "成果内容校验失败，已停止读取"
        );
        Ok(json!({"body":body,"digest":digest,"seq":seq}))
    }

    pub fn artifact_export_log(
        &mut self,
        id: &str,
        key: &str,
        version: i64,
        file: &str,
        detail: &Value,
    ) -> Result<()> {
        self.write(|tx|append(tx,id,None,"我","artifact","导出成果副本",&json!({"summary":format!("已导出 {file}"),"key":key,"version":version,"digest":detail["digest"],"source":detail["seq"]})))
    }

    // At most one item's bounded batch per pass, independent of Agent lifetimes.
    pub fn archive_due(&mut self, at: i64) -> Result<bool> {
        let Some(id) = self
            .db
            .query_row(
                "SELECT item FROM artifact_files WHERE due<=? ORDER BY due LIMIT 1",
                [at],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        else {
            return Ok(false);
        };
        self.write(|tx| {
            let p = Project::load(tx, &id)?;
            let due = rows(
                tx,
                "SELECT meta FROM artifact_files WHERE item=? AND due<=? ORDER BY due LIMIT 100",
                params![id, at],
            )?;
            let mut prior = Undo {
                rules: p.rules.clone(),
                files: Vec::new(),
            };
            for r in due {
                let mut f: File =
                    serde_json::from_str(r["meta"].as_str().context("归档元数据错误")?)?;
                ensure!(f.due().is_some_and(|d| d <= at), "成果归档期限不一致");
                prior.files.push(f.clone());
                f.archived = true;
                f.save(tx, &id)?;
            }
            let keys = prior.files.iter().map(|f| &f.key).collect::<Vec<_>>();
            let detail = json!({
                "summary":format!("归档到期过程记录 {} 份，保留原件",keys.len()),
                "files":keys
            });
            append(
                tx,
                &id,
                None,
                "运行层",
                "artifact",
                "自动归档过程记录",
                &detail,
            )?;
            p.save(tx, &id, Some(prior))?;
            Ok(true)
        })
    }
}

#[cfg(test)]
#[path = "artifacts/tests.rs"]
mod tests;
