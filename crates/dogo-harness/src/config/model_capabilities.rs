//! Project-owned fallback rules. Upstream results are cached separately.
use crate::model::{ModelRef, ReasoningCapabilities};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

// 由规则所属模块为模型引用提供默认值，模型标识层无需依赖配置读写。
impl ModelRef<'_> {
    pub fn capabilities(self) -> ReasoningCapabilities {
        ModelCapabilities::bundled_reasoning(self)
    }
}

const FILE: &str = "model-capabilities.json";
const DEFAULT_RULES: &str = include_str!("../../../../model-capabilities.json");
const MAX_BYTES: u64 = 128 * 1024;

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Source {
    Api,
    Chatgpt,
    Grok,
    Omlx,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    sources: Vec<Source>,
    #[serde(rename = "match")]
    patterns: Vec<String>,
    efforts: Vec<String>,
    #[serde(default)]
    default_effort: String,
}

impl Rule {
    fn valid(&self) -> bool {
        !self.sources.is_empty()
            && !self.patterns.is_empty()
            && self.patterns.iter().all(|pattern| {
                let inner = pattern.trim_matches('*');
                !inner.is_empty()
                    && pattern.len() <= 152
                    && !pattern.starts_with("**")
                    && !pattern.ends_with("**")
                    && !inner.contains('*')
                    && !inner.chars().any(|c| c.is_whitespace() || c.is_control())
            })
            && self
                .efforts
                .iter()
                .all(|effort| valid_effort(effort) && *effort == effort.to_ascii_lowercase())
            && self.efforts.iter().collect::<BTreeSet<_>>().len() == self.efforts.len()
            && (self.default_effort.is_empty() || self.efforts.contains(&self.default_effort))
    }

    fn matches(&self, source: Source, name: &str) -> bool {
        self.sources.contains(&source)
            && self.patterns.iter().any(|pattern| {
                let candidate = if pattern.contains('/') {
                    name
                } else {
                    name.rsplit('/').next().unwrap_or(name)
                };
                let key = pattern.trim_matches('*').to_ascii_lowercase();
                match (pattern.starts_with('*'), pattern.ends_with('*')) {
                    (true, true) => candidate.contains(&key),
                    (true, false) => candidate.ends_with(&key),
                    (false, true) => candidate.starts_with(&key),
                    (false, false) => candidate == key,
                }
            })
    }
}

