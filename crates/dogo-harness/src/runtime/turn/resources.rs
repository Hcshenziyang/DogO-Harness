//! 调度决策只影响本轮执行。身份、会话授权和用户预设始终由宿主维护。
use super::{TurnContext, TurnRunner};
use crate::{context::Directive, model::ModelRef};
use dogo_ai::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const GUIDE: &str = r#"
可在决策中附带 resources，只写需要变更的字段，例如 {"resources":{"effort":"high","compression":{"mode":"summary","keep_turns":1,"target_tokens":12000}}}。变更在下一次执行请求生效。主线和调度模型只能从 resources.choices 选择。独立 assign、review 和 parallel 的每一项可从 resources.independent_choices 自主选择任意已启用来源，使用完整 model 标识。独立分工的 model、effort 只影响该执行者。tools=false 仅适合文字分析，不可使用工具。其他模型不继承主线附图，跨来源不传原始交接材料。按需分派，分工目标、执行规则、授权工具的结果将发给选定模型。effort 取该模型的 efforts 或空串自动，换模型时默认自动。按任务难度、进展、失败和成本调整，保留预设也是有效选择。
context_tokens、growth_tokens、context_limit 分别为预计输入、增长和可用容量，有上次实际输入量时已按它校准。长工具回执已由宿主自动收短（auto_reads 条），执行者可回读原文。compression.mode 可为 keep 保留历史、tools 按 target_tokens 进一步收短工具回执、summary 保留最近 keep_turns 轮和当前问题，整理早期历史，必要时也可把本轮已完成的旧工具批次整理为可回读的记录。target_tokens 为目标总输入，0 表示可用容量。需要时可提前整理，也可切回 keep。收到 context_pressure 或 context_overflow 时必须主动缩减输入或暂停，后者表示模型已拒绝输入，请给低于当前用量的目标。meter 含本轮累计请求、tokens、估算次数、耗时 seconds 和费用 usd（未知时为 null）。可设 resources.targets 如 {"tokens":40000,"seconds":600,"usd":0.2}，是本轮累计用量的软目标，空对象清除。达到目标会在下一工具批次边界 budget 唤醒，按剩余量调整思考、模型和并行度，费用未知不能当作零。available_slots 是当前执行模型在全局和来源上限内可用的并发数，usd_per_million 是已知的每百万输入输出报价。支线达到目标时在批次间返回受阻简报，先重估剩余工作再调整 targets。禁止要求查看原文。收到 model_unavailable 表示执行模型暂不可用，只能选择其他可用模型继续，或暂停、终止。"#;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Allocation {
    pub(super) targets: Targets,
    model: Option<String>,
    effort: Option<String>,
    pub(super) compression: Directive,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Change {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) targets: Option<Targets>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compression: Option<Directive>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Targets {
    tokens: Option<u64>,
    seconds: Option<u64>,
    usd: Option<f64>,
}

impl Targets {
    pub(super) fn enabled(&self) -> bool {
        self.tokens.is_some() || self.seconds.is_some() || self.usd.is_some()
    }
    fn remaining(&self, meter: &Value) -> Value {
        json!({"tokens":self.tokens.zip(meter["tokens"].as_u64()).map(|(a,b)|a.saturating_sub(b)),
               "seconds":self.seconds.zip(meter["seconds"].as_u64()).map(|(a,b)|a.saturating_sub(b)),
               "usd":self.usd.zip(meter["usd"].as_f64()).map(|(a,b)|(a-b).max(0.0))})
    }
    pub(super) fn reached(&self, meter: &Value) -> bool {
        self.remaining(meter)
            .as_object()
            .unwrap()
            .values()
            .any(|v| v.as_f64() == Some(0.0))
    }
}
impl TurnContext<'_> {
    pub(crate) fn execution_model(&self) -> &str {
        self.allocation.model.as_deref().unwrap_or(self.model)
    }

    pub(crate) fn execution_effort(&self) -> &str {
        self.allocation
            .effort
            .as_deref()
            .unwrap_or(&self.preferences.effort)
    }

    pub(super) fn resource_snapshot(&self) -> Value {
        json!({
            "model":self.execution_model(),"effort":self.execution_effort(),
            "context_tokens":self.metrics.tokens,"context_limit":self.metrics.limit,
            "growth_tokens":self.metrics.growth,"turns":self.metrics.turns,
            "receipts":self.metrics.reads,"auto_reads":self.auto_reads,"compactions":self.compactions,
            "compression":self.allocation.compression,"cause":self.cause
        })
    }
}

