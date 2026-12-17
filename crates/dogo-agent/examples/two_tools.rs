//! 离线示例。模型按固定顺序发出请求，单价与总价都取自真实工具结果。
//! 同一个 Agent 可以改用实现了 Model 的 HTTP 或本机推理适配器。
use dogo_agent::{Agent, MessageHistory, Tool, ToolError};
use dogo_ai::{Completion, Model, ModelInput, Result};
use serde::Deserialize;
use serde_json::{Value, json};

struct QuoteModel;

impl Model for QuoteModel {
    async fn complete(&self, input: ModelInput<'_>) -> Result<Completion> {
        let last = input.input.last().ok_or("没有输入")?;
        let result = || -> Result<u32> {
            Ok(last["output"].as_str().ok_or("工具没有返回数值")?.parse()?)
        };
        let reply = match last["call_id"].as_str() {
            None => json!({"type":"function_call", "call_id":"price", "name":"unit_price",
                "arguments":json!({"sku":"notebook"}).to_string()}),
            Some("price") => json!({"type":"function_call", "call_id":"total", "name":"subtotal",
                "arguments":json!({"price":result()?, "quantity":3}).to_string()}),
            Some("total") => json!({"type":"message","role":"assistant",
                "content":format!("3 本笔记本共 {} 元。",result()?)}),
            _ => return Err("收到未知的工具结果".into()),
        };
        Ok(Completion::new(vec![reply], &Value::Null))
    }
}

#[derive(Deserialize)]
struct Item {
    sku: String,
}

#[derive(Deserialize)]
struct Order {
    price: u32,
    quantity: u32,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let price = Tool::new(
        "unit_price",
        "查商品单价",
        json!({
            "type":"object", "properties":{"sku":{"type":"string"}}, "required":["sku"]
        }),
        |item: Item| async move {
            match item.sku.as_str() {
                "notebook" => Ok("15".into()),
                _ => Err(ToolError::failed("没有此商品")),
            }
        },
    );
    let total = Tool::new(
        "subtotal",
        "计算合计",
        json!({
            "type":"object", "properties":{"price":{"type":"integer"}, "quantity":{"type":"integer"}},
            "required":["price","quantity"]
        }),
        |order: Order| async move {
            Ok(order
                .price
                .checked_mul(order.quantity)
                .ok_or_else(|| ToolError::failed("金额超出范围"))?
                .to_string())
        },
    );

    let mut agent = Agent::new(&QuoteModel, "offline", vec![price, total])?;
    let mut history = MessageHistory::default();
    let answer = agent.run(&mut history, "3 本笔记本多少钱？").await?;
    for entry in history
        .messages()
        .iter()
        .filter(|m| m["type"] == "function_call_output")
    {
        let id = entry["call_id"].as_str().ok_or("缺少调用 ID")?;
        let value = entry["output"].as_str().ok_or("缺少工具结果")?;
        println!("{id} → {value}");
    }
    println!("{answer}");
    assert_eq!(answer, "3 本笔记本共 45 元。");
    Ok(())
}
