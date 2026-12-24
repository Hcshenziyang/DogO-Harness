//! 每个模型来源披露到模型选择器的范围。文件与其他连接资料一起保存在私有连接目录。
use super::private_file;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Exposures {
    /// 来源标识 → 不进入选择器的模型 ID。未记录时，该来源的全部模型都可以选择。
    pub hidden: BTreeMap<String, BTreeSet<String>>,
    /// 本机 oMLX 等可扫描来源额外加入的模型别名。
    pub extra: BTreeMap<String, Vec<String>>,
}

impl Exposures {
    pub fn load(directory: &Path) -> Result<Self, String> {
        match std::fs::read(directory.join("sources.json")) {
            Ok(data) => serde_json::from_slice(&data)
                .map_err(|_| "模型披露设置损坏，请检查 sources.json".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(_) => Err("模型披露设置不可读".into()),
        }
    }

    pub fn hidden(&self, source: &str, id: &str) -> bool {
        self.hidden.get(source).is_some_and(|set| set.contains(id))
    }

    pub fn extra(&self, source: &str) -> &[String] {
        self.extra.get(source).map_or(&[], Vec::as_slice)
    }

    pub(super) fn save(&self, directory: &Path) -> Result<(), String> {
        private_file(directory, "sources.json", self).map_err(|_| "无法安全保存模型披露设置".into())
    }
}

/// 本机 oMLX 的模型别名直接拼进路由引用，不能含空白、逗号或控制字符。
pub(crate) fn local_alias(alias: &str) -> Option<&str> {
    (!alias.is_empty()
        && alias.len() <= 150
        && !alias
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == ','))
    .then_some(alias)
}