/// 历史按原始模型隔离时不可把已经取出的原始回执转交其他模型。
/// 计划固定的目的地、附件与桌面画面也必须遵循原授权。
fn models(runner: &TurnRunner<'_>, ctx: &TurnContext<'_>) -> Vec<String> {
    let mut ids = candidates(runner, ctx.model, ctx.task_round > 1 || ctx.scoped_history);
    // 首张截图会在调度后才取出并复核权限，暂存期间也不能转交给另一个模型。
    if ctx.image_bound || ctx.tools.has_pending_frame() {
        ids.retain(|id| id == ctx.execution_model());
    }
    ids
}

/// 复用主线上下文的模型仍限于初始来源。
fn candidates(runner: &TurnRunner<'_>, initial: &str, pinned: bool) -> Vec<String> {
    let mut ids = vec![initial.to_owned()];
    if runner.pin_model
        || !runner.images.is_empty()
        || pinned
        || ModelRef::parse(initial).external_process()
    {
        return ids;
    }
    let choices = runner.client.choices().0;
    if let Some(current) = choices.iter().find(|c| c.id == initial) {
        ids.extend(
            choices
                .iter()
                .filter(|c| {
                    c.source_id == current.source_id
                        && c.id != initial
                        && ModelRef::parse(&c.id).supports_tools()
                        && runner.client.supports_images(&c.id)
                            == runner.client.supports_images(initial)
                })
                .map(|c| c.id.clone()),
        );
    }
    ids
}

/// 只给独立调度请求选择一条可用路径，不向它转发原始执行请求。
pub(super) fn control_route(runner: &TurnRunner<'_>, ctx: &TurnContext<'_>) -> Option<String> {
    models(runner, ctx)
        .into_iter()
        .find(|id| id != ctx.execution_model())
}

/// 保存的调度模型仅是上次选择。恢复、收到新图片或授权目录变化时，
/// 重新检查它是否仍可用于本次调度。失效则回到用户指定的初始模型。
pub(super) fn refresh_controller(runner: &TurnRunner<'_>, ctx: &mut TurnContext<'_>) {
    if let Some(model) = ctx.controller_model.as_deref()
        && validate_selection(runner, ctx, Some(model), None).is_err()
    {
        ctx.controller_model = None;
    }
}

pub(super) fn view(runner: &TurnRunner<'_>, ctx: &TurnContext<'_>) -> Value {
    let mut snapshot = ctx.resource_snapshot();
    let meter = runner.store.run_meter(runner.run_id).unwrap_or(Value::Null);
    snapshot["available_slots"] = json!(runner.client.available_slots(ctx.execution_model()));
    snapshot["remaining"] = ctx.allocation.targets.remaining(&meter);
    snapshot["targets"] = json!(ctx.allocation.targets);
    snapshot["meter"] = meter;
    snapshot["choices"] = Value::Array(
        models(runner, ctx)
            .iter()
            .map(|id| choice(runner, id))
            .collect(),
    );
    snapshot
}

fn choice(runner: &TurnRunner<'_>, id: &str) -> Value {
    let efforts = runner.client.capabilities(id).0;
    let rates = id
        .strip_prefix("gateway/")
        .and_then(|s| s.split_once('/'))
        .and_then(|(provider, _)| {
            let catalog = runner.client.catalog.read().ok()?;
            let p = catalog.managed.get(provider)?;
            (p.input_price > 0. || p.output_price > 0.)
                .then(|| json!({"input":p.input_price,"output":p.output_price}))
        });
    json!({"model":id,"efforts":efforts,"usd_per_million":rates})
}

