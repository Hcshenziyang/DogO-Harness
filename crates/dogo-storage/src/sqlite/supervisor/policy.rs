//! POLICY.md 是用户可直接编辑的策略来源。冥想只生成独立候选，绝不改写当前策略。
use crate::{
    SqliteStore,
    workspace::{self, Delta},
};
use ring::digest::{SHA256, digest};
use rusqlite::{Connection, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io, path::Path};

const POLICY: &str = "supervisor/POLICY.md";
const LAST_GOOD: &str = "supervisor/history/last-valid.md";
const DEFAULT: &str = r#"---
enabled: true
reflection: true
---
# DogO 调度策略

## 人工约束

遵循用户最新要求。在线判断只使用工具状态、执行者简报和资源用量。
不索取完整上下文，不自行批准操作。没有新增证据时可以先要求简短汇报。
主任务权限由用户设定。按分工为临时执行者分配必要的权限。
遇到权限不足，应由用户决定。独立执行产生更改后，先核对结果，避免重复执行。

## 介入与唤醒

执行顺利时继续放行。连续重复读取或多次失败时，先了解正在验证的假设和可核验的依据。
若原有解释反复失败，可要求寻找反例或发起独立复查。说明下次检查条件，避免反复追问。
根据任务难度调整模型和思考强度。保留有价值的上下文，按需收短工具回执或整理旧轮次。
收尾时核对验收情况，区分通过、失败和未验证。

## 复盘

区分有帮助的干预、无效打扰和错过的时机。总结可复用的条件和例外，不记录个人内容。
候选保存在同目录的 candidates 文件夹。核实后可将适用内容追加到本文件，下一轮生效。
"#;

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    enabled: bool,
    reflection: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            reflection: true,
        }
    }
}

/// 内存库、直接放在共享临时目录的测试库、项目源码中的开发库均无独立策略目录。
pub(crate) fn data_root(db: &Connection) -> Option<String> {
    let file = Path::new(db.path().filter(|p| !p.is_empty())?)
        .canonicalize()
        .ok()?;
    let root = file.parent()?;
    if root.parent().is_none()
        || std::env::temp_dir()
            .canonicalize()
            .is_ok_and(|tmp| root == tmp)
        || root
            .ancestors()
            .any(|p| p.join(".git").symlink_metadata().is_ok())
    {
        return None;
    }
    Some(root.to_str()?.to_owned())
}

