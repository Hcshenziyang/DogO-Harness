//! 按回合创建压缩状态，无独立路由或后台任务。
mod assemble;
mod budget;
mod compact;
mod summary;
mod window;
use super::PluginSpec;
pub(super) const SPEC: PluginSpec = PluginSpec {
    id: "compression",
    depends_on: &[],
    install: None,
    compression: Some(|| Box::new(assemble::Plan::default())),
};