/// 独立执行从空记录开始，使用和模型选择器相同的实时披露目录，不借用主线的历史授权。
/// 指定固定模型的自动计划仍遵守其明确绑定，不给已隐藏的初始模型开例外。
fn independent_models(runner: &TurnRunner<'_>, initial: &str) -> Vec<String> {
    runner
        .client
        .choices()
        .0
        .into_iter()
        .filter(|m| !runner.pin_model || m.id == initial)
        .map(|m| m.id)
        .collect()
}

pub(super) fn independent_choices(runner: &TurnRunner<'_>, initial: &str) -> Value {
    Value::Array(
        independent_models(runner, initial)
            .iter()
            .map(|id| {
                let mut item = choice(runner, id);
                item["tools"] = json!(ModelRef::parse(id).supports_tools());
                item
            })
            .collect(),
    )
}

/// 派工、运行中换模和取得模型名额后均重新校验，避免隐藏或移除的连接继续收到请求。
pub(super) fn validate_independent(
    runner: &TurnRunner<'_>,
    initial: &str,
    model: &str,
    effort: Option<&str>,
) -> Result<()> {
    if !independent_models(runner, initial)
        .iter()
        .any(|id| id == model)
    {
        return Err("独立执行模型未启用或不在计划授权范围".into());
    }
    validate_effort(runner, model, effort)
}

pub(super) fn dispatch_view(runner: &TurnRunner<'_>, ctx: &TurnContext<'_>) -> Value {
    let mut snapshot = view(runner, ctx);
    snapshot["independent_choices"] = independent_choices(runner, ctx.model);
    snapshot
}

pub(super) fn validate(
    runner: &TurnRunner<'_>,
    ctx: &TurnContext<'_>,
    change: &Change,
) -> Result<()> {
    if let Some(targets) = &change.targets
        && targets.usd.is_some_and(|usd| usd < 0.0)
    {
        return Err("调度费用目标不能小于零".into());
    }
    validate_selection(
        runner,
        ctx,
        change.model.as_deref(),
        change.effort.as_deref(),
    )
}

pub(super) fn validate_selection(
    runner: &TurnRunner<'_>,
    ctx: &TurnContext<'_>,
    selected: Option<&str>,
    effort: Option<&str>,
) -> Result<()> {
    let model = selected.unwrap_or_else(|| ctx.execution_model());
    if selected.is_some() && !models(runner, ctx).iter().any(|s| s == model) {
        return Err("调度指定的模型不在本次授权范围".into());
    }
    validate_effort(runner, model, effort)
}

fn validate_effort(runner: &TurnRunner<'_>, model: &str, effort: Option<&str>) -> Result<()> {
    if let Some(effort) = effort
        && !effort.is_empty()
        && !runner
            .client
            .capabilities(model)
            .0
            .iter()
            .any(|s| s == effort)
    {
        return Err("调度指定的思考强度不可用".into());
    }
    Ok(())
}

/// 授权卡、运行中状态和下一次请求必须指向同一个执行模型。
fn publish(runner: &TurnRunner<'_>, ctx: &mut TurnContext<'_>, state: &Allocation) {
    let model = state.model.as_deref().unwrap_or(ctx.model);
    ctx.tools.set_execution_model(model);
    runner.steering.show_model(model);
    ctx.allocation = state.clone();
}

pub(super) fn apply(
    runner: &TurnRunner<'_>,
    ctx: &mut TurnContext<'_>,
    change: &Change,
    state: &mut Allocation,
) -> Result<()> {
    validate(runner, ctx, change)?;
    if let Some(model) = &change.model
        && model != ctx.execution_model()
    {
        state.model = Some(model.clone());
        state.effort = Some(String::new());
    }
    if let Some(effort) = &change.effort {
        state.effort = Some(effort.clone());
    }
    if let Some(targets) = &change.targets {
        state.targets = targets.clone();
    }
    if let Some(directive) = change.compression {
        state.compression = directive;
    }
    publish(runner, ctx, state);
    Ok(())
}

pub(super) fn restore(
    runner: &TurnRunner<'_>,
    ctx: &mut TurnContext<'_>,
    state: &Allocation,
) -> Result<()> {
    validate(
        runner,
        ctx,
        &Change {
            model: state.model.clone(),
            effort: state.effort.clone(),
            compression: None,
            targets: None,
        },
    )?;
    publish(runner, ctx, state);
    Ok(())
}
