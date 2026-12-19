//! 应用层编译期插件装配。构建决定插件是否存在，启动配置决定是否启用。
mod probe;
#[path = "../../../../plugins/scheduler/server.rs"]
mod scheduler;
#[path = "../../../../plugins/usage/server.rs"]
mod usage;

use crate::api::AppState;
use axum::Router;
use dogo_harness::config::Features;
use std::{collections::BTreeSet, error::Error, sync::Arc};
use tokio_util::sync::CancellationToken;

pub(crate) struct PluginHost {
    shutdown: CancellationToken,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

#[derive(Clone, Copy)]
pub(crate) struct PluginSpec {
    pub id: &'static str,
    pub depends_on: &'static [&'static str],
    pub routes: fn(Router<Arc<AppState>>) -> Router<Arc<AppState>>,
    pub start: fn(Arc<AppState>, CancellationToken) -> tokio::task::JoinHandle<()>,
}

fn compiled() -> &'static [PluginSpec] {
    &[probe::SPEC, usage::SPEC, scheduler::SPEC]
}

const MIGRATED: &[&str] = &["usage", "scheduler"];

pub(crate) fn advertised_features(features: Features) -> Vec<&'static str> {
    let compiled = compiled();
    features
        .ids()
        .into_iter()
        .filter(|id| !MIGRATED.contains(id) || compiled.iter().any(|plugin| plugin.id == *id))
        .collect()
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
    let mut enabled = BTreeSet::new();
    for plugin in compiled {
        if Features::IDS.contains(&plugin.id) && features.enabled(plugin.id) {
            enabled.insert(plugin.id);
        }
    }
    for id in requested {
        if !enabled.insert(id.as_str()) {
            return Err(format!("插件标识重复：{id}").into());
        }
        if Features::IDS.contains(&id.as_str()) {
            if !features.enabled(id) {
                return Err(format!("配置启用了未打开的功能 {id}").into());
            }
            continue;
        }
        if !compiled.iter().any(|plugin| plugin.id == id) {
            return Err(format!("启用了未构建的插件 {id}").into());
        }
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

pub(crate) fn mount(
    mut router: Router<Arc<AppState>>,
    plugins: &[&PluginSpec],
) -> Router<Arc<AppState>> {
    for plugin in plugins {
        router = (plugin.routes)(router);
    }
    router
}

impl PluginHost {
    pub(crate) fn start(
        state: Arc<AppState>,
        plugins: &[&PluginSpec],
        shutdown: CancellationToken,
    ) -> Self {
        let tasks = plugins
            .iter()
            .map(|plugin| (plugin.start)(state.clone(), shutdown.clone()))
            .collect();
        Self { shutdown, tasks }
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
                if ids.iter().any(|seen| seen == id) {
                    return Err(format!("插件标识重复：{id}").into());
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
    fn empty_request_enables_nothing() {
        let plugins = assemble(Features::minimal(), &[]).unwrap();
        assert!(plugins.is_empty());
    }

    #[test]
    fn usage_feature_enables_compiled_plugin() {
        let mut features = Features::minimal();
        features.usage = true;
        let plugins = assemble(features, &[]).unwrap();
        assert_eq!(
            plugins.iter().map(|plugin| plugin.id).collect::<Vec<_>>(),
            ["usage"]
        );
        assert_eq!(advertised_features(features), vec!["usage"]);
    }

    #[test]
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
