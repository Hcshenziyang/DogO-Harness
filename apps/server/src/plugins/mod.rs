//! 应用层编译期插件装配。构建决定插件是否存在，启动配置决定是否启用。
use dogo_plugin_api::PluginContext;
pub(crate) use dogo_plugin_api::PluginSpec;
#[cfg(any(test, feature = "test-probe"))]
mod probe;
use crate::api::AppState;
use axum::Router;
pub(crate) mod automation;
mod features;
#[cfg(feature = "knowledge-sync")]
mod knowledge;
pub(crate) use features::Features;
use std::{collections::BTreeSet, error::Error, sync::Arc};
use tokio_util::sync::CancellationToken;

/// 产品开关到核心能力的唯一映射。只有成功装配的插件能开放对应的执行路径。
pub(crate) fn run_options(plugins: &[&PluginSpec]) -> dogo_harness::runs::RunOptions {
    dogo_harness::runs::RunOptions {
        // 仅内嵌驱动的桌面客户端声明这一管道能力。精简版仍提供原生 AX。
        change_selection: std::env::var("DOGO_DESKTOP_BRANCHES").as_deref() == Ok("1"),
        computer_driver: std::env::var("DOGO_DESKTOP_CUA").as_deref() == Ok("1"),
        compression: plugins.iter().find_map(|p| p.compression),
        ..Default::default()
    }
}

pub(crate) struct PluginHost {
    shutdown: CancellationToken,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

fn compiled() -> &'static [PluginSpec] {
    &[
        #[cfg(any(test, feature = "test-probe"))]
        probe::SPEC,
        #[cfg(feature = "compression")]
        dogo_plugin_compression::SPEC,
        #[cfg(feature = "triggers")]
        dogo_plugin_greeting::SPEC,
        #[cfg(feature = "triggers")]
        dogo_plugin_scheduler::SPEC,
        #[cfg(feature = "knowledge-sync")]
        dogo_plugin_knowledge_sync::SPEC,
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
        mut router: Router<Arc<AppState>>,
        plugins: &[&PluginSpec],
        shutdown: CancellationToken,
    ) -> Result<(Router<Arc<AppState>>, Self), Box<dyn Error>> {
        let mut host = Self {
            shutdown,
            tasks: Vec::new(),
        };
        for plugin in plugins {
            let Some(install) = plugin.install else {
                continue;
            };
            let mut context = PluginContext::new(&host.shutdown, &mut host.tasks);
            #[cfg(feature = "knowledge-sync")]
            if plugin.id == "knowledge-sync" {
                context.enable_knowledge(Arc::new(knowledge::Port(state.with_store(Clone::clone))));
            }
            match install(&mut context) {
                Ok(routes) => router = router.merge(routes.with_state(())),
                Err(error) => {
                    host.stop().await;
                    return Err(format!("插件 {} 启动失败：{error}", plugin.id).into());
                }
            }
        }
        if !plugins.iter().any(|plugin| plugin.id == "knowledge-sync") {
            router = router.route(
                "/api/knowledge-sync",
                axum::routing::get(|| async { axum::Json(serde_json::json!({"available":false})) }),
            );
        }
        state.runs.restrict_sources(plugins.iter().map(|p| p.id));
        automation::start(state, &mut host);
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
    fn compression_is_optional() {
        let off = assemble(Features::minimal(), &[]).unwrap();
        assert!(run_options(&off).compression.is_none());
        #[cfg(feature = "compression")]
        assert!(
            run_options(
                &assemble(
                    Features {
                        compression: true,
                        ..Features::minimal()
                    },
                    &[]
                )
                .unwrap()
            )
            .compression
            .is_some()
        );
    }
    #[test]
    fn unavailable_plugins_are_rejected() {
        for &id in Features::IDS {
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
