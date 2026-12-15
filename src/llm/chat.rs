//! Chat Completions 与内部消息互转。工具调用始终交给公共 Agent Loop 校验和执行。
use super::{Message, ModelRequest};
use crate::conversation::assistant_text;
use serde_json::{Value, json};
use std::{collections::BTreeMap, error::Error, time::Duration};

fn messages(instructions: &str, input: &[Message]) -> Vec<Value> {
    let mut result = Vec::new();
    if !instructions.is_empty() {
        result.push(json!({"role": "system", "content": instructions}));
    }
    for item in input {
        match item["type"].as_str() {
            Some("function_call") => {
                if !result.last().is_some_and(|m| m["role"] == "assistant") {
                    result.push(json!({"role": "assistant", "content": null}));
                }
                let last = result.last_mut().unwrap();
                if last["tool_calls"].is_null() {
                    last["tool_calls"] = json!([]);
                }
                last["tool_calls"].as_array_mut().unwrap().push(json!({
                    "id": item["call_id"], "type": "function",
                    "function": {"name": item["name"], "arguments": item["arguments"]}
                }));
            }
            Some("function_call_output") => result.push(json!({
                "role": "tool", "tool_call_id": item["call_id"], "content": item["output"]
            })),
            _ if item["role"] == "user" => {
                result.push(json!({"role": "user", "content": item["content"]}))
            }
            _ => {
                if let Some(text) = assistant_text(item) {
                    result.push(json!({"role": "assistant", "content": text}));
                }
            }
        }
        if let Some(reasoning) = item["dogo_reasoning"].as_str()
            && let Some(last) = result.last_mut().filter(|m| m["role"] == "assistant")
        {
            last["reasoning_content"] = json!(reasoning);
        }
    }
    result
}

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct Reply {
    content: String,
    reasoning: String,
    calls: BTreeMap<u64, Call>,
}

impl Reply {
    fn append(&mut self, choice: &Value, stream: bool) -> Result<(), Box<dyn Error>> {
        if let Some(reason) = choice["finish_reason"].as_str()
            && !matches!(reason, "stop" | "tool_calls")
        {
            if reason == "length" {
                return Err(super::IncompleteReply::Truncated.into());
            }
            return Err(format!("模型响应未完成：{reason}").into());
        }
        let part = &choice[if stream { "delta" } else { "message" }];
        if let Some(reasoning) = part["reasoning_content"].as_str() {
            self.reasoning.push_str(reasoning);
        }
        if let Some(text) = part["content"].as_str() {
            self.content.push_str(text);
        }
        if !part["tool_calls"].is_null() {
            let calls = part["tool_calls"].as_array().ok_or("工具调用格式错误")?;
            for (i, call) in calls.iter().enumerate() {
                let index = if stream {
                    call["index"].as_u64().ok_or("工具调用缺少序号")?
                } else {
                    i as u64
                };
                let entry = self.calls.entry(index).or_default();
                entry.id.push_str(call["id"].as_str().unwrap_or(""));
                entry
                    .name
                    .push_str(call["function"]["name"].as_str().unwrap_or(""));
                entry
                    .arguments
                    .push_str(call["function"]["arguments"].as_str().unwrap_or(""));
            }
        }
        Ok(())
    }

    fn finish(self, reference: &str) -> Result<Vec<Message>, Box<dyn Error>> {
        let mut output = Vec::new();
        if !self.content.is_empty() {
            output.push(json!({"type":"message", "role":"assistant", "content":self.content}));
        }
        for call in self.calls.into_values() {
            if !serde_json::from_str::<Value>(&call.arguments)?.is_object() {
                return Err("工具参数必须是 JSON 对象".into());
            }
            output.push(json!({"type":"function_call", "call_id":call.id,
                "name":call.name, "arguments":call.arguments}));
        }
        if !self.reasoning.is_empty()
            && let Some(first) = output.first_mut()
        {
            first["dogo_reasoning"] = json!(self.reasoning);
            first["dogo_model"] = json!(reference);
        }
        Ok(output)
    }
}

