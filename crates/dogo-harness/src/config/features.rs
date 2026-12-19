use std::{env, error::Error};

/// 可选产品功能。构建决定代码是否存在，这里只决定本次启动是否启用。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Features {
    pub html_preview: bool,
    pub usage: bool,
    pub monitor: bool,
    pub scheduler: bool,
    pub terminal: bool,
    pub memory: bool,
    pub change_review: bool,
    pub experience: bool,
    pub collaboration: bool,
    pub delivery: bool,
}

impl Default for Features {
    fn default() -> Self {
        Self::minimal()
    }
}

impl Features {
    pub const IDS: [&'static str; 10] = [
        "html_preview",
        "usage",
        "monitor",
        "scheduler",
        "terminal",
        "memory",
        "change_review",
        "experience",
        "collaboration",
        "delivery",
    ];

    pub fn minimal() -> Self {
        Self {
            html_preview: false,
            usage: false,
            monitor: false,
            scheduler: false,
            terminal: false,
            memory: false,
            change_review: false,
            experience: false,
            collaboration: false,
            delivery: false,
        }
    }

    pub fn full() -> Self {
        Self {
            html_preview: true,
            usage: true,
            monitor: true,
            scheduler: true,
            terminal: true,
            memory: true,
            change_review: true,
            experience: true,
            collaboration: true,
            delivery: true,
        }
    }

    /// 启动时解析一次。缺省为最小配置；`DOGO_FEATURES=full` 打开全部可选功能。
    pub fn load() -> Result<Self, Box<dyn Error>> {
        let mut features = match env::var("DOGO_FEATURES") {
            Err(env::VarError::NotPresent) => Self::minimal(),
            Ok(value) => match value.trim() {
                "" | "minimal" | "off" => Self::minimal(),
                "full" | "on" => Self::full(),
                other => {
                    return Err(
                        format!("DOGO_FEATURES 只能是 minimal 或 full，收到 {other}").into(),
                    );
                }
            },
            Err(error) => return Err(format!("DOGO_FEATURES: {error}").into()),
        };
        for id in Self::IDS {
            if let Some(enabled) = flag(id)? {
                features.set(id, enabled);
            }
        }
        Ok(features)
    }

    pub fn enabled(self, id: &str) -> bool {
        match id {
            "html_preview" => self.html_preview,
            "usage" => self.usage,
            "monitor" => self.monitor,
            "scheduler" => self.scheduler,
            "terminal" => self.terminal,
            "memory" => self.memory,
            "change_review" => self.change_review,
            "experience" => self.experience,
            "collaboration" => self.collaboration,
            "delivery" => self.delivery,
            _ => false,
        }
    }

    pub fn ids(self) -> Vec<&'static str> {
        Self::IDS
            .into_iter()
            .filter(|id| self.enabled(id))
            .collect()
    }

    fn set(&mut self, id: &str, enabled: bool) {
        match id {
            "html_preview" => self.html_preview = enabled,
            "usage" => self.usage = enabled,
            "monitor" => self.monitor = enabled,
            "scheduler" => self.scheduler = enabled,
            "terminal" => self.terminal = enabled,
            "memory" => self.memory = enabled,
            "change_review" => self.change_review = enabled,
            "experience" => self.experience = enabled,
            "collaboration" => self.collaboration = enabled,
            "delivery" => self.delivery = enabled,
            _ => {}
        }
    }
}

fn flag(id: &str) -> Result<Option<bool>, Box<dyn Error>> {
    let key = format!("DOGO_FEATURE_{}", id.to_ascii_uppercase());
    match env::var(&key) {
        Err(env::VarError::NotPresent) => Ok(None),
        Ok(value) => match value.trim() {
            "1" | "true" | "on" | "yes" => Ok(Some(true)),
            "0" | "false" | "off" | "no" => Ok(Some(false)),
            other => Err(format!("{key} 只能是开关值，收到 {other}").into()),
        },
        Err(error) => Err(format!("{key}: {error}").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::Features;

    #[test]
    fn ids_follow_enabled_flags() {
        assert!(Features::minimal().ids().is_empty());
        assert_eq!(Features::full().ids(), Features::IDS);
        let mut features = Features::minimal();
        features.usage = true;
        assert_eq!(features.ids(), vec!["usage"]);
        assert!(features.enabled("usage"));
        assert!(!features.enabled("scheduler"));
    }
}
