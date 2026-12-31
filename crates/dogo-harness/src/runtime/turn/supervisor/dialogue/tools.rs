//! 用户对话中的原生工具。工具名决定动作，参数不能覆盖动作，也不能直接执行工作区操作。
use super::{Result, Value, json};
use dogo_ai::{Completion, ToolCall};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operation {
    Execute,
    Assign,
    Review,
    Parallel,
    Pause,
    Adjust,
    Organize,
    Knowledge,
    Remember,
}

impl Operation {
    fn name(self) -> &'static str {
        match self {
            Self::Execute => "execute_agent",
            Self::Assign => "assign_agent",
            Self::Review => "review_agent",
            Self::Parallel => "parallel_agents",
            Self::Pause => "pause_task",
            Self::Organize => "organize_task",
            Self::Adjust => "adjust_resources",
            Self::Knowledge => "manage_knowledge",
            Self::Remember => "remember_and_reply",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Execute => "execute",
            Self::Assign => "assign",
            Self::Review => "review",
            Self::Parallel => "parallel",
            Self::Pause => "pause",
            Self::Organize => "organize_task",
            Self::Adjust => "adjust_resources",
            Self::Knowledge => "manage_knowledge",
            Self::Remember => "remember_and_reply",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Execute => {
                "安排执行 Agent 完成任务并提交完整结果。查询实际环境、运行命令、读图、修改或验证用此工具。无需专门干预时使用默认检查策略。"
            }
            Self::Assign => {
                "独立分工，可在 message 中说明需要的结果、格式和依据，用 groups 选择工具与技能。"
            }
            Self::Review => {
                "安排独立只读复核。可在 message 中指定汇报要求。支持已授权的文件、Git 查询、搜索和附图。"
            }
            Self::Parallel => {
                "在隔离工作区执行多项独立分工，可设工具组、依赖、模型及并发度，按各项 message 要求汇报。不能运行命令或接管桌面。"
            }
            Self::Pause => "确实需要等待用户处理时暂停并说明原因。普通澄清问题直接回复。",
            Self::Knowledge => {
                "自主检索或当场记录记忆。query 补查关键词，changes 暂存新增、修订、合并、遗忘或人工提议。可单独调整复盘。此工具不交付答复。"
            }
            Self::Remember => {
                "任务可以交付且有新经验时，用一次调用提交 changes 和最终答复 answer。下一任务可立即参考，无需等待后台复盘。无需记忆时直接回复文字。"
            }
            Self::Organize => {
                "按需整理本主任务的私有工作记录，board 是你自定结构的 JSON 对象，可以填 answer 同时交付。"
            }
            Self::Adjust => {
                "独立调整后续执行模型、思考强度、压缩方式、用量目标、调度模型或收紧权限，不启动执行。也可在分派时一并设置。"
            }
        }
    }

    fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Execute => &[
                "workspace_id",
                "message",
                "supervision",
                "mode",
                "resources",
                "controller_model",
                "progress",
                "groups",
                "reason",
                "expected",
                "wake",
            ],
            Self::Assign => &[
                "workspace_id",
                "model",
                "effort",
                "message",
                "mode",
                "batches",
                "groups",
                "resources",
                "controller_model",
                "progress",
                "reason",
                "expected",
            ],
            Self::Review => &[
                "workspace_id",
                "model",
                "effort",
                "message",
                "batches",
                "groups",
                "resources",
                "controller_model",
                "progress",
                "reason",
                "expected",
            ],
            Self::Parallel => &[
                "jobs",
                "parallelism",
                "resources",
                "controller_model",
                "progress",
                "reason",
                "expected",
            ],
            Self::Pause => &["message"],
            Self::Knowledge => &["query"],
            Self::Remember => &["answer"],
            Self::Organize => &["board", "answer"],
            Self::Adjust => &["resources", "controller_model", "mode", "reason"],
        }
    }

    fn required(self) -> &'static [&'static str] {
        match self {
            Self::Execute | Self::Pause => &["message"],
            Self::Assign => &["message", "mode", "batches"],
            Self::Review => &["message", "batches"],
            Self::Parallel => &["jobs"],
            Self::Remember => &["answer", "changes"],
            Self::Organize => &["board"],
            Self::Adjust | Self::Knowledge => &[],
        }
    }

    pub(super) fn arguments(self, raw: &str) -> Result<Value> {
        let args: Value =
            serde_json::from_str(raw).map_err(|_| "调度工具参数必须是完整的 JSON 对象")?;
        let fields = args.as_object().ok_or("调度工具需要对象参数")?;
        if fields.keys().any(|key| {
            !self.fields().contains(&key.as_str())
                && (matches!(self, Self::Pause | Self::Organize)
                    || !KNOWLEDGE_FIELDS.contains(&key.as_str()))
        }) {
            return Err("调度工具含未声明参数，动作由工具名决定，无需 action 字段".into());
        }
        if self.required().iter().any(|k| args[*k].is_null())
            || (self.required().contains(&"message")
                && args["message"].as_str().is_none_or(|s| s.trim().is_empty()))
        {
            return Err("调度工具缺少必填参数或任务说明为空".into());
        }
        if self == Self::Adjust
            && args["mode"].is_null()
            && args["controller_model"].is_null()
            && args["resources"].as_object().is_none_or(|m| m.is_empty())
        {
            return Err("请明确要调整的资源或权限".into());
        }
        Ok(args)
    }
}

