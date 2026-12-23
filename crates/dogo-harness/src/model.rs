//! 稳定模型引用与内置能力。
//! 同名模型可以来自不同连接，先解析路由，再看上游模型名。
pub type ReasoningCapabilities = (Vec<&'static str>, &'static str);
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

    pub fn external_process(self) -> bool {
        matches!(self, Self::Cli(_))
    }

    pub fn supports_tools(self) -> bool {
        !self.external_process()
    }

    pub fn compact_reads(self) -> bool {
        matches!(self, Self::Omlx(_))
    }

    /// 只对明确未发出工具调用的空答和截断开放补救。重试遵循当前交付或审查规则。
    pub fn retry_incomplete(self) -> bool {
        matches!(self, Self::Omlx(_))
    }

    pub fn capabilities(self) -> (Vec<&'static str>, &'static str) {
        (self.efforts().to_vec(), self.builtin_default())
    }
    pub fn efforts(self) -> &'static [&'static str] {
        let reference = match self {
            Self::Default(id)
            | Self::Gateway(id)
            | Self::Omlx(id)
            | Self::ChatGpt(id)
            | Self::Grok(id) => id,
            // CLI 仅接收模型名，不继承同名 HTTP 模型的思考档位。
            Self::Cli(_) => return &[],
        };
        let name = reference
            .rsplit('/')
            .next()
            .unwrap_or(reference)
            .to_ascii_lowercase();
        match self {
            Self::Omlx(_) if name.contains("qwen") => &["off", "on"],
            Self::Omlx(_) => &[],
            _ if name.starts_with("deepseek-") => &["off", "low", "high", "max"],
            Self::ChatGpt(_) if name.starts_with("gpt-6") || name.starts_with("gpt-5.6") => {
                &["low", "medium", "high", "xhigh", "max"]
            }
            Self::ChatGpt(_) if name.starts_with("gpt-5") => &["low", "medium", "high"],
            _ if name.starts_with("gpt-5") || name.starts_with("gpt-6") => {
                &["low", "medium", "high"]
            }
            _ => &[],
        }
    }
    fn builtin_default(self) -> &'static str {
        match self {
            Self::Default(name) | Self::Gateway(name)
                if name
                    .rsplit('/')
                    .next()
                    .is_some_and(|n| n == "deepseek-flash" || n == "deepseek-v4-pro") =>
            {
                "high"
            }
            Self::ChatGpt(name)
                if name.starts_with("gpt-6.2")
                    || name.starts_with("gpt-6.1")
                    || name.starts_with("gpt-5.6-sol") =>
            {
                "low"
            }
            Self::ChatGpt(name)
                if name == "gpt-6"
                    || name.starts_with("gpt-6.3")
                    || name.starts_with("gpt-6-")
                    || name.starts_with("gpt-5.6-luna")
                    || name.starts_with("gpt-5.6-terra") =>
            {
                "medium"
            }
            _ => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ModelRef;

    #[test]
    fn same_name_does_not_transfer_capabilities_between_connections() {
        let local = ModelRef::parse("omlx/Qwen");
        let remote = ModelRef::parse("gateway/work/Qwen");
        let external = ModelRef::parse("cli/grok");
        assert!(local.compact_reads() && local.retry_incomplete());
        assert!(!remote.compact_reads() && !remote.retry_incomplete());
        assert_eq!(local.efforts(), &["off", "on"]);
        assert!(remote.efforts().is_empty());
        assert!(external.external_process() && !external.supports_tools());
        let workbuddy = ModelRef::parse("cli/workbuddy/deepseek-v4.1-flash");
        assert!(workbuddy.external_process() && !workbuddy.supports_tools());
        assert!(workbuddy.efforts().is_empty());
        assert!(ModelRef::parse("grok/grok").supports_tools());
        assert_eq!(
            ModelRef::parse("vendor/model"),
            ModelRef::Default("vendor/model")
        );
        assert_eq!(
            ModelRef::parse("gateway/a/gpt-5").efforts(),
            ModelRef::parse("chatgpt/gpt-5").efforts()
        );
    }
}
