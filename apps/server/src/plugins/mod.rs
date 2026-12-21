//! 应用层编译期插件装配。构建决定插件是否存在，启动配置决定是否启用。
#[cfg(feature = "change_review")]
#[path = "../../../../plugins/change_review/server.rs"]
mod change_review;
#[cfg(feature = "collaboration")]
#[path = "../../../../plugins/collaboration/server.rs"]
mod collaboration;
#[cfg(feature = "delivery")]
#[path = "../../../../plugins/delivery/server.rs"]
mod delivery;
#[cfg(feature = "experience")]
#[path = "../../../../plugins/experience/server.rs"]
mod experience;
#[cfg(feature = "memory")]
#[path = "../../../../plugins/memory/server.rs"]
mod memory;
#[cfg(feature = "monitor")]
#[path = "../../../../plugins/monitor/server.rs"]
mod monitor;
#[cfg(any(test, feature = "test-probe"))]
mod probe;
#[cfg(feature = "scheduler")]
#[path = "../../../../plugins/scheduler/server.rs"]
mod scheduler;
#[cfg(feature = "terminal")]
#[path = "../../../../plugins/terminal/server.rs"]
mod terminal;
#[cfg(feature = "usage")]
#[path = "../../../../plugins/usage/server.rs"]
mod usage;
#[cfg(all(feature = "vision", target_os = "macos"))]
#[path = "../../../../plugins/vision/server.rs"]
mod vision;

use crate::api::AppState;
use axum::Router;
mod features;
pub(crate) use features::Features;
use std::{collections::BTreeSet, error::Error, sync::Arc};
use tokio_util::sync::CancellationToken;

/// 产品开关到核心能力的唯一映射。只有成功装配的插件能开放对应的执行路径。
pub(crate) fn run_options(plugins: &[&PluginSpec]) -> dogo_harness::runs::RunOptions {
    let mounted = |id| plugins.iter().any(|plugin| plugin.id == id);
    dogo_harness::runs::RunOptions {
        #[cfg(all(feature = "vision", target_os = "macos"))]
        image_tool: mounted(vision::SPEC.id).then_some(&vision::OCR),
        #[cfg(not(all(feature = "vision", target_os = "macos")))]
        image_tool: None,
        memory: mounted("memory"),
        background: mounted("terminal"),
        change_selection: mounted("change_review"),
        #[cfg(feature = "collaboration")]
        workflow: mounted(collaboration::SPEC.id)
            .then(|| collaboration::runtime::policy(mounted("delivery"))),
        #[cfg(not(feature = "collaboration"))]
        workflow: None,
    }
}

pub(crate) struct PluginHost {
    shutdown: CancellationToken,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

pub(crate) type PluginRouter = Router<Arc<AppState>>;
type Install = fn(&Arc<AppState>, &mut PluginHost) -> Result<PluginRouter, Box<dyn Error>>;

#[derive(Clone, Copy)]
pub(crate) struct PluginSpec {
    pub id: &'static str,
    pub depends_on: &'static [&'static str],
    install: Install,
}

fn compiled() -> &'static [PluginSpec] {
    &[
        #[cfg(any(test, feature = "test-probe"))]
        probe::SPEC,
        #[cfg(feature = "delivery")]
        delivery::SPEC,
        #[cfg(feature = "collaboration")]
        collaboration::SPEC,
        #[cfg(feature = "experience")]
        experience::SPEC,
        #[cfg(feature = "change_review")]
        change_review::SPEC,
        #[cfg(feature = "memory")]
        memory::SPEC,
        #[cfg(feature = "terminal")]
        terminal::SPEC,
        #[cfg(feature = "monitor")]
        monitor::SPEC,
        #[cfg(feature = "usage")]
        usage::SPEC,
        #[cfg(feature = "scheduler")]
        scheduler::SPEC,
        #[cfg(all(feature = "vision", target_os = "macos"))]
        vision::SPEC,
    ]
}