const KNOWLEDGE_FIELDS: &[&str] = &[
    "board",
    "learning",
    "applied_knowledge",
    "knowledge_reason",
    "changes",
];

const OPERATIONS: [Operation; 9] = [
    Operation::Execute,
    Operation::Assign,
    Operation::Review,
    Operation::Parallel,
    Operation::Pause,
    Operation::Adjust,
    Operation::Organize,
    Operation::Knowledge,
    Operation::Remember,
];

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

pub(in crate::runtime::turn::supervisor) fn groups_schema() -> Value {
    let strings = json!({"type":"array","items":{"type":"string"}});
    let edit = object(
        json!({"replace":strings,"add":strings,"remove":strings}),
        &[],
    );
    object(json!({"tools":edit,"skills":edit}), &[])
}

pub(in crate::runtime::turn::supervisor) fn definitions(
    enabled: bool,
    has_knowledge: bool,
) -> Vec<Value> {
    let strings = json!({"type":"array","items":{"type":"string"}});
    let groups = groups_schema();
    let mode = json!({"type":"string","enum":["read_only","manual","workspace","full"],"description":"权限硬上限。read_only 仅限文件读取等能力，无法运行任何命令。execute_agent 通常省略此项以沿用当前权限。"});
    let batches = json!({"type":"integer","minimum":1});
    let text = json!({"type":"string"});
    let number = json!({"type":"integer","minimum":0});
    let message = json!({"type":"string","minLength":1,"maxLength":800});
    let job = object(
        json!({
            "id":{"type":"string","maxLength":16},"workspace_id":text,
            "merge":{"type":"boolean","description":"仅对 shared 写入，true 明确同意本层结束后将无冲突结果合并到主线"},
            "message":message,"mode":mode,
            "model":text,"effort":text,"batches":batches,"groups":groups,"depends_on":strings
        }),
        &["id", "message", "mode", "batches"],
    );
    let compression = object(
        json!({"mode":{"type":"string","enum":["keep","tools","summary"]},
        "keep_turns":number,"target_tokens":number}),
        &[],
    );
    let targets = object(
        json!({"tokens":number,"seconds":number,"usd":{"type":"number","minimum":0}}),
        &[],
    );
    let resources = object(
        json!({"model":text,"effort":text,"compression":compression,"targets":targets}),
        &[],
    );
    let wake = object(
        json!({"steps":number,"seconds":number,"event":{"type":"string",
        "enum":["auto","finish","failure","command","write","tools_changed"]}}),
        &[],
    );
    let flag = json!({"type":"boolean"});
    let checks = object(json!({"first_tools":flag,"finish":flag,"verify":flag}), &[]);
    let ids = json!({"type":"array","items":{"type":"integer"},"maxItems":8});
    let change = object(
        json!({
            "op":{"type":"string","enum":["create","update","merge","forget","propose"]},
            "id":{"type":"integer"},"version":{"type":"integer"},
            "kind":{"type":"string","maxLength":64,"description":"自主命名分类；三种能力提议标识仅限 propose"},
            "topic":{"type":"string","maxLength":96},"content":message,
            "ttl_seconds":{"type":"integer","minimum":0,"description":"创建必填。自主选择秒数，0 表示直至遗忘。"},
            "share":{"type":"string","enum":["local","global","project"],"description":"自主选择同步范围。仅明确可迁移的提炼经验可选 global 或已关联的 project；省略仅本机。"},
            "task_only":{"type":"boolean","description":"只供当前主任务使用"},
            "tags":strings,"related":ids,"merge_ids":ids
        }),
        &["op"],
    );
    let catalog = json!({
        "board": super::super::discussion::board_schema(),
        "workspace_id":{"type":"string","description":"默认 shared。选择已创建的工作区后只分派独立文件工作，返回简报，不能运行命令。"},
        "changes":{"type":"array","items":change,"minItems":1,"maxItems":4},
        "answer":{"type":"string","minLength":1,"description":"只包含用户可见的最终答复"},
        "query":{"type":"string","minLength":1,"maxLength":128},
        "learning":{"type":"string","enum":["auto","review","skip"],"description":"自主决定任务结束后是否复盘。"},
        "applied_knowledge":{"type":"array","items":{"type":"integer"},"maxItems":4,"description":"对分派确有影响的 knowledge 条目 ID。"},
        "knowledge_reason":{"type":"string","maxLength":240,"description":"采用后调整了什么决策。"},
        "message":message,"mode":mode,"batches":batches,"resources":resources,
        "groups":groups,"controller_model":text,"wake":wake,
        "model":{"type":"string","description":"本项独立分工的完整模型 ID，取自 resources.independent_choices，不改变主线或调度模型"},
        "effort":{"type":"string","description":"仅本分工生效，换模型时默认自动"},
        "progress":{"type":"string","maxLength":400},"reason":{"type":"string","maxLength":400},
        "expected":{"type":"string","maxLength":400},"jobs":{"type":"array","items":job,"minItems":1},
        "parallelism":batches,"supervision":{"description":"默认 simple 按需介入；supervised 全程检查。也可单独设置首次、结束和验收检查。",
          "anyOf":[{"type":"string","enum":["simple","supervised"]},checks]}
    });
    OPERATIONS
        .into_iter()
        .filter(|op| enabled || !matches!(op,Operation::Knowledge|Operation::Remember))
        .map(|op| {
            let fields = op
                .fields()
                .iter()
                .chain(KNOWLEDGE_FIELDS.iter().filter(|&&field| {
                    op != Operation::Pause && op != Operation::Organize &&
                    (field == "board" || (enabled && (has_knowledge || matches!(field, "learning"|"changes"))))
                }))
                .map(|k| {
                    // 常用分派只附一段简短说明，复用知识工具中完整声明的参数结构。
                    let field=if *k=="changes" && !matches!(op,Operation::Knowledge|Operation::Remember) {
                        json!({"type":"array","items":{"type":"object"},"maxItems":4,"description":"同时暂存新经验；结构与 manage_knowledge.changes 一致。"})
                    } else {catalog[*k].clone()};
                    ((*k).to_owned(),field)
                })
                .collect();
            json!({"type":"function","name":op.name(),"description":op.description(),
            "parameters":object(Value::Object(fields),op.required()),"strict":false})
        })
        .collect()
}

