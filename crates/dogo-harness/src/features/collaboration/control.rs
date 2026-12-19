//! 协作任务图的执行中编辑、反馈和依赖调整。
use crate::agent::Policy;
use crate::runtime::{RunError, RunResult, RunService};
use crate::store::GraphAction;
use serde_json::Value;

impl RunService {
    pub fn graph_action(&self, chat: i64, run: i64, input: GraphAction) -> RunResult<Value> {
        let view = tokio::task::block_in_place(|| {
            let s = &self.store;
            if let Some(stage) = &input.stage {
                let lead = s
                    .run_agent(chat, run)?
                    .ok_or_else(|| RunError::Missing("无此任务".into()))?;
                let agent = s.agent(lead)?;
                let prefs = &agent.settings.preferences;
                prefs.validate_stage(stage).map_err(RunError::invalid)?;
                if stage.agent_id.is_some_and(|id| {
                    id == lead
                        || !s
                            .agent(id)
                            .is_ok_and(|a| prefs.permits_target(id, &a.settings.model))
                }) {
                    return Err(RunError::invalid("助手未授权或任务内容不合法"));
                }
            }
            if !s.graph_action(chat, run, input)? {
                return Err(RunError::conflict("任务状态已变化或依赖无效，请刷新后核对"));
            }

            Ok(s.graph_view(chat, run)?)
        })?;
        self.notify_changed(chat, run);
        Ok(view)
    }
}
