//! 恢复时兼容旧的序列化格式，所有新结果只写当前指纹。
use super::{Result, Stage};
use crate::agent::AgentSettings;

pub(super) fn fingerprint(bytes: &str) -> String {
    format!(
        "{:?}",
        ring::digest::digest(&ring::digest::SHA256, bytes.as_bytes())
    )
}

// 旧主分支按有序 JSON 的原始字节计算指纹，不能转成对象后重排。
// 仅固定成员关闭临时授权且所有上游均已按旧版核对，才尝试第二个摘要。
// 精确移除新增的两个默认字段，保留目录、任务、交接正文和全部旧助手设置。
pub(super) fn fixed_receipt_key(
    original: &str,
    stage: &Stage,
    prior: Option<String>,
    worker: &AgentSettings,
) -> Result<Option<String>> {
    let Some(prior) = prior else { return Ok(None) };
    if stage.agent_id.is_none()
        || stage.check.is_some()
        || worker.preferences.allow_temporary
        || !worker.preferences.temporary_models.is_empty()
    {
        return Ok(None);
    }
    let current = serde_json::to_string(&(original, stage, prior, worker))?;
    const NEW_DEFAULTS: &str = r#","allow_temporary":false,"temporary_models":[]"#;
    Ok(current
        .split_once(NEW_DEFAULTS)
        .map(|(before, after)| fingerprint(&format!("{before}{after}"))))
}

// 旧协作分支的原始配置也参与摘要。只有所有检查都能无损恢复为旧格式时才生成备用指纹。
// 替换完整的对象字段，JSON 字符串内的引号已转义，不会误改用户任务、交接或系统指令。
pub(super) fn checked_receipt_key(
    mut serialized: String,
    stage: &Stage,
    worker: &AgentSettings,
) -> Result<Option<String>> {
    let mut replaced = false;
    for check in std::iter::once(stage)
        .chain(&worker.preferences.workflow)
        .filter_map(|s| s.check.as_ref())
    {
        let Some(old) = check.previous_encoding() else {
            return Ok(None);
        };
        let marker = format!(r#""check":{}"#, serde_json::to_string(check)?);
        let Some((before, after)) = serialized.split_once(&marker) else {
            return Ok(None);
        };
        serialized = format!(r#"{before}"check":{old}{after}"#);
        replaced = true;
    }
    Ok(replaced.then(|| fingerprint(&serialized)))
}

/// 不论实际运行还是恢复，都从同一份输入生成指纹。独立审查隐藏上游正文之前必须计算指纹。
pub(super) struct Receipt {
    pub key: String,
    pub previous: Option<String>,
}
pub(super) enum Recovery {
    Existing {
        child: super::ChildResult,
        legacy: bool,
    },
    Pending(Receipt),
}

impl super::PlanContext<'_> {
    pub(super) fn recover(
        &self,
        node: &crate::store::Node,
        worker: &AgentSettings,
        original: &str,
        previous: &str,
        legacy_text: impl FnOnce() -> Option<String>,
    ) -> Result<Recovery> {
        let stage = &node.stage;
        let encoded = serde_json::to_string(&(original, stage, previous, worker))?;
        let key = fingerprint(&encoded);
        let previous = if node.status == "completed" || node.revising {
            checked_receipt_key(encoded, stage, worker)?
        } else {
            None
        };
        if node.status != "completed" {
            return Ok(Recovery::Pending(Receipt { key, previous }));
        }

        let load = |fingerprint: &str| {
            self.runner
                .store
                .node_result(self.runner.run_id, node.number, fingerprint)
        };
        for candidate in std::iter::once(&key).chain(previous.as_ref()) {
            if let Some(value) = load(candidate)? {
                return Ok(Recovery::Existing {
                    child: serde_json::from_value(value)?,
                    legacy: false,
                });
            }
        }
        if let Some(key) = fixed_receipt_key(original, stage, legacy_text(), worker)?
            && let Some(value) = load(&key)?
        {
            return Ok(Recovery::Existing {
                child: serde_json::from_value(value)?,
                legacy: true,
            });
        }
        Err(format!(
            "任务 {} 的基线或助手设置已变化，不能复用旧结果，请核对并重新发起",
            node.number
        )
        .into())
    }
}