pub(crate) fn valid_effort(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 16
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(crate) struct ModelCapabilities {
    path: PathBuf,
    rules: Vec<Rule>,
    warning: Option<String>,
}

impl ModelCapabilities {
    pub fn load() -> io::Result<Self> {
        let cwd = std::env::current_dir()?;
        let path = std::env::var_os("DOGO_MODEL_CAPABILITIES")
            .filter(|value| !value.is_empty())
            .map_or_else(|| cwd.join(FILE), |value| cwd.join(value));
        let mut config = Self {
            path,
            rules: Self::defaults(),
            warning: None,
        };
        let _ = config.reload();
        Ok(config)
    }

    fn parse(content: &[u8]) -> Result<Vec<Rule>, String> {
        let rules: Vec<Rule> = serde_json::from_slice(content)
            .map_err(|error| format!("模型能力配置 JSON 无效：{error}"))?;
        for (index, rule) in rules.iter().enumerate() {
            if !rule.valid() {
                return Err(format!(
                    "模型能力配置第 {} 条无效：请检查来源、匹配规则和 effort",
                    index + 1
                ));
            }
        }
        Ok(rules)
    }

    fn defaults() -> Vec<Rule> {
        Self::parse(DEFAULT_RULES.as_bytes()).unwrap_or_default()
    }

    fn read_text(path: &Path) -> Result<Option<String>, String> {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Err("模型能力配置必须是普通文件，不能是符号链接".into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("无法读取模型能力配置：{error}")),
        }
        let mut content = Vec::new();
        File::open(path)
            .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut content))
            .map_err(|error| format!("无法读取模型能力配置：{error}"))?;
        if content.len() as u64 > MAX_BYTES {
            return Err("模型能力配置不能超过 128 KiB".into());
        }
        String::from_utf8(content)
            .map(Some)
            .map_err(|_| "模型能力配置必须使用 UTF-8 编码".into())
    }

    pub fn view(&self) -> Value {
        json!({"path": self.path.to_string_lossy(), "warning": self.warning, "rules": self.rules.len()})
    }

    /// 打开时不创建文件，也能编辑语法有误的 UTF-8 草稿。
    pub fn editor(&self) -> Result<Value, String> {
        let content = Self::read_text(&self.path)?;
        Ok(json!({
            "path": self.path.to_string_lossy(),
            "exists": content.is_some(),
            "content": content.as_deref().unwrap_or(DEFAULT_RULES),
        }))
    }

    pub fn save(&mut self, content: &str, original: Option<&str>) -> Result<Value, String> {
        if content.len() as u64 > MAX_BYTES {
            return Err("模型能力配置不能超过 128 KiB".into());
        }
        let rules = Self::parse(content.as_bytes())?;
        if Self::read_text(&self.path)?.as_deref() != original {
            return Err("配置已被其他窗口或程序修改，请重新读取后再保存".into());
        }
        let write = || -> io::Result<()> {
            let (Some(folder), Some(name)) = (self.path.parent(), self.path.file_name()) else {
                return Err(io::Error::other("无效的配置路径"));
            };
            let root = cap_std::fs::Dir::open_ambient_dir(folder, cap_std::ambient_authority())?;
            let mut tmp = cap_tempfile::TempFile::new(&root)?;
            if original.is_some() {
                tmp.as_file()
                    .set_permissions(root.symlink_metadata(name)?.permissions())?;
            }
            tmp.write_all(content.as_bytes())?;
            tmp.as_file().sync_all()?;
            tmp.replace(name)
        };
        write().map_err(|error| format!("无法保存模型能力配置：{error}"))?;
        self.rules = rules;
        self.warning = None;
        Ok(self.view())
    }

    /// 解析失败保留上一次成功加载的规则；删除文件则恢复随应用发布的默认值。
    pub fn reload(&mut self) -> Result<Value, String> {
        let rules = Self::read_text(&self.path)
            .and_then(|content| content.map(|text| Self::parse(text.as_bytes())).transpose());
        match rules {
            Ok(rules) => {
                self.rules = rules.unwrap_or_else(Self::defaults);
                self.warning = None;
                Ok(self.view())
            }
            Err(error) => {
                self.warning = Some(error.clone());
                Err(error)
            }
        }
    }

    pub fn reasoning(&self, model: ModelRef<'_>) -> Option<ReasoningCapabilities> {
        Self::lookup(&self.rules, model)
    }

    pub fn bundled_reasoning(model: ModelRef<'_>) -> ReasoningCapabilities {
        static RULES: std::sync::OnceLock<Vec<Rule>> = std::sync::OnceLock::new();
        Self::lookup(RULES.get_or_init(Self::defaults), model).unwrap_or_default()
    }

    fn lookup(rules: &[Rule], model: ModelRef<'_>) -> Option<ReasoningCapabilities> {
        let (source, name) = match model {
            ModelRef::Default(name) => (Source::Api, name),
            ModelRef::Gateway(reference) => (Source::Api, reference.split_once('/')?.1),
            ModelRef::ChatGpt(name) => (Source::Chatgpt, name),
            ModelRef::Grok(name) => (Source::Grok, name),
            ModelRef::Omlx(name) => (Source::Omlx, name),
            ModelRef::Cli(_) => return None,
        };
        let name = name.to_ascii_lowercase();
        rules
            .iter()
            .find(|rule| rule.matches(source, &name))
            .map(|rule| (rule.efforts.clone(), rule.default_effort.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_rules_match_names_without_crossing_source_boundaries() {
        let config = ModelCapabilities {
            path: PathBuf::new(),
            rules: ModelCapabilities::defaults(),
            warning: None,
        };
        let get = |id| {
            config
                .reasoning(ModelRef::parse(id))
                .map(|(levels, _)| levels)
        };
        for id in [
            "gpt-6.2-sol",
            "gateway/custom/openai/GPT-6.2-Sol",
            "chatgpt/gpt-6.2-sol",
        ] {
            assert_eq!(get(id).unwrap(), ["low", "medium", "high", "xhigh", "max"]);
        }
        assert_eq!(get("omlx/MLX-Qwen").unwrap(), ["off", "on"]);
        assert_eq!(
            get("gateway/custom/gpt-6").unwrap(),
            ["low", "medium", "high"]
        );
        assert!(get("gateway/custom/Qwen").is_none());
        assert!(get("cli/grok/gpt-6.2-sol").is_none());
    }

    #[test]
    fn validation_and_first_match_support_new_model_names() {
        let rules = ModelCapabilities::parse(br#"[
            {"sources":["api"],"match":["vendor/next"],"efforts":["minimal","high"],"default_effort":"minimal"},
            {"sources":["api"],"match":["next"],"efforts":[]}
        ]"#).unwrap();
        let config = ModelCapabilities {
            path: PathBuf::new(),
            rules,
            warning: None,
        };
        assert_eq!(
            config
                .reasoning(ModelRef::parse("gateway/test/vendor/Next"))
                .unwrap(),
            (vec!["minimal".into(), "high".into()], "minimal".into())
        );
        assert_eq!(
            config.reasoning(ModelRef::parse("gateway/test/other/next")),
            Some((vec![], String::new()))
        );
        assert!(
            ModelCapabilities::parse(
                br#"[
            {"sources":["api"],"match":["new"],"efforts":["low"],"default_effort":"high"}
        ]"#
            )
            .is_err()
        );
    }
}
