//! 多 Agent 分工、规划、依赖调度、交接和合并决策。
//! 子助手如何执行、取消及鉴权仍由 runtime 提供。
mod actions;
mod control;
mod delegation;
pub(crate) mod dialogue;
pub(crate) mod policy;
mod prompt;
pub(crate) mod team;
pub(crate) mod workflow;

use dogo_agent::MessageHistory;
use dogo_harness::{
    agent::Stage,
    runtime::turn::{
        ChildSpace, StepControls, StepResult, TurnContext, TurnRunner, WorkflowPolicy,
    },
    tools::ToolSnapshot,
};
use futures_util::future::BoxFuture;
use policy::StepPolicy;

/// 协作策略只借用当前回合，不持有队列或发布事务。
pub(crate) struct Flow<'a> {
    runner: &'a TurnRunner<'a>,
    delivery: bool,
}
impl<'a> std::ops::Deref for Flow<'a> {
    type Target = TurnRunner<'a>;
    fn deref(&self) -> &Self::Target {
        self.runner
    }
}

struct Collaboration {
    delivery: bool,
}

/// 服务启动时固定交付可用性。单个回合不读取环境变量，也不能自行启用交付。
pub(crate) fn policy(delivery: bool) -> &'static dyn WorkflowPolicy {
    if cfg!(feature = "delivery") && delivery {
        &Collaboration { delivery: true }
    } else {
        &Collaboration { delivery: false }
    }
}

impl WorkflowPolicy for Collaboration {
    fn validate_stage(&self, stage: &Stage) -> Result<(), &'static str> {
        control::validate_stage(self.delivery, stage)
    }

    fn prepare<'a>(
        &self,
        runner: &'a TurnRunner<'_>,
        context: &'a mut TurnContext<'_>,
        input: &'a str,
        history: &'a MessageHistory,
        snapshot: ToolSnapshot,
    ) -> BoxFuture<'a, StepResult<()>> {
        let delivery = self.delivery;
        Box::pin(async move {
            Flow { runner, delivery }
                .prepare_workflow(context, input, history, snapshot)
                .await
        })
    }

    fn configure_child(&self, child: &mut TurnContext<'_>, stage: &Stage, _space: &ChildSpace) {
        #[cfg(feature = "delivery")]
        crate::plugins::delivery::runtime::attach_check(child, stage, _space);
        prompt::configure_child(child, stage);
    }

    fn controls(&self) -> Box<dyn StepControls> {
        Box::new(StepPolicy::new(self.delivery))
    }
}
