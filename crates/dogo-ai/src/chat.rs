//! Chat Completions 与内部消息互转。工具调用始终交给公共 Agent Loop 校验和执行。
use crate::http::{Exchange, Protocol};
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
                                *part = json!({"type":"image_url","image_url":{}});
                                part["image_url"]["url"] = url;
                            }
                            Some("input_text") => part["type"] = "text".into(),
                            _ => {}
                        }
                    }
                }
                let mut user = json!({"role":"user"});
                user["content"] = content;
                result.push(user);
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
    omitted_output: bool,
}

impl Reply {
    fn append(&mut self, choices: &Value, stream: bool) -> Result<(), crate::Error> {
        let choice = &choices[0];
        if let Some(reason) = choice["finish_reason"].as_str()
            && !matches!(reason, "stop" | "tool_calls")
        {
            if reason == "length" {
                return Err(super::IncompleteReply::Truncated.into());
            }
            return Err(format!("模型响应未完成：{reason}").into());
        }
        let part = &choice[if stream { "delta" } else { "message" }];
        // 普通对话继续沿用首条候选。严格读取时不能把忽略的内容当成从未出现过。
        self.omitted_output |= choices.as_array().is_none_or(|items| items.len() != 1)
            || (!choice["index"].is_null() && choice["index"] != 0)
            || (!part["role"].is_null() && part["role"] != "assistant")
            || !part["refusal"].is_null()
            || !part["audio"].is_null()
            || !part["function_call"].is_null()
            || (!part["content"].is_null() && !part["content"].is_string());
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

    fn finish(self, reference: &str, usage: &Value) -> Completion {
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
        let mut reply = Completion::new(output, usage);
        reply.omitted_output = self.omitted_output;
        reply
    }
}

pub(crate) async fn infer(
    request: reqwest::RequestBuilder,
    model: &str,
    local: bool,
    prompt: &ModelInput<'_>,
    trace: &mut Exchange,
) -> crate::Result<Completion> {
    let reference = prompt.model;
    let effort = prompt.effort;
    let partial = prompt.partial;
    let definitions = &prompt.tools;
    let mut usage = Value::Null;
    let mut body = json!({"model":model,"stream":true,"stream_options":{"include_usage":true}});
    body["messages"] = Value::Array(messages(reference, &prompt.instructions, &prompt.input));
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
    let protocol = if local {
        Protocol::Omlx
    } else {
        Protocol::ChatCompletions
    };
    let request = request.json(&body);
    drop(body);
    let mut response = trace.open(protocol, request).await?;
    let mut reply = Reply::default();
    if !trace.streaming {
        let data: Value = trace.wait(response.json()).await?;
        if !data["error"].is_null() {
            crate::check_context_error(&data["error"])?;
            return Err(data["error"]["message"]
                .as_str()
                .unwrap_or("模型请求失败")
                .to_owned()
                .into());
        }
        reply.append(&data["choices"], false)?;
        return Ok(reply.finish(reference, &data["usage"]));
    }
    let mut decoder = crate::http::sse::Decoder::default();
    while let Some(chunk) = trace.wait(response.chunk()).await? {
        trace.received(chunk.len());
        let mut bytes = chunk.as_ref();
        while let Some(data) = decoder.next(&mut bytes) {
            if data.trim_ascii() == b"[DONE]" {
                return Ok(reply.finish(reference, &usage));
            }
            let event: Value = serde_json::from_slice(data)?;
            if !event["error"].is_null() {
                crate::check_context_error(&event["error"])?;
            }
            if event["type"] == "error" {
                crate::check_context_error(&event)?;
            }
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
            let delta = &choice["delta"];
            if ["content", "reasoning_content", "reasoning"]
                .iter()
                .any(|key| delta[*key].as_str().is_some_and(|s| !s.is_empty()))
                || delta["tool_calls"].as_array().is_some_and(|calls| {
                    calls.iter().any(|call| {
                        [
                            &call["id"],
                            &call["function"]["name"],
                            &call["function"]["arguments"],
                        ]
                        .iter()
                        .any(|part| part.as_str().is_some_and(|s| !s.is_empty()))
                    })
                })
            {
                trace.progress();
            }
            let before = reply.content.len();
            reply.append(&event["choices"], true)?;
            if let Some(text) = partial
                && reply.content.len() > before
            {
                text.push(&reply.content[before..]);
            }
        }
    }
    Err("模型连接中断，未收到完整结束标记".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn local_timeouts_distinguish_prefill_and_idle() {
        use std::time::Duration;
        let mut timer = Exchange::default();
        timer.start(Protocol::Omlx);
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

    #[tokio::test]
    async fn remote_rejection_is_redacted_and_never_retried_by_the_protocol() {
        use axum::{Router, routing::post};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/stream", post(|| async {
                ([("Content-Type", "Text/Event-Stream; charset=utf-8")], concat!(
                    "\u{feff}data: {\"choices\":\rdata: [{\"delta\":{\"content\":\"started\"}}]}\r\r",
                    "data: {\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"SECRET\"}}\n\n",
                ))
            }))
            .route("/json", post(|| async {
                axum::Json(json!({"error":{"code":"context_length_exceeded","message":"SECRET"}}))
            }))
            .route("/bad-request", post(|| async {
                (axum::http::StatusCode::BAD_REQUEST,
                    axum::Json(json!({"error":{"code":"context_length_exceeded","message":"SECRET"}})))
            }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for path in ["stream", "json", "bad-request"] {
            let partial = std::sync::Mutex::new(String::new());
            let request = client.post(format!("http://{addr}/{path}"));
            let prompt = ModelInput {
                partial: Some(&partial),
                ..Default::default()
            };
            let error = infer(request, "remote", false, &prompt, &mut Exchange::default())
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "context_length_exceeded");
            assert_eq!(
                partial.into_inner().unwrap(),
                if path == "stream" { "started" } else { "" }
            );
        }
        server.abort();
    }

    #[test]
    fn native_image_parts_match_each_protocol() {
        let url = "data:image/png;base64,AAAA";
        let content = crate::user_content("read", vec![url.into()]);
        let input = [json!({"role":"user","content":content})];
        assert_eq!(
            serde_json::to_value(crate::http::ResponsesRequest {
                options: json!({}),
                input: &input
            })
            .unwrap()["input"][0]["content"][1]["image_url"],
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
    fn strict_text_remembers_omitted_chat_output_without_changing_replay_or_usage() {
        let usage = json!({"total_tokens":11});
        let expected = vec![json!({"type":"message","role":"assistant","content":"{}"})];
        for stream in [false, true] {
            let key = if stream { "delta" } else { "message" };
            let mut first = json!({"index":0});
            first[key] = json!({"role":"assistant","content":"{}","refusal":null});
            let mut valid = Reply::default();
            valid.append(&json!([first]), stream).unwrap();
            let valid = valid.finish("test", &usage);
            assert_eq!(valid.single_text().as_deref(), Some("{}"));
            for extra in [
                json!({"refusal":"declined"}),
                json!({"audio":{"id":"audio"}}),
                json!({"function_call":{"name":"test"}}),
                Value::Null,
            ] {
                let mut mixed = Reply::default();
                let mut choices = json!([first]);
                if extra.is_null() {
                    choices.as_array_mut().unwrap().push(first.clone());
                } else {
                    choices[0][key]
                        .as_object_mut()
                        .unwrap()
                        .extend(extra.as_object().unwrap().clone());
                }
                mixed.append(&choices, stream).unwrap();
                let reply = mixed.finish("test", &usage);
                assert!(reply.single_text().is_none());
                assert_eq!(reply.items, expected);
                assert_eq!(reply.usage, usage);
                assert_eq!(reply.meter(0, None), valid.meter(0, None));
            }
        }
        // 其他候选或拒答也可能单独出现在早期增量里。
        for delta in [
            json!({"index":1,"delta":{}}),
            json!({"index":0,"delta":{"refusal":"declined"}}),
            json!({"index":0,"delta":{"content":[{"type":"image"}]}}),
        ] {
            let mut reply = Reply::default();
            reply.append(&json!([delta]), true).unwrap();
            reply
                .append(&json!([{"index":0,"delta":{"content":"{}"}}]), true)
                .unwrap();
            let reply = reply.finish("test", &usage);
            assert!(reply.single_text().is_none());
            assert_eq!(reply.items, expected);
        }
    }

    #[test]
    fn assemble_calls_and_replay() {
        let mut reply = Reply::default();
        reply
            .append(
                &json!([{"delta":{"content":"检查","tool_calls":[
                    {"index":1,"id":"b","function":{"name":"echo","arguments":"{"}},
                    {"index":0,"id":"a","function":{"name":"read_file","arguments":"{}"}}
                ]}}]),
                true,
            )
            .unwrap();
        reply
            .append(
                &json!([{"delta":{"tool_calls":[{"index":1,"function":{"arguments":"}"}}]},
            "finish_reason":"tool_calls"}]),
                true,
            )
            .unwrap();
        let mut input = reply.finish("test", &Value::Null).items;
        input.push(json!({"type":"function_call_output","call_id":"a","output":"ok"}));
        let history = messages("test", "指令", &input);
        assert_eq!(history.len(), 3);
        assert_eq!(history[1]["content"], "检查");
        assert_eq!(history[1]["tool_calls"][0]["id"], "a");
        assert_eq!(history[1]["tool_calls"][1]["function"]["arguments"], "{}");
        assert_eq!(history[2]["tool_call_id"], "a");
        assert!(
            Reply::default()
                .append(&json!([{"finish_reason":"length"}]), false)
                .is_err()
        );
    }
}
