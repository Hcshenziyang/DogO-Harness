use std::{env, error::Error};
#[derive(Clone, Copy, Debug, Default)]
pub struct Features {
    pub compression: bool,
}
impl Features {
    pub const IDS: &'static [&'static str] = &["compression"];
    pub fn minimal() -> Self {
        Self::default()
    }
    pub fn full() -> Self {
        Self { compression: true }
    }
    pub fn enabled(self, id: &str) -> bool {
        id == "compression" && self.compression
    }
    pub fn ids(self) -> Vec<&'static str> {
        Self::IDS
            .iter()
            .copied()
            .filter(|id| self.enabled(id))
            .collect()
    }
    pub fn load() -> Result<Self, Box<dyn Error>> {
        let mut features = match env::var("DOGO_FEATURES") {
            Err(env::VarError::NotPresent) => Self {
                compression: cfg!(feature = "compression"),
            },
            Ok(v) => match v.trim() {
                "minimal" | "off" => Self::minimal(),
                "full" | "on" => Self::full(),
                "" => Self {
                    compression: cfg!(feature = "compression"),
                },
                _ => return Err("DOGO_FEATURES 只接受 minimal 或 full".into()),
            },
            Err(e) => return Err(e.into()),
        };
        if let Some(enabled) = flag("compression")? {
            features.compression = enabled;
        }
        Ok(features)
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