fn parse(doc: &str) -> std::result::Result<Value, String> {
    let mut lines = doc.lines();
    if lines.next() != Some("---") {
        return Err("POLICY.md 需要以 --- 开始".into());
    }
    let mut values = serde_json::Map::new();
    loop {
        let line = lines.next().ok_or("POLICY.md 设置区缺少结尾的 ---")?.trim();
        if line == "---" {
            break;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, raw) = line.split_once(':').ok_or("请用 key: value 编写调度设置")?;
        let value: Value = serde_json::from_str(raw.trim()).map_err(|_| "调度设置只接受布尔值")?;
        if values.insert(key.trim().to_owned(), value).is_some() {
            return Err("调度设置重复".into());
        }
    }
    let settings: Settings = serde_json::from_value(Value::Object(values))
        .map_err(|_| "POLICY.md 只支持 enabled 和 reflection 两个布尔选项")?;
    let text = lines.collect::<Vec<_>>().join("\n");
    if text.trim().is_empty() || text.len() > 16 * 1024 {
        return Err("POLICY.md 调度正文不能为空，且不得超过 16 KiB".into());
    }
    let version: String = digest(&SHA256, doc.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(
        json!({"enabled":settings.enabled,"text":text,"version":version,
        "reflection":settings.reflection,"error":null}),
    )
}

/// 文档已经通过 parse。仅替换指定布尔值，保留注释、缩进、行尾和用户正文。
fn set_flag(doc: &mut String, key: &str, value: bool) -> std::result::Result<(), String> {
    let newline = if doc.starts_with("---\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut offset = 0;
    for line in doc.split_inclusive('\n') {
        if offset > 0 && line.trim() == "---" {
            // 有效文档可以省略默认项，在原设置区的结束分隔符前补写即可。
            doc.insert_str(offset, &format!("{key}: {value}{newline}"));
            return Ok(());
        }
        if let Some((field, raw)) = line.split_once(':')
            && field.trim() == key
        {
            let start = offset + line.len() - raw.trim_start().len();
            doc.replace_range(
                start..start + raw.trim().len(),
                if value { "true" } else { "false" },
            );
            return Ok(());
        }
        offset += line.len();
    }
    Err("调度规则格式有误，请修正后再试。".into())
}

fn save(
    root: &str,
    path: String,
    before: Option<String>,
    text: String,
) -> std::result::Result<(), String> {
    workspace::document_changes(
        &Default::default(),
        root,
        &[Delta {
            path,
            before,
            after: Some(text),
        }],
        || Ok(()),
    )
}

/// 仅在升级数据库时执行。只移除旧设置区字段，正文（含换行）和用户开关原样保留。
pub(crate) fn upgrade_policy(root: &str) -> Result<()> {
    let mut changes = Vec::new();
    for path in [POLICY, LAST_GOOD] {
        let Ok(doc) = workspace::read(root, path) else {
            continue;
        };
        let mut header = true;
        let mut cleaned = String::new();
        for (index, line) in doc.split_inclusive('\n').enumerate() {
            if index == 0 {
                header = line.trim() == "---";
            } else if header {
                if line.trim() == "---" {
                    header = false;
                } else if let Some((key, _)) = line.split_once(':')
                    && matches!(
                        key.trim(),
                        "interval_steps"
                            | "interval_secs"
                            | "repeat_batches"
                            | "failure_batches"
                            | "max_decisions"
                            | "on_finish"
                    )
                {
                    continue;
                }
            }
            cleaned.push_str(line);
        }
        if cleaned == doc || parse(&cleaned).is_err() {
            continue;
        }
        changes.push(Delta {
            path: format!("supervisor/history/pre-v7-{}.md", uuid::Uuid::new_v4()),
            before: None,
            after: Some(doc.clone()),
        });
        changes.push(Delta {
            path: path.into(),
            before: Some(doc),
            after: Some(cleaned),
        });
    }
    if !changes.is_empty() {
        workspace::document_changes(&Default::default(), root, &changes, || Ok(()))
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(io::Error::other(e))))?;
    }
    Ok(())
}

pub(super) fn active(root: &str) -> Option<Value> {
    parse(&workspace::read(root, POLICY).ok()?).ok()
}

fn load(root: &str) -> std::result::Result<Value, String> {
    let cached = workspace::read(root, LAST_GOOD).ok();
    let doc = match workspace::read(root, POLICY) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let initial = cached.as_deref().unwrap_or(DEFAULT);
            save(root, POLICY.into(), None, initial.to_owned())?;
            initial.to_owned()
        }
        Err(e) => return Err(e.to_string()),
    };
    let mut policy = parse(&doc)?;
    // 正文有效时有最终决定权，包括人工停用。归档失败不能使旧策略重新生效。
    if cached.as_ref() != Some(&doc)
        && let Err(error) = archive(root, &policy, cached, doc)
    {
        policy["error"] = Value::String(error);
    }
    Ok(policy)
}

