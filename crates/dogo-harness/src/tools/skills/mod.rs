//! 只在宿主选择可读技能目录。解析、版本与依赖检查由 dogo-skills 负责。
mod library;

use crate::agent::{Policy, Preferences, SkillMode};
use dogo_skills::Library as _;
use std::collections::BTreeMap;

pub(super) use dogo_skills::Available;
pub use dogo_skills::{Change, catalog, change};
pub use library::Library;

pub(super) fn discover(
    project: Option<&str>,
    global: Option<&Library>,
    prefs: &Preferences,
) -> BTreeMap<String, Available> {
    let mut found = BTreeMap::new();
    if prefs.skill_mode == SkillMode::Off {
        return found;
    }
    let mut add = |library: &Library, prefix: &str| {
        if let Ok(sources) = library.scan() {
            found.extend(dogo_skills::discover(sources, prefix, |name| {
                prefs.permits_skill(name)
            }));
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
