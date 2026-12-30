//! 人工将待比较的完整策略正文放入 NEXT.md。领取时归档原件，提前中断也不会重复计费。
use crate::{
    SqliteStore,
    workspace::{self, Delta},
};
use rusqlite::{OptionalExtension, Result, params};
use serde_json::{Value, json};
use std::io;
use uuid::Uuid;

const NEXT: &str = "supervisor/experiments/NEXT.md";

/// 仅由领取操作创建，保存宿主最后一次发布的精确原文。外部手改后不能继续覆盖。
pub struct ExperimentClaim {
    pub(super) id: Uuid,
    run: i64,
    version: String,
    published: String,
    complete: bool,
}

fn render(run: i64, version: &str, report: &Value, complete: bool) -> Result<String> {
    if !report.is_object() {
        return Err(failure("实验报告格式无效".into()));
    }
    let mut data = report.clone();
    data["run"] = json!(run);
    data["baseline_version"] = json!(version);
    data["complete"] = json!(complete);
    data["metering"] = json!("仅统计已返回并完成计量的请求，未返回或未入账的调用不计入。");
    serde_json::to_string_pretty(&data).map_err(|e| failure(e.to_string()))
}

fn failure(message: String) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(io::Error::other(message)))
}

impl SqliteStore {
    /// 以刚结束的任务所用策略为基线。用户手改主策略后不向旧任务的模型发送新策略。
    pub fn claim_supervisor_experiment(
        &self,
        run: i64,
        version: &str,
        initial: &Value,
    ) -> Result<Option<(ExperimentClaim, String, String)>> {
        let Some(root) = self.supervisor_root.as_ref() else {
            return Ok(None);
        };
        let candidate = match workspace::read(root, NEXT) {
            Ok(doc) => doc,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failure(e.to_string())),
        };
        if candidate.trim().is_empty()
            || candidate.len() > 16 * 1024
            || super::excerpt(&candidate).is_none()
        {
            return Err(failure("NEXT.md 需要 1 至 16384 字节策略正文".into()));
        }
        if !self.supervisor_experiment_active(run, version)? {
            return Ok(None);
        }
        let db = self.db();
        let baseline: Option<String> = db.query_row(
            "SELECT json_extract(s.state,'$.policy.text') FROM supervisor_states s JOIN runs r ON r.id=s.run_id
             WHERE r.id=?1 AND r.status IN ('succeeded','failed') AND NOT r.detached
             AND json_extract(s.state,'$.policy.version')=?2 AND json_extract(s.state,'$.policy.reflection')=1",
            params![run,version], |r| r.get(0),
        ).optional()?;
        let Some(baseline) = baseline else {
            return Ok(None);
        };
        let id = Uuid::new_v4();
        let published = render(run, version, initial, false)?;
        workspace::document_changes(
            &Default::default(),
            root,
            &[
                Delta {
                    path: format!("supervisor/experiments/{id}.md"),
                    before: None,
                    after: Some(candidate.clone()),
                },
                Delta {
                    path: format!("supervisor/experiments/{id}.json"),
                    before: None,
                    after: Some(published.clone()),
                },
                Delta {
                    path: NEXT.into(),
                    before: Some(candidate.clone()),
                    after: None,
                },
            ],
            || Ok(()),
        )
        .map_err(failure)?;
        let claim = ExperimentClaim {
            id,
            run,
            version: version.to_owned(),
            published,
            complete: false,
        };
        Ok(Some((claim, baseline, candidate)))
    }

    /// 仅认可当前主策略文件。停用、损坏和已失效的任务不沿用缓存授权或继续计费。
    pub fn supervisor_experiment_active(&self, run: i64, version: &str) -> Result<bool> {
        let Some(root) = self.supervisor_root.as_ref() else {
            return Ok(false);
        };
        let Some(policy) = super::policy::active(root) else {
            return Ok(false);
        };
        if policy["enabled"] != true || policy["reflection"] != true || policy["version"] != version
        {
            return Ok(false);
        }
        self.db().prepare(
            "SELECT 1 FROM supervisor_states s JOIN runs r ON r.id=s.run_id
             WHERE r.id=?1 AND r.status IN ('succeeded','failed') AND NOT r.detached
             AND json_extract(s.state,'$.policy.version')=?2 AND json_extract(s.state,'$.policy.text')=?3
             AND json_extract(s.state,'$.policy.reflection')=1 AND json_extract(s.state,'$.policy.enabled')=1"
        )?.exists(params![run,version,policy["text"].as_str()])
    }

    /// 报告单独保存，不能进入策略或验收回执。不给外部调用方选择目标路径。
    pub fn save_supervisor_experiment(
        &self,
        claim: &mut ExperimentClaim,
        report: &Value,
        complete: bool,
    ) -> Result<()> {
        if claim.complete {
            return Err(failure("实验报告已完成".into()));
        }
        let run = claim.run;
        let root = self
            .supervisor_root
            .as_ref()
            .ok_or_else(|| failure("没有独立的策略目录".into()))?;
        let db = self.db();
        if !db.prepare("SELECT 1 FROM runs WHERE id=? AND NOT detached AND status IN ('succeeded','failed')")?.exists([run])? {
            return Err(failure("原任务已分离或删除".into()));
        }
        let text = render(run, &claim.version, report, complete)?;
        workspace::document_changes(
            &Default::default(),
            root,
            &[Delta {
                path: format!("supervisor/experiments/{}.json", claim.id),
                before: Some(claim.published.clone()),
                after: Some(text.clone()),
            }],
            || Ok(()),
        )
        .map_err(failure)?;
        claim.published = text;
        claim.complete = complete;
        Ok(())
    }

    /// 读取实际已入账的计量。缺少价格时报告保留 null，避免误报免费。
    pub fn supervisor_experiment_meter(&self, run: i64, step: i64) -> Result<Value> {
        self.db().query_row(
            "SELECT meter FROM model_usage m JOIN run_steps s ON m.step_id=s.id
             WHERE s.run_id=?1 AND s.id=?2 AND s.kind='control' AND s.name='supervisor_experiment'",
            params![run, step],
            |r| r.get(0),
        )
    }
}
