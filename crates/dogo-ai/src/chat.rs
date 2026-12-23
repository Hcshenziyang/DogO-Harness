//! Chat Completions 与内部消息互转。工具调用始终交给公共 Agent Loop 校验和执行。
use crate::{Completion, Message, ModelInput, assistant_text};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn messages(reference: &str, instructions: &str, input: &[Message]) -> Vec<Value> {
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
                let mut content = item["content"].clone();
                if let Some(parts) = content.as_array_mut() {
                    for part in parts {
                        match part["type"].as_str() {
                            Some("input_image") => {
                                let url = part["image_url"].take();
                                *part = json!({"type":"image_url","image_url":{"url":url}});
                            }
                            Some("input_text") => part["type"] = "text".into(),
                            _ => {}
                        }
                    }
                }
                result.push(json!({"role": "user", "content": content}))
            }
            _ => {
                if let Some(text) = assistant_text(item) {
                    result.push(json!({"role": "assistant", "content": text}));
                }
            }
        }
        // 独立调用和故障回退都可能绕过宿主的历史裁剪。仅向原模型回放推理。
        if item["dogo_model"].as_str() == Some(reference)
            && let Some(reasoning) = item["dogo_reasoning"].as_str()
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
    fn append(&mut self, choice: &Value, stream: bool) -> Result<(), crate::Error> {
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

    fn finish(self, reference: &str) -> Vec<Message> {
        let mut output = Vec::new();
        if !self.content.is_empty() {
            output.push(json!({"type":"message", "role":"assistant", "content":self.content}));
        }
        for call in self.calls.into_values() {
            // 参数原样交给执行器逐项校验，保留同批其他调用和本次推理用量。
            output.push(json!({"type":"function_call", "call_id":call.id,
                "name":call.name, "arguments":call.arguments}));
        }
        if !self.reasoning.is_empty()
            && let Some(first) = output.first_mut()
        {
            first["dogo_reasoning"] = json!(self.reasoning);
            first["dogo_model"] = json!(reference);
        }
        output
    }
}

// oMLX 可能在返回响应头后才重算前缀。心跳和空角色帧不能重置等待时间。
struct LocalDeadline {
    until: tokio::time::Instant,
    started: bool,
}

impl LocalDeadline {
    fn new() -> Self {
        Self {
            until: tokio::time::Instant::now() + std::time::Duration::from_secs(1800),
            started: false,
        }
    }

    fn progress(&mut self) {
        self.started = true;
        self.until = tokio::time::Instant::now() + std::time::Duration::from_secs(180);
    }

    async fn wait<T>(
        &self,
        op: impl std::future::Future<Output = reqwest::Result<T>>,
    ) -> crate::Result<T> {
        match tokio::time::timeout_at(self.until, op).await {
            Err(_) if self.started => Err("oMLX 输出中断：连续 180 秒未收到新的模型内容，请检查本地服务。".into()),
            Err(_) => Err("oMLX 首次响应超时（30 分钟），可能正在排队或重算长上下文。请检查本地服务或缩短历史。".into()),
            Ok(Err(e)) if e.is_connect() => Err(e.into()),
            Ok(Err(e)) => {
                let cause = std::error::Error::source(&e).map(|v|format!("（{v}）")).unwrap_or_default();
                Err(format!("oMLX 响应读取失败：{e}{cause}").into())
            }
            Ok(Ok(v)) => Ok(v),
        }
    }
}

