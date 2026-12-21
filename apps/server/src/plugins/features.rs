use std::{env, error::Error};

// 一个字段同时决定配置名、环境变量和客户端能力标识，避免多份列表漂移。
macro_rules! product_features {
    ($($name:ident),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct Features {
            $(pub $name: bool,)+
        }

        impl Features {
            pub const IDS: &'static [&'static str] = &[$(stringify!($name)),+];

            pub fn minimal() -> Self { Self::default() }

            pub fn full() -> Self {
                let mut all = Self { $($name: true,)+ };
                all.vision = cfg!(target_os = "macos");
                all
            }

            pub fn enabled(self, id: &str) -> bool {
                match id {
                    $(stringify!($name) => self.$name,)+
                    _ => false,
                }
            }

            fn apply_overrides(&mut self) -> Result<(), Box<dyn Error>> {
                $(if let Some(enabled) = flag(stringify!($name))? { self.$name = enabled; })+
                Ok(())
            }
        }
    };
}

product_features!(
    vision,
    html_preview,
    usage,
    monitor,
    scheduler,
    terminal,
    memory,
    change_review,
    experience,
    collaboration,
    delivery,
);

impl Features {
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
        features.apply_overrides()?;
        Ok(features)
    }

    pub fn ids(self) -> Vec<&'static str> {
        Self::IDS
            .iter()
            .copied()
            .filter(|id| self.enabled(id))
            .collect()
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
        assert_eq!(
            Features::full().ids(),
            Features::IDS
                .iter()
                .copied()
                .filter(|id| *id != "vision" || cfg!(target_os = "macos"))
                .collect::<Vec<_>>()
        );
        let mut features = Features::minimal();
        features.usage = true;
        assert_eq!(features.ids(), vec!["usage"]);
        assert!(features.enabled("usage"));
        assert!(!features.enabled("scheduler"));
    }
}