pub(crate) fn assemble(
    features: Features,
    requested: &[String],
) -> Result<Vec<&'static PluginSpec>, Box<dyn Error>> {
    let compiled = compiled();
    let mut seen = BTreeSet::new();
    for plugin in compiled {
        if !seen.insert(plugin.id) {
            return Err(format!("插件标识重复：{}", plugin.id).into());
        }
        if plugin.id.is_empty() {
            return Err("插件标识不可用".into());
        }
    }
    // 明确请求了未编译的服务端功能时拒绝启动，不向客户端虚报能力。
    for &id in Features::IDS {
        if id == "html_preview" {
            continue;
        }
        if features.enabled(id) && !seen.contains(id) {
            return Err(format!("启用了未构建的插件 {id}").into());
        }
    }
    let mut enabled = BTreeSet::new();
    for plugin in compiled {
        if Features::IDS.contains(&plugin.id) && features.enabled(plugin.id) {
            enabled.insert(plugin.id);
        }
    }
    let mut explicit = BTreeSet::new();
    for id in requested {
        if !explicit.insert(id.as_str()) {
            return Err(format!("插件标识重复：{id}").into());
        }
        if !seen.contains(id.as_str()) {
            return Err(format!("启用了未构建的插件 {id}").into());
        }
        if Features::IDS.contains(&id.as_str()) && !features.enabled(id) {
            return Err(format!("配置启用了未打开的功能 {id}").into());
        }
        enabled.insert(id);
    }
    for plugin in compiled {
        if enabled.contains(plugin.id) {
            for dependency in plugin.depends_on {
                let present = compiled.iter().any(|item| item.id == *dependency)
                    && enabled.contains(dependency);
                if !present {
                    return Err(format!("插件 {} 缺少依赖 {dependency}", plugin.id).into());
                }
            }
        }
    }
    Ok(compiled
        .iter()
        .filter(|plugin| enabled.contains(plugin.id))
        .collect())
}

impl PluginHost {
    /// 先装配路由与后台任务。任何插件初始化失败时回收此前启动的任务。
    pub(crate) async fn install(
        state: &Arc<AppState>,
        mut router: PluginRouter,
        plugins: &[&PluginSpec],
        shutdown: CancellationToken,
    ) -> Result<(PluginRouter, Self), Box<dyn Error>> {
        let mut host = Self {
            shutdown,
            tasks: Vec::new(),
        };
        for plugin in plugins {
            match (plugin.install)(state, &mut host) {
                Ok(routes) => router = router.merge(routes),
                Err(error) => {
                    host.stop().await;
                    return Err(format!("插件 {} 启动失败：{error}", plugin.id).into());
                }
            }
        }
        Ok((router, host))
    }

    pub(crate) async fn stop(self) {
        self.shutdown.cancel();
        for task in self.tasks {
            let _ = task.await;
        }
    }
}

