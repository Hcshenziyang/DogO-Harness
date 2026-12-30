//! 只在宿主选择可读技能目录。解析、版本与依赖检查由 dogo-skills 负责。
mod library;

use crate::agent::{Policy, Preferences, SkillMode};
use dogo_skills::Library as _;
use std::collections::BTreeMap;

pub(super) use dogo_skills::Available;
pub use dogo_skills::{Change, catalog, change};
pub use library::Library;

#[derive(Default)]
pub(super) struct Discovery {
    pub skills: BTreeMap<String, Available>,
    pub descriptions: BTreeMap<String, String>,
}

/// 调度目录仅使用显式元数据。一般技能目录可能以正文中的标题代替描述，不能直接转发。
fn metadata(body: &str) -> String {
    let description = body
        .strip_prefix("---\n")
        .and_then(|s| s.split_once("\n---"))
        .and_then(|(header, _)| {
            header
                .lines()
                .find_map(|line| line.strip_prefix("description:"))
        })
        .unwrap_or_default();
    super::catalog_purpose(description)
}

pub(super) fn discover(
    project: Option<&str>,
    global: Option<&Library>,
    prefs: &Preferences,
    current: &Preferences,
) -> Discovery {
    let mut found = Discovery::default();
    if prefs.skill_mode == SkillMode::Off {
        return found;
    }
    let mut add = |library: &Library, prefix: &str| {
        if let Ok(sources) = library.scan() {
            let allowed = |name: &str| prefs.permits_skill(name) && current.permits_skill(name);
            // 依赖缺失时仍可报告已授权的根技能不可用，不返回未授权依赖名称或诊断原文。
            for (name, source) in &sources {
                let name = format!("{prefix}{name}");
                if allowed(&name) {
                    found.descriptions.insert(name, metadata(&source.body));
                }
            }
            found
                .skills
                .extend(dogo_skills::discover(sources, prefix, allowed));
        }
    };
    if let Some(root) = project {
        add(&Library::project(root.to_owned()), "");
    }
    if prefs.skills.iter().any(|s| s.starts_with("global/"))
        && let Some(global) = global
    {
        add(global, "global/");
    }
    found
}
