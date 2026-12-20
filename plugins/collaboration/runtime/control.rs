//! 协作任务阶段的交付能力校验。
use dogo_harness::agent::Stage;

/// 无交付插件时只允许无需验收的分工。检查覆盖受理、恢复及节点编辑。
pub(crate) fn validate_stage(delivery: bool, stage: &Stage) -> Result<(), &'static str> {
    if !delivery
        && (stage.check.is_some()
            || stage.independent_review()
            || (!stage.read_only && !stage.uses_only_context()))
    {
        return Err("可写分工或独立验收需要启用 delivery，纯分析请设置只读");
    }
    Ok(())
}
