//! 应用装配层持有数据库及停机信号，具体触发器只获得计划输入和限定项目的 SessionPort。
use super::{AppState, PluginHost};
#[cfg(feature = "triggers")]
use dogo_harness::runs::delivery::Action;
use dogo_harness::runs::{
    RunError, RunInference, RunResult,
    delivery::{Delivery, Destination, SessionPort},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
#[cfg(feature = "triggers")]
use std::time::{SystemTime, UNIX_EPOCH};
use std::{sync::Arc, time::Duration};
#[cfg(feature = "triggers")]
use {dogo_plugin_greeting as greeting, dogo_plugin_scheduler as scheduler};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub source: String,
    pub project: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inference: Option<RunInference>,
    pub destination: Destination,
    pub text: String,
    pub on_finish: Option<Destination>,
    pub due: Option<i64>,
    pub period: Option<i64>,
}
impl Plan {
    fn port(&self, state: &AppState, source: &str) -> RunResult<SessionPort> {
        state.runs.planned_session(
            source,
            self.project,
            self.workspace_id,
            self.inference.clone(),
        )
    }

    fn input(&self) -> Delivery {
        Delivery {
            key: String::new(),
            destination: self.destination.clone(),
            text: self.text.clone(),
            on_finish: self.on_finish.clone(),
            supersede_key: None,
            expires_at: None,
        }
    }
    pub fn save(self, state: &AppState) -> RunResult<i64> {
        if !matches!(self.source.as_str(), "scheduler" | "greeting")
            || !state.features.enabled(&self.source)
        {
            return Err(RunError::Invalid("当前构建未启用触发插件".into()));
        }
        #[cfg(feature = "triggers")]
        match self.source.as_str() {
            "scheduler" if scheduler::valid(self.due, self.period) => {}
            "greeting" if greeting::valid(self.due, self.period) => {}
            _ => return Err(RunError::Invalid("触发器类型或周期无效".into())),
        }
        let port = self.port(state, &self.source)?;
        port.validate(&self.input())?;
        Ok(state.with_store(|s| s.add_trigger(&self.source, &json!(self), self.due))?)
    }
}
#[cfg(feature = "triggers")]
fn fire(state: &AppState, source: &str, date: Option<&str>) -> RunResult<()> {
    if !state.features.enabled(source) || !state.with_store(|s| s.delivery_enabled(source))? {
        return Ok(());
    }
    for row in state.with_store(|s| s.trigger_plans(Some(source)))? {
        let id = row["id"].as_i64().unwrap();
        let result = (|| -> RunResult<Option<i64>> {
            let plan: Plan = serde_json::from_value(row["config"].clone())
                .map_err(|e| RunError::Invalid(e.to_string()))?;
            let port = plan.port(state, source)?;
            let mut input = plan.input();
            if input.destination.action == Action::Notify && !input.destination.model_readable {
                input.supersede_key = Some(format!("plan:{id}"));
            }
            if let Some(date) = date {
                greeting::open(port, id, date, input)?;
                Ok(None)
            } else {
                let due = row["due"]
                    .as_i64()
                    .ok_or_else(|| RunError::Invalid("缺少执行时间".into()))?;
                let period = plan
                    .period
                    .filter(|n| *n >= 60)
                    .ok_or_else(|| RunError::Invalid("周期无效".into()))?;
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs() as i64;
                scheduler::tick(port, id, due, period, now, input).map(Some)
            }
        })();
        let (due, error) = match result {
            Ok(due) => (due, None),
            Err(e @ (RunError::Full | RunError::Limited | RunError::Internal(_))) => {
                (row["due"].as_i64(), Some(e.to_string()))
            }
            Err(e) => (Some(0), Some(e.to_string())),
        };
        state.with_store(|s| s.advance_trigger(id, due, error))?;
    }
    Ok(())
}
pub fn opened(_state: &AppState, _date: &str) -> RunResult<()> {
    #[cfg(feature = "triggers")]
    fire(_state, "greeting", Some(_date))?;
    Ok(())
}
pub(super) fn start(state: &Arc<AppState>, host: &mut PluginHost) {
    let state = Arc::clone(state);
    let stop = host.shutdown.clone();
    host.tasks.push(tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {biased;_=stop.cancelled()=>break,_=tick.tick()=>{}}
            if !state
                .automation_ready
                .load(std::sync::atomic::Ordering::Acquire)
            {
                continue;
            }
            #[cfg(feature = "triggers")]
            if let Err(e) = fire(&state, "scheduler", None) {
                eprintln!("处理计划失败：{e}");
            }
            if let Err(e) = state.runs.drain_returns() {
                eprintln!("处理任务回传失败：{e}");
            }
        }
    }));
}
