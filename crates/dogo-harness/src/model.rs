//! 稳定模型引用与路由能力。
//! 同名模型可以来自不同连接，先解析路由，再看上游模型名。
pub type ReasoningCapabilities = (Vec<String>, String);
pub type ReasoningCatalog = std::collections::HashMap<String, ReasoningCapabilities>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelRef<'a> {
    Default(&'a str),
    Gateway(&'a str),
    Omlx(&'a str),
    ChatGpt(&'a str),
    Grok(&'a str),
    Cli(&'a str),
}

impl<'a> ModelRef<'a> {
    pub fn parse(id: &'a str) -> Self {
        match id.split_once('/') {
            Some(("gateway", rest)) => Self::Gateway(rest),
            Some(("omlx", name)) => Self::Omlx(name),
            Some(("chatgpt", name)) => Self::ChatGpt(name),
            Some(("grok", name)) => Self::Grok(name),
            Some(("cli", name)) => Self::Cli(name),
            // 默认网关允许上游自带命名空间，例如 vendor/model。
            _ => Self::Default(id),
        }
    }

    /// 与设置面板的来源 ID 一致。同一连接的不同上游模型共用并发名额。
    pub(crate) fn source_id(self) -> String {
        match self {
            Self::Default(_) => "gateway".into(),
            Self::Gateway(rest) => {
                format!("gateway:{}", rest.split('/').next().unwrap_or_default())
            }
            Self::Omlx(_) => "omlx".into(),
            Self::ChatGpt(_) => "chatgpt".into(),
            Self::Grok(_) => "grok".into(),
            Self::Cli(rest) => format!("cli:{}", rest.split('/').next().unwrap_or_default()),
        }
    }

    pub fn external_process(self) -> bool {
        matches!(self, Self::Cli(_))
    }

    pub fn supports_tools(self) -> bool {
        !self.external_process()
    }

    /// 只对明确未发出工具调用的空答和截断开放补救。重试遵循当前交付或审查规则。
    pub fn retry_incomplete(self) -> bool {
        matches!(self, Self::Omlx(_))
    }
}

#[cfg(test)]
mod tests {
    use super::ModelRef;

    #[test]
    fn concurrency_uses_the_connection_not_the_model_name() {
        for (model, source) in [
            ("vendor/model", "gateway"),
            ("gateway/work/vendor/model", "gateway:work"),
            ("gateway/other/model", "gateway:other"),
            ("omlx/model", "omlx"),
            ("chatgpt/model", "chatgpt"),
            ("grok/model", "grok"),
            ("cli/workbuddy", "cli:workbuddy"),
            ("cli/workbuddy/vendor/model", "cli:workbuddy"),
        ] {
            assert_eq!(ModelRef::parse(model).source_id(), source);
        }
    }

    #[test]
    fn route_controls_tool_support_and_retry() {
        let local = ModelRef::parse("omlx/Qwen");
        let remote = ModelRef::parse("gateway/work/Qwen");
        assert!(local.retry_incomplete());
        assert!(!remote.retry_incomplete());
        let workbuddy = ModelRef::parse("cli/workbuddy/deepseek-v4.1-flash");
        assert!(workbuddy.external_process() && !workbuddy.supports_tools());
        assert!(ModelRef::parse("grok/grok").supports_tools());
        assert_eq!(
            ModelRef::parse("vendor/model"),
            ModelRef::Default("vendor/model")
        );
    }
}
