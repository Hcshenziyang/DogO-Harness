use crate::{Result, ToolOutput};
use dogo_ai::{Message, ToolCall};
use serde_json::json;
use std::collections::HashMap;

/// 模型可见的原始历史。宿主可从已经过滤并验证的检查点恢复。
#[derive(Default, Debug)]
pub struct MessageHistory {
    messages: Vec<Message>,
}

impl From<Vec<Message>> for MessageHistory {
    fn from(messages: Vec<Message>) -> Self {
        Self { messages }
    }
}

impl MessageHistory {
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }
    /// 追加开启本回合的用户消息。
    pub fn add_user(&mut self, text: &str) {
        self.messages
            .push(json!({ "type": "message", "role": "user", "content": text }));
    }

    /// 追加宿主已核对的恢复记录或已完成的回复。新工具请求由运行循环统一校验和提交。
    pub fn add_output(&mut self, output: Vec<Message>) {
        self.messages.extend(output);
    }

    /// 仅在本批工具请求全部返回后提交，等待工具期间允许宿主将请求写入恢复点。
    pub(crate) fn pending(&mut self, output: Vec<Message>) -> Pending<'_> {
        let start = self.messages.len();
        self.add_output(output);
        Pending {
            history: self,
            start,
        }
    }
}

/// 中途拒绝、取消 Future 或发生错误时撤回内存中未配对的请求。
/// 宿主已记账的外部副作用不能通过修改消息历史撤销。
pub(crate) struct Pending<'a> {
    pub history: &'a mut MessageHistory,
    start: usize,
}

impl Pending<'_> {
    pub fn commit(mut self, calls: &[ToolCall], results: Vec<ToolOutput>) -> Result<()> {
        let mut outputs = HashMap::with_capacity(results.len());
        for result in results {
            if outputs.insert(result.call_id, result.output).is_some() {
                return Err("工具返回了重复的调用 ID".into());
            }
        }
        if outputs.len() != calls.len() {
            return Err("工具结果数量与请求不匹配".into());
        }
        for call in calls {
            let output = outputs
                .remove(&call.call_id)
                .ok_or("工具结果与调用 ID 不匹配")?;
            self.history.messages.push(
                json!({"type":"function_call_output","call_id":call.call_id,"output":output}),
            );
        }
        self.start = self.history.messages.len();
        Ok(())
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.history.messages.truncate(self.start);
    }
}
