//! 本地 Rust 调用方提交、等待和控制一次运行的稳定入口。
use super::{
    RunError, RunResult, RunService,
    steering::SteerInput,
    submit::{Receipt, Resume},
};
use crate::events::{RunEvents, RunFailure, RunObservation, RunStatus};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

/// 本轮临时模型选择。空思考档位表示使用模型默认值。
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunInference {
    pub(crate) model: String,
    #[serde(default)]
    pub(crate) effort: String,
}

impl RunInference {
    // 两个外部 CLI 都只能直答，互换不涉及调度身份。
    pub(super) fn overrides_controller(&self, configured: &str) -> bool {
        use crate::model::ModelRef;
        self.model != configured
            && !(ModelRef::parse(configured).external_process()
                && ModelRef::parse(&self.model).external_process())
    }

    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            effort: String::new(),
        }
    }

    pub fn effort(mut self, effort: impl Into<String>) -> Self {
        self.effort = effort.into();
        self
    }
}

/// 提交一次新运行所需的全部业务输入。传输层仍可按原 JSON 结构反序列化。
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunRequest {
    /// 仅显式继续时携带两个标识。上轮 ID 用于拒绝过期窗口中的继续操作。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) task_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) previous_run: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) acceptance: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) correction: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) permission_mode: Option<crate::tools::PermissionMode>,
    /// 客户端重发同一次请求时应沿用这个 ID，便于识别重复提交。
    pub(crate) request_id: Option<String>,
    pub(crate) inference: Option<RunInference>,
    pub(crate) workspace_id: Option<i64>,
    /// 仅允许指定的本轮模型读取其他执行范围内的历史图片。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) share_images_with: Option<String>,
    /// 提交时传 PNG/JPEG 的 Base64。入队前统一转换成会话内图片引用。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) images: Vec<String>,
    pub(crate) message: String,
}

impl RunRequest {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            task_id: None,
            previous_run: None,
            acceptance: None,
            correction: false,
            request_id: None,
            permission_mode: None,
            inference: None,
            workspace_id: None,
            share_images_with: None,
            images: Vec::new(),
            message: message.into(),
        }
    }

    pub fn continue_task(mut self, task: i64, previous: i64, correction: bool) -> Self {
        self.task_id = Some(task);
        self.previous_run = Some(previous);
        self.correction = correction;
        self
    }

    pub fn acceptance(mut self, text: impl Into<String>) -> Self {
        self.acceptance = Some(text.into());
        self
    }

    pub fn images(mut self, encoded: Vec<String>) -> Self {
        self.images = encoded;
        self
    }

    pub fn share_images_with(mut self, model: impl Into<String>) -> Self {
        self.share_images_with = Some(model.into());
        self
    }

    pub fn request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into());
        self
    }

    pub fn inference(mut self, inference: RunInference) -> Self {
        self.inference = Some(inference);
        self
    }

    pub fn workspace_id(mut self, workspace_id: i64) -> Self {
        self.workspace_id = Some(workspace_id);
        self
    }
}

impl From<RunFailure> for RunError {
    fn from(failure: RunFailure) -> Self {
        match failure {
            RunFailure::Invalid(message) => Self::Invalid(message),
            RunFailure::Conflict(message) => Self::Conflict(message),
            RunFailure::Missing(message) => Self::Missing(message),
            RunFailure::Full => Self::Full,
            RunFailure::Limited => Self::Limited,
            RunFailure::Paused => Self::Paused,
            RunFailure::Execution(message) => Self::Execution(message),
            RunFailure::Internal(message) => Self::Internal(message),
        }
    }
}

impl From<RunError> for RunFailure {
    fn from(error: RunError) -> Self {
        match error {
            RunError::Invalid(message) => Self::Invalid(message),
            RunError::Conflict(message) => Self::Conflict(message),
            RunError::Missing(message) => Self::Missing(message),
            RunError::Full => Self::Full,
            RunError::Limited => Self::Limited,
            RunError::Paused => Self::Paused,
            RunError::Execution(message) => Self::Execution(message),
            RunError::Internal(message) => Self::Internal(message),
        }
    }
}

