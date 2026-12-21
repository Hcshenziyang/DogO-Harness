//! 应用提供可选的流程规则。队列、授权交集、普通工具执行与写回仍由宿主负责。
use super::{
    ChildSpace, TurnContext, TurnRunner,
    step::{Progress, StepProgress, StepResult},
};
use crate::{
    agent::Stage,
    tools::{Effect, ToolSnapshot},
};
use dogo_agent::{EventSink, Finish, MessageHistory, ToolCall, ToolOutput};
use dogo_ai::{IncompleteReply, Message};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::borrow::Cow;

/// 只有显式工作流、流程技能和旧断点需要在普通对话之前运行计划。
pub trait WorkflowPolicy: Send + Sync {
    fn validate_stage(&self, stage: &Stage) -> Result<(), &'static str>;
    fn prepare<'a>(
        &self,
        runner: &'a TurnRunner<'_>,
        context: &'a mut TurnContext<'_>,
        input: &'a str,
        history: &'a MessageHistory,
        snapshot: ToolSnapshot,
    ) -> BoxFuture<'a, StepResult<()>>;
    fn configure_child(&self, child: &mut TurnContext<'_>, stage: &Stage, space: &ChildSpace);
    /// 子回合和主回合各自拥有独立的控制状态，不能跨运行共享。
    fn controls(&self) -> Box<dyn StepControls>;
}

/// 模型看到的指令和工具必须和处理本次回复的控制规则配对。
pub struct StepPrompt {
    pub instructions: String,
    pub definitions: Vec<Value>,
    pub recall: bool,
    pub commentary: bool,
}
pub struct Reply<'a> {
    pub snapshot: &'a ToolSnapshot,
    pub history: &'a MessageHistory,
    pub input: &'a str,
    pub output: &'a [Message],
    pub calls: &'a [ToolCall],
}

pub trait StepControls: Send + Sync {
    /// 每次推理前根据当前权限重建本步规则，供本次回复分类和执行使用。
    fn prepare(
        &mut self,
        runner: &TurnRunner<'_>,
        context: &TurnContext<'_>,
        snapshot: &ToolSnapshot,
        prompt: &mut StepPrompt,
    ) -> StepResult<()>;
    fn messages<'a>(
        &self,
        context: &TurnContext<'_>,
        original: Cow<'a, [Value]>,
        input: &str,
    ) -> Cow<'a, [Value]>;
    fn decide<'a>(
        &'a mut self,
        runner: &'a TurnRunner<'_>,
        context: &'a mut TurnContext<'_>,
        reply: Reply<'a>,
    ) -> BoxFuture<'a, StepResult>;
    /// 仅接管需要编排的整批调用。返回 None 时宿主按单次只读咨询处理。
    fn delegate_group<'a>(
        &self,
        runner: &'a TurnRunner<'_>,
        context: &'a mut TurnContext<'_>,
        progress: &'a mut StepProgress,
        snapshot: &'a ToolSnapshot,
        calls: &'a [ToolCall],
        events: &'a dyn EventSink,
    ) -> Option<BoxFuture<'a, StepResult<Vec<ToolOutput>>>>;
}

/// 校验只处理工具结果与回复，不能直接提交候选文件。
pub trait OutputGuard: Send + Sync {
    fn feedback(
        &self,
        context: &TurnContext<'_>,
        call: &ToolCall,
        effect: Effect,
        output: ToolOutput,
        progress: Progress,
    ) -> StepResult<(ToolOutput, Progress)>;
    fn recover(
        &self,
        context: &TurnContext<'_>,
        revisions: &mut usize,
        reason: &IncompleteReply,
    ) -> Option<String>;
    fn finish(
        &self,
        runner: &TurnRunner<'_>,
        context: &TurnContext<'_>,
        revisions: &mut usize,
        answer: String,
    ) -> StepResult<Finish>;
}