pub(crate) async fn infer(
    request: reqwest::RequestBuilder,
    model: &str,
    local: bool,
    prompt: &ModelInput<'_>,
) -> crate::Result<Completion> {
    let reference = prompt.model;
    let effort = prompt.effort;
    let partial = prompt.partial;
    let definitions = &prompt.tools;
    let mut usage = Value::Null;
    let mut body = json!({"model":model, "messages":messages(reference, &prompt.instructions, &prompt.input),
            "stream":true,"stream_options":{"include_usage":true}});
    if !definitions.is_empty() {
        body["tools"] = Value::Array(definitions.iter().map(|t| json!({
                "type":"function", "function":{"name":t["name"], "description":t["description"],
                    "parameters":t["parameters"]}
            })).collect());
    }
    if !local && !effort.is_empty() {
        if model.to_ascii_lowercase().starts_with("deepseek-") {
            body["thinking"] = json!({"type": if effort=="off" {"disabled"} else {"enabled"}});
        }
        if effort != "off" {
            body["reasoning_effort"] = json!(effort);
        }
    }
    if local {
        body["chat_template_kwargs"] = json!({"enable_thinking":effort=="on"});
    }
    let mut deadline = local.then(LocalDeadline::new);
    let send = request.json(&body).send();
    let mut response = match &deadline {
        Some(timer) => timer.wait(send).await?,
        None => send.await?,
    }
    .error_for_status()?;
    let mut reply = Reply::default();
    let streaming = response
        .headers()
        .get("content-type")
        .and_then(|h| h.to_str().ok())
        .is_some_and(|s| s.starts_with("text/event-stream"));
    if !streaming {
        let data: Value = match &deadline {
            Some(timer) => timer.wait(response.json()).await?,
            None => response.json().await?,
        };
        if !data["error"].is_null() {
            return Err(data["error"]["message"]
                .as_str()
                .unwrap_or("模型请求失败")
                .to_owned()
                .into());
        }
        reply.append(&data["choices"][0], false)?;
        return Ok(Completion::new(reply.finish(reference), &data["usage"]));
    }
    let mut buffer = Vec::new();
    while let Some(chunk) = match &deadline {
        Some(timer) => timer.wait(response.chunk()).await?,
        None => response.chunk().await?,
    } {
        buffer.extend_from_slice(&chunk);
        let mut offset = 0;
        while let Some(n) = buffer[offset..].iter().position(|&b| b == b'\n') {
            let line = std::str::from_utf8(&buffer[offset..offset + n])?;
            offset += n + 1;
            let Some(payload) = line.strip_prefix("data:").map(str::trim) else {
                continue;
            };
            if payload == "[DONE]" {
                return Ok(Completion::new(reply.finish(reference), &usage));
            }
            let event: Value = serde_json::from_str(payload)?;
            if local
                && let Some(reason) = event["error"]["message"]
                    .as_str()
                    .or_else(|| event["error"].as_str())
            {
                return Err(format!("oMLX 推理失败：{reason}").into());
            }
            if !event["error"].is_null() || !event["choices"].is_array() {
                return Err("模型流式响应异常".into());
            }
            if !event["usage"].is_null() {
                usage = event["usage"].clone()
            }
            if event["choices"].as_array().is_some_and(Vec::is_empty) {
                continue;
            }
            let choice = &event["choices"][0];
            if let Some(timer) = &mut deadline {
                let delta = &choice["delta"];
                if ["content", "reasoning_content", "reasoning"]
                    .iter()
                    .any(|key| delta[*key].as_str().is_some_and(|s| !s.is_empty()))
                    || delta["tool_calls"]
                        .as_array()
                        .is_some_and(|calls| !calls.is_empty())
                {
                    timer.progress();
                }
            }
            let before = reply.content.len();
            reply.append(&event["choices"][0], true)?;
            if let Some(text) = partial
                && reply.content.len() > before
            {
                text.push(&reply.content[before..]);
            }
        }
        buffer.drain(..offset);
    }
    Err("模型连接中断，未收到完整结束标记".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn local_timeouts_distinguish_prefill_and_idle() {
        use std::time::Duration;
        let mut timer = LocalDeadline::new();
        let delay = |secs| async move {
            tokio::time::sleep(Duration::from_secs(secs)).await;
            Ok::<_, reqwest::Error>(())
        };
        timer.wait(delay(600)).await.unwrap();
        let error = timer.wait(delay(1201)).await.unwrap_err();
        assert!(error.to_string().contains("首次响应"));
        for _ in 0..12 {
            timer.progress();
            timer.wait(delay(170)).await.unwrap();
        }
        let error = timer.wait(delay(11)).await.unwrap_err();
        assert!(error.to_string().contains("输出中断"));
    }

    #[test]
    fn native_image_parts_match_each_protocol() {
        let url = "data:image/png;base64,AAAA";
        let content = crate::user_content("read", vec![url.into()]);
        let input = [json!({"role":"user","content":content})];
        assert_eq!(
            crate::responses::input(&input)[0]["content"][1]["image_url"],
            url
        );
        let chat = messages("test", "", &input);
        assert_eq!(
            chat[0]["content"],
            json!([
                {"type":"text","text":"read"},
                {"type":"image_url","image_url":{"url":url}}
            ])
        );
        assert_eq!(input[0]["content"][1]["type"], "input_image");
    }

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
        let mut input = reply.finish("test");
        input.push(json!({"type":"function_call_output","call_id":"a","output":"ok"}));
        let history = messages("test", "指令", &input);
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