/// 一次已受理运行的句柄。克隆句柄只会增加等待者，不会重复提交任务。
#[derive(Clone)]
pub struct RunHandle {
    inner: Arc<HandleInner>,
}

struct HandleInner {
    service: Arc<RunService>,
    conversation_id: i64,
    run_id: i64,
    observation: Arc<RunObservation>,
    duplicate: bool,
}

impl Drop for HandleInner {
    fn drop(&mut self) {
        self.observation.release();
    }
}

impl RunHandle {
    pub(crate) fn new(
        service: Arc<RunService>,
        conversation_id: i64,
        run_id: i64,
        observation: Arc<RunObservation>,
        duplicate: bool,
    ) -> Self {
        observation.retain();
        Self {
            inner: Arc::new(HandleInner {
                service,
                conversation_id,
                run_id,
                observation,
                duplicate,
            }),
        }
    }

    pub fn id(&self) -> i64 {
        self.inner.run_id
    }

    pub fn conversation_id(&self) -> i64 {
        self.inner.conversation_id
    }

    pub fn is_duplicate(&self) -> bool {
        self.inner.duplicate
    }

    pub fn status(&self) -> RunStatus {
        self.inner.observation.status()
    }

    /// 兼容需要回执的传输层，字段与原有 Receipt 完全一致。
    pub fn receipt(&self) -> Receipt {
        Receipt::new(self.inner.run_id, self.inner.duplicate)
    }

    /// 等待数据库保存完成后的会话快照。丢弃等待 future 不会取消运行。
    pub async fn wait(&self) -> RunResult<Value> {
        let mut state = self.inner.observation.state_receiver();
        let state = state
            .wait_for(|state| state.completion.is_some())
            .await
            .map_err(|_| RunError::Internal("运行观察通道已关闭".into()))?;
        match state.completion.clone() {
            Some(Ok(value)) => Ok(value),
            Some(Err(failure)) => Err(failure.into()),
            None => Err(RunError::Internal("运行没有完成结果".into())),
        }
    }

    pub fn cancel(&self) -> RunResult<()> {
        self.inner
            .service
            .cancel(self.inner.conversation_id, self.inner.run_id)
    }

    pub fn pause(&self) -> RunResult<()> {
        self.inner
            .service
            .pause(self.inner.conversation_id, self.inner.run_id)
    }

    pub fn discuss(&self, input: SteerInput) -> RunResult<Receipt> {
        self.inner
            .service
            .discuss(self.inner.conversation_id, self.inner.run_id, input)
    }

    pub fn steer(&self, input: SteerInput) -> RunResult<Receipt> {
        self.inner
            .service
            .steer(self.inner.conversation_id, self.inner.run_id, input)
    }

    pub fn decide(&self, command: u64, allow: bool, scope: &str) -> RunResult<()> {
        self.inner.service.decide(
            self.inner.conversation_id,
            self.inner.run_id,
            command,
            allow,
            scope,
        )
    }

    /// 恢复同一 Run，并返回新的观察周期。旧句柄仍保持原来的终态。
    pub fn resume(&self, options: Resume) -> RunResult<Self> {
        self.inner
            .service
            .resume_run(self.inner.conversation_id, self.inner.run_id, options)
    }

    pub fn subscribe(&self) -> RunEvents {
        self.inner.observation.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_builders_do_not_select_an_identity() {
        let request = RunRequest::new("检查报告")
            .request_id("req-1")
            .workspace_id(5)
            .inference(RunInference::new("model").effort("high"));
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "request_id":"req-1",
                "inference":{"model":"model","effort":"high"},
                "workspace_id":5,
                "message":"检查报告"
            })
        );
        let mut legacy = value.clone();
        legacy["workflow"] = serde_json::json!(true);
        assert!(serde_json::from_value::<RunRequest>(legacy).is_err());
        let decoded: RunRequest = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.message, "检查报告");
    }
}