/// 只在首轮有合格候选时临时声明，讨论与执行 Agent 不提供该能力。
pub(super) fn continue_task(ids: &[i64]) -> Value {
    json!({"type":"function","name":"continue_task","description":"将本次用户发言接到选中的历史任务，取得完整目标后重新安排工作。不会重放原断点。",
        "parameters":object(json!({"run_id":{"type":"integer","enum":ids},"reason":{"type":"string","maxLength":400}}),&["run_id"]),"strict":false})
}

pub(super) enum Output {
    Continue(ToolCall),
    Workspace(ToolCall),
    Reply(String),
    Invoke(Operation, ToolCall),
}

#[derive(Debug)]
pub(super) struct UnknownTool;

impl std::fmt::Display for UnknownTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("调度 Agent 请求了未授权的工具，本次未执行")
    }
}
impl std::error::Error for UnknownTool {}

#[derive(Debug)]
pub(super) struct MixedRetrieval;
impl std::fmt::Display for MixedRetrieval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("随分派提交的记忆不得依赖额外检索")
    }
}
impl std::error::Error for MixedRetrieval {}

fn invocation(item: &Value) -> Result<(Operation, ToolCall)> {
    let call: ToolCall =
        serde_json::from_value(item.clone()).map_err(|_| "调度工具调用格式错误")?;
    if call.call_id.trim().is_empty() {
        return Err("调度工具调用没有有效编号或尚未完成".into());
    }
    let op = OPERATIONS
        .into_iter()
        .find(|op| op.name() == call.name)
        .ok_or(UnknownTool)?;
    Ok((op, call))
}