impl ModelRequest<'_> {
    pub(super) async fn chat(
        &self,
        model: &str,
        gateway: Option<&crate::config::Gateway>,
        effort: &str,
        reference: &str,
        instructions: &str,
        input: &[Message],
        definitions: &Value,
        partial: Option<&std::sync::Mutex<String>>,
    ) -> Result<super::Completion, Box<dyn Error>> {
        let mut usage = Value::Null;
        let mut body = json!({"model":model, "messages":messages(instructions, input),
            "stream":true,"stream_options":{"include_usage":true}});
        if let Some(tools) = definitions.as_array().filter(|a| !a.is_empty()) {
            body["tools"] = Value::Array(tools.iter().map(|t| json!({
                "type":"function", "function":{"name":t["name"], "description":t["description"],
                    "parameters":t["parameters"]}
            })).collect());
        }
        if gateway.is_some() && !effort.is_empty() {
            if model.to_ascii_lowercase().starts_with("deepseek-") {
                body["thinking"] = json!({"type": if effort=="off" {"disabled"} else {"enabled"}});
            }
            if effort != "off" {
                body["reasoning_effort"] = json!(effort);
            }
        }
        let request = if let Some(gateway) = gateway {
            self.client
                .gateway_request(gateway)
                .timeout(Duration::from_secs(90))
        } else {
            body["chat_template_kwargs"] = json!({"enable_thinking":effort=="on"});
            let port = self.client.local_port;
            self.client
                .local_http
                .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
                .timeout(Duration::from_secs(300))
        };
        let mut response = request.json(&body).send().await?.error_for_status()?;
        let mut reply = Reply::default();
        let streaming = response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|s| s.starts_with("text/event-stream"));
        if !streaming {
            let data: Value = response.json().await?;
            if !data["error"].is_null() {
                return Err(data["error"]["message"]
                    .as_str()
                    .unwrap_or("模型请求失败")
                    .to_owned()
                    .into());
            }
            reply.append(&data["choices"][0], false)?;
            return Ok(super::Completion::new(
                reply.finish(reference)?,
                &data["usage"],
            ));
        }
        let mut buffer = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            buffer.extend_from_slice(&chunk);
            let mut offset = 0;
            while let Some(n) = buffer[offset..].iter().position(|&b| b == b'\n') {
                let line = std::str::from_utf8(&buffer[offset..offset + n])?;
                offset += n + 1;
                let Some(payload) = line.strip_prefix("data:").map(str::trim) else {
                    continue;
                };
                if payload == "[DONE]" {
                    return Ok(super::Completion::new(reply.finish(reference)?, &usage));
                }
                let event: Value = serde_json::from_str(payload)?;
                if !event["error"].is_null() || !event["choices"].is_array() {
                    return Err("模型流式响应异常".into());
                }
                if !event["usage"].is_null() {
                    usage = event["usage"].clone()
                }
                if event["choices"].as_array().is_some_and(Vec::is_empty) {
                    continue;
                }
                let before = reply.content.len();
                reply.append(&event["choices"][0], true)?;
                if let Some(text) = partial
                    && reply.content.len() > before
                {
                    text.lock().unwrap().push_str(&reply.content[before..]);
                }
            }
            buffer.drain(..offset);
        }
        Err("模型连接中断，未收到完整结束标记".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assemble_calls_and_replay() {
        let mut reply = Reply::default();
        reply
            .append(
                &json!({"delta":{"content":"检查","tool_calls":[
                    {"index":1,"id":"b","function":{"name":"echo","arguments":"{"}},
                    {"index":0,"id":"a","function":{"name":"read_file","arguments":"{}"}}
                ]}}),
                true,
            )
            .unwrap();
        reply
            .append(
                &json!({"delta":{"tool_calls":[{"index":1,"function":{"arguments":"}"}}]},
            "finish_reason":"tool_calls"}),
                true,
            )
            .unwrap();
        let mut input = reply.finish("test").unwrap();
        input.push(json!({"type":"function_call_output","call_id":"a","output":"ok"}));
        let history = messages("指令", &input);
        assert_eq!(history.len(), 3);
        assert_eq!(history[1]["content"], "检查");
        assert_eq!(history[1]["tool_calls"][0]["id"], "a");
        assert_eq!(history[1]["tool_calls"][1]["function"]["arguments"], "{}");
        assert_eq!(history[2]["tool_call_id"], "a");
        assert!(
            Reply::default()
                .append(&json!({"finish_reason":"length"}), false)
                .is_err()
        );
    }
}
