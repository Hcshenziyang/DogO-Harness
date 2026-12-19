//! 当前 Run 的补充指令。队列负责定位回合，主助手只在完整的工具批次之间取消息。
use super::{Receipt, RunError, RunResult, RunService, submit::validate_key};
use crate::events::{RunActor, RunEventKind};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SteerInput {
    message: String,
    request_id: Option<String>,
}

impl SteerInput {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            request_id: None,
        }
    }

    pub fn request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into());
        self
    }
}

impl RunService {
    /// 只接受当前队首。晚到的请求返回冲突，绝不降级成下一轮消息。
    pub fn steer(&self, chat: i64, run: i64, input: SteerInput) -> RunResult<Receipt> {
        let message = input.message.trim();
        if message.is_empty() {
            return Err(RunError::invalid("请输入补充指令"));
        }
        let key = input.request_id.as_deref();
        if let Some(key) = key {
            validate_key(key)?;
        }
        self.with_queues(|q| {
            if let Some(key) = key
                && let Some(old) = self.store.steering_request(chat, run, key)?
            {
                if old != message {
                    return Err(RunError::conflict("请求 ID 已用于其他内容"));
                }
                return Ok(Receipt {
                    run_id: run,
                    duplicate: true,
                });
            }
            let work = q
                .running(chat, run)
                .ok_or_else(|| RunError::conflict("该回合已结束或尚未开始，补充指令未发送"))?;
            if !work.steering.append(message, |ordinal| {
                self.store.append_steering(run, ordinal, key, message)
            })? {
                return Err(RunError::conflict("该回合即将结束或暂停，补充指令未发送"));
            }
            work.observation.publish(
                Some(RunActor::new(work.agent_id, false, None)),
                RunEventKind::StateChanged,
            );
            Ok(Receipt {
                run_id: run,
                duplicate: false,
            })
        })
    }
}