/// 某些模型把分派附带的记忆拆成两个同批调用。只允许一项分派与一份独立的声明式变更，
/// 一起校验后按单个分派提交，不执行并发调度、检索依赖、覆盖参数或重复写入。
fn with_memory(first: &Value, second: &Value) -> Result<Output> {
    let mut main = invocation(first)?;
    let mut extra = invocation(second)?;
    if main.0 == Operation::Knowledge {
        std::mem::swap(&mut main, &mut extra);
    }
    if extra.0 != Operation::Knowledge
        || !matches!(
            main.0,
            Operation::Execute | Operation::Assign | Operation::Review | Operation::Parallel
        )
        || main.1.call_id == extra.1.call_id
    {
        return Err("一个批次只允许一项业务分派".into());
    }
    let mut args = main.0.arguments(&main.1.arguments)?;
    let delta = extra.0.arguments(&extra.1.arguments)?;
    if delta["changes"].as_array().is_none_or(Vec::is_empty) || delta.get("query").is_some() {
        return Err(MixedRetrieval.into());
    }
    for (key, value) in delta.as_object().ok_or("记忆需要对象参数")? {
        if args.get(key).is_some_and(|prior| prior != value) {
            return Err("记忆参数冲突".into());
        }
        args[key] = value.clone();
    }
    main.1.arguments = args.to_string();
    Ok(Output::Invoke(main.0, main.1))
}

/// 工具前言不可充当交付。完整纯文本一律作为自然语言回复，不从正文中猜测或执行工具。
pub(super) fn decode(reply: &Completion) -> Result<Output> {
    if !reply.output_complete()
        || reply.items.iter().any(|m| {
            (!m["status"].is_null() && m["status"] != "completed")
                || !m["refusal"].is_null()
                || (m["type"] == "message"
                    && m["content"].as_array().is_some_and(|parts| {
                        parts
                            .iter()
                            .any(|p| p["type"] != "output_text" || !p["text"].is_string())
                    }))
        })
    {
        return Err("调度 Agent 响应不完整或包含拒绝内容，本次未执行".into());
    }
    if let Some(text) = reply.single_text().filter(|s| !s.trim().is_empty()) {
        return Ok(Output::Reply(text));
    }
    let mut calls = reply.items.iter().filter(|m| m["type"] == "function_call");
    let item = calls
        .next()
        .ok_or("调度 Agent 未返回完整的答复或工具调用")?;
    if reply.items.iter().any(|m| {
        !matches!(
            m["type"].as_str(),
            Some("function_call" | "message" | "reasoning")
        )
    }) {
        return Err("调度 Agent 每次只能进行一次完整的调度调用，本次未执行".into());
    }
    if let Some(second) = calls.next() {
        if calls.next().is_some() {
            return Err("调度调用过多，未执行".into());
        }
        return with_memory(item, second);
    }
    let continuation = item["name"] == "continue_task";
    if continuation
        || item["name"]
            .as_str()
            .is_some_and(super::super::workspaces::operation)
    {
        let call: ToolCall = serde_json::from_value(item.clone())?;
        if call.call_id.trim().is_empty() {
            return Err("调度操作缺少调用编号".into());
        }
        return Ok(if continuation {
            Output::Continue(call)
        } else {
            Output::Workspace(call)
        });
    }
    let (op, call) = invocation(item)?;
    Ok(Output::Invoke(op, call))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(items: Vec<Value>) -> Result<Output> {
        decode(&Completion::new(items, &Value::Null))
    }

    #[test]
    fn direct_text_is_data_and_mixed_calls_cannot_be_delivered() {
        let text = r#"{"action":"execute","message":"example"}"#;
        let message = json!({"type":"message","role":"assistant","content":text});
        assert!(matches!(output(vec![message.clone()]), Ok(Output::Reply(s)) if s == text));
        let call =
            json!({"type":"function_call","name":"execute_agent","call_id":"a","arguments":"{}"});
        assert!(matches!(
            output(vec![message, call.clone()]),
            Ok(Output::Invoke(Operation::Execute, _))
        ));
        for extra in [
            call.clone(),
            json!({"type":"message","role":"assistant","content":[{"type":"refusal","refusal":"no"}]}),
            json!({"type":"message","role":"assistant","content":"prefix","status":"incomplete"}),
            json!({"type":"function_call_output","call_id":"a","output":"success"}),
        ] {
            assert!(output(vec![extra, call.clone()]).is_err());
        }
        for (key, value) in [
            ("status", json!("in_progress")),
            ("name", json!("run_command")),
            ("call_id", json!("")),
            ("arguments", json!({})),
        ] {
            let mut invalid = call.clone();
            invalid[key] = value;
            assert!(output(vec![invalid]).is_err());
        }
    }
}