fn archive(
    root: &str,
    policy: &Value,
    cached: Option<String>,
    doc: String,
) -> std::result::Result<(), String> {
    let history = format!(
        "supervisor/history/{}.md",
        policy["version"].as_str().unwrap()
    );
    match workspace::read(root, &history) {
        Ok(original) if original == doc => (),
        Ok(_) => return Err("策略历史文件已被外部修改".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => save(root, history, None, doc.clone())?,
        Err(e) => return Err(e.to_string()),
    }
    save(root, LAST_GOOD.into(), cached, doc)
}

impl SqliteStore {
    /// 仅在新一轮启动时读取。策略和版本跟随该轮快照，外部编辑不会改变进行中的任务。
    pub fn supervisor_policy(&self) -> Result<Value> {
        let disabled = || json!({"enabled":false,"version":"","text":"","reflection":false});
        let Some(root) = &self.supervisor_root else {
            return Ok(disabled());
        };
        match load(root) {
            Ok(policy) => Ok(policy),
            Err(error) => {
                let mut fallback = workspace::read(root, LAST_GOOD)
                    .ok()
                    .and_then(|s| parse(&s).ok())
                    .unwrap_or_else(disabled);
                fallback["error"] = Value::String(error);
                Ok(fallback)
            }
        }
    }

    /// 只以磁盘上的有效原件为修改依据，不能拿回退版本去覆盖用户正在编辑的文件。
    /// 文档发布会在替换前再次校验原文。运行中的任务仍持有自己的策略快照。
    pub fn update_supervisor_policy(
        &self,
        version: &str,
        enabled: Option<bool>,
        reflection: Option<bool>,
    ) -> std::result::Result<Value, String> {
        let root = self
            .supervisor_root
            .as_deref()
            .ok_or("当前数据目录不支持调度规则。")?;
        let before = workspace::read(root, POLICY)
            .map_err(|_| "无法读取调度规则，请检查文件和访问权限。")?;
        let policy = parse(&before)?;
        if policy["version"] != version {
            return Err("调度规则已被修改，请确认最新设置后重试。".into());
        }
        if reflection == Some(true) && !enabled.unwrap_or(policy["enabled"] == true) {
            return Err("请先开启任务调度。".into());
        }
        let mut doc = before.clone();
        for (key, change) in [("enabled", enabled), ("reflection", reflection)] {
            if let Some(value) = change
                && policy[key] != value
            {
                set_flag(&mut doc, key, value)?;
            }
        }
        if doc != before {
            parse(&doc)?;
            save(root, POLICY.into(), Some(before), doc)
                .map_err(|_| "无法保存调度规则，请检查文件是否已更改或只读。")?;
        }
        // 与外部编辑走同一版本归档与警告路径。归档失败时以有效正文为准。
        load(root)
    }

    pub fn supervisor_candidate(&self, run: i64, version: &str, text: &str) -> Result<()> {
        self.supervisor_candidate_with_lessons(run, version, text, &Value::Null)
    }

    /// 自然语言只进本机候选文档。另存经过校验的枚举建议供后续同范围任务参考。
    pub fn supervisor_candidate_with_lessons(
        &self,
        run: i64,
        version: &str,
        text: &str,
        lessons: &Value,
    ) -> Result<()> {
        let failure = |error: String| {
            rusqlite::Error::ToSqlConversionFailure(Box::new(io::Error::other(error)))
        };
        let root = self
            .supervisor_root
            .as_ref()
            .ok_or_else(|| failure("没有独立的策略目录".into()))?;
        if version.is_empty()
            || version.len() > 128
            || !version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || text.trim().is_empty()
            || text.len() > 16 * 1024
            || super::excerpt(text).is_none()
        {
            return Err(failure("候选策略无效".into()));
        }
        let mut db = self.db();
        let mut finished = db.prepare(
            "SELECT 1 FROM runs WHERE id=? AND NOT detached AND status IN ('succeeded','failed')",
        )?;
        if !finished.exists([run])? {
            return Err(failure("只能为已结束且仍存在的本轮生成策略候选".into()));
        }
        drop(finished);
        let tags = super::lessons::tags(&db, run, lessons)?;
        let body = format!(
            "# 调度策略候选\n\n来源运行 {run} · 基准版本 `{version}` · 待验证\n\n{}\n",
            text.trim()
        );
        let name = format!("{run}-{}.md", uuid::Uuid::new_v4());
        save(root, format!("supervisor/candidates/{name}"), None, body).map_err(failure)?;
        let tx = db.transaction()?;
        tx.execute(
            "UPDATE task_rounds SET candidate=?1 WHERE run_id=?2",
            rusqlite::params![name, run],
        )?;
        tx.execute(
            "INSERT INTO supervisor_suggestions(run_id,version,tags) VALUES(?1,?2,?3)
             ON CONFLICT(run_id) DO UPDATE SET version=excluded.version,tags=excluded.tags",
            rusqlite::params![run, version, tags],
        )?;
        tx.commit()
    }
}