pub(crate) fn requested_plugins() -> Result<Vec<String>, Box<dyn Error>> {
    match std::env::var("DOGO_PLUGINS") {
        Err(std::env::VarError::NotPresent) => Ok(Vec::new()),
        Ok(value) => {
            let mut ids = Vec::new();
            for id in value.split(',') {
                let id = id.trim();
                if id.is_empty() {
                    continue;
                }
                ids.push(id.to_owned());
            }
            Ok(ids)
        }
        Err(error) => Err(format!("DOGO_PLUGINS: {error}").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_execution_plugins_change_runtime_capabilities() {
        for plugin in compiled() {
            let options = run_options(&[plugin]);
            assert_eq!(options.image_tool.is_some(), plugin.id == "vision");
            assert_eq!(options.memory, plugin.id == "memory", "{}", plugin.id);
            assert_eq!(options.background, plugin.id == "terminal", "{}", plugin.id);
            assert_eq!(
                options.change_selection,
                plugin.id == "change_review",
                "{}",
                plugin.id
            );
            assert_eq!(
                options.workflow.is_some(),
                plugin.id == "collaboration",
                "{}",
                plugin.id
            );
        }
    }

    #[cfg(feature = "collaboration")]
    #[test]
    fn workflow_uses_the_delivery_policy_of_its_own_service() {
        let read_only = run_options(&[&collaboration::SPEC]).workflow.unwrap();
        let mut stage = dogo_harness::agent::Stage::fixed(2, "test".into());
        assert!(read_only.validate_stage(&stage).is_err());
        #[cfg(feature = "delivery")]
        {
            let writable = run_options(&[&collaboration::SPEC, &delivery::SPEC])
                .workflow
                .unwrap();
            assert!(writable.validate_stage(&stage).is_ok());
            assert!(read_only.validate_stage(&stage).is_err());
        }
        stage.read_only = true;
        assert!(read_only.validate_stage(&stage).is_ok());
    }

    #[test]
    fn empty_request_enables_nothing() {
        let plugins = assemble(Features::minimal(), &[]).unwrap();
        assert!(plugins.is_empty());
        let options = run_options(&plugins);
        assert!(!options.memory && !options.background && !options.change_selection);
        assert!(options.workflow.is_none());
    }

    #[test]
    #[cfg(feature = "change_review")]
    fn change_review_can_run_alone() {
        let mut features = Features::minimal();
        features.change_review = true;
        let plugins = assemble(features, &[]).unwrap();
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].id, "change_review");
    }

    #[test]
    #[cfg(feature = "memory")]
    fn memory_can_run_alone() {
        let mut features = Features::minimal();
        features.memory = true;
        let plugins = assemble(features, &[]).unwrap();
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].id, "memory");
    }

    #[test]
    #[cfg(feature = "terminal")]
    fn terminal_can_run_alone() {
        let mut features = Features::minimal();
        features.terminal = true;
        let plugins = assemble(features, &[]).unwrap();
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].id, "terminal");
    }

    #[test]
    #[cfg(feature = "monitor")]
    fn monitor_is_independent_of_scheduler_and_usage() {
        let mut features = Features::minimal();
        features.monitor = true;
        let plugins = assemble(features, &[]).unwrap();
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].id, "monitor");
    }

    #[test]
    #[cfg(feature = "usage")]
    fn usage_feature_enables_compiled_plugin() {
        let mut features = Features::minimal();
        features.usage = true;
        let plugins = assemble(features, &[]).unwrap();
        assert_eq!(
            plugins.iter().map(|plugin| plugin.id).collect::<Vec<_>>(),
            ["usage"]
        );
        assert!(assemble(features, &["usage".into()]).is_ok());
    }

    #[test]
    #[cfg(feature = "scheduler")]
    fn scheduler_feature_enables_compiled_plugin() {
        let mut features = Features::minimal();
        features.scheduler = true;
        let plugins = assemble(features, &[]).unwrap();
        assert_eq!(
            plugins.iter().map(|plugin| plugin.id).collect::<Vec<_>>(),
            ["scheduler"]
        );
    }

    #[test]
    fn unavailable_plugins_are_rejected() {
        for &id in Features::IDS {
            if id == "html_preview" {
                continue;
            }
            assert!(assemble(Features::minimal(), &[id.into()]).is_err());
            if !compiled().iter().any(|p| p.id == id) {
                assert!(assemble(Features::full(), &[]).is_err());
            }
        }
    }

    #[test]
    fn unknown_plugin_is_rejected() {
        let error = assemble(Features::minimal(), &["missing".into()])
            .err()
            .expect("unknown plugin");
        assert!(error.to_string().contains("未构建的插件 missing"));
    }

    #[test]
    fn duplicate_request_is_rejected() {
        let error = assemble(Features::minimal(), &["probe".into(), "probe".into()])
            .err()
            .expect("duplicate plugin");
        assert!(error.to_string().contains("插件标识重复"));
    }

    #[test]
    fn probe_can_be_enabled_once() {
        let plugins = assemble(Features::minimal(), &["probe".into()]).unwrap();
        assert_eq!(
            plugins.iter().map(|plugin| plugin.id).collect::<Vec<_>>(),
            ["probe"]
        );
    }
}
