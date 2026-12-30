//! 当前 Run 的补充指令。队列负责定位回合，主助手只在完整的工具批次之间取消息。
use super::{Receipt, RunError, RunResult, RunService, submit::validate_key};
use crate::events::{RunActor, RunEventKind};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SteerInput {
    message: String,
    #[serde(default)]
    images: Vec<String>,
    request_id: Option<String>,
}

impl SteerInput {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            images: vec![],
            request_id: None,
        }
    }

    pub fn request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into());
        self
    }
}

impl RunService {
    /// 会话内讨论独立于显式引导。投递目标永远是用户发言时的运行，不回退到排队。
    pub fn discuss(&self, chat: i64, run: i64, input: SteerInput) -> RunResult<Receipt> {
        let message = input.message.trim();
        if !self.managed()
            || !input.images.is_empty()
            || message.is_empty()
            || message.len() > 16 * 1024
        {
            return Err(RunError::invalid(
                "运行中讨论仅接受桌面端 16 KiB 以内的非空文本",
            ));
        }
        let key = input.request_id.as_deref();
        if let Some(key) = key {
            validate_key(key)?;
        }
        self.with_queues(|q| {
            if let Some(key) = key {
                if self.store.steering_request(chat, run, key)?.is_some() {
                    return Err(RunError::conflict("请求 ID 已用于直接引导"));
                }
                if let Some(old) = self.store.discussion_request(chat, run, key)? {
                    if old != message {
                        return Err(RunError::conflict("请求 ID 已用于其他讨论"));
                    }
                    return Ok(Receipt {
                        run_id: run,
                        duplicate: true,
                    });
                }
            }
            let work = q
                .running(chat, run)
                .ok_or_else(|| RunError::conflict("原任务已结束或未启动，讨论未发送"))?;
            if !work
                .steering
                .discuss(|| self.store.enqueue_discussion(run, key, message))?
            {
                return Err(RunError::conflict(
                    "本轮无法接收讨论或已达容量上限，消息未发送",
                ));
            }
            work.observation.publish(
                Some(RunActor::new(work.agent_id)),
                RunEventKind::StateChanged,
            );
            Ok(Receipt {
                run_id: run,
                duplicate: false,
            })
        })
    }

    /// 只接受当前队首。晚到的请求返回冲突，绝不降级成下一轮消息。
    pub fn steer(&self, chat: i64, run: i64, input: SteerInput) -> RunResult<Receipt> {
        if !input.images.is_empty() && !self.managed() {
            return Err(RunError::invalid("图片引导仅开放给管理端"));
        }
        let images = super::images::decode(input.images)?;
        let ids: Vec<_> = images.iter().map(|i| i.digest.clone()).collect();
        let message = if input.message.trim().is_empty() && !ids.is_empty() {
            "请查看所附图片。"
        } else {
            input.message.trim()
        };
        if message.len() > 64 * 1024 {
            return Err(RunError::invalid("补充指令过长"));
        }
        if message.is_empty() {
            return Err(RunError::invalid("请输入补充指令"));
        }
        let key = input.request_id.as_deref();
        if let Some(key) = key {
            validate_key(key)?;
        }
        self.with_queues(|q| {
            if let Some(key) = key
                && self.store.discussion_request(chat, run, key)?.is_some()
            {
                return Err(RunError::conflict("请求 ID 已用于运行中讨论"));
            }
            if let Some(key) = key
                && let Some(old) = self.store.steering_request(chat, run, key)?
            {
                if old.0 != message || old.1 != serde_json::json!(ids) {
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
            if !ids.is_empty()
                && work
                    .steering
                    .model()
                    .or_else(|| work.running_model.get().cloned())
                    .and_then(|m| self.image_mode(&m))
                    .is_none()
            {
                return Err(RunError::conflict("执行中的模型无法接收图片，请排队发送"));
            }
            let accepted = work.steering.append(message, ids, |ordinal| {
                self.store
                    .append_steering(run, ordinal, key, message, &images)
            })?;
            if !accepted {
                return Err(RunError::conflict("该回合即将结束或暂停，补充指令未发送"));
            }
            work.observation.publish(
                Some(RunActor::new(work.agent_id)),
                RunEventKind::StateChanged,
            );
            Ok(Receipt {
                run_id: run,
                duplicate: false,
            })
        })
    }
}
