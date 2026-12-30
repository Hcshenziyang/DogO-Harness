use std::{env, error::Error};
#[derive(Clone, Copy, Debug, Default)]
pub struct Features {
    pub compression: bool,
    pub greeting: bool,
    pub scheduler: bool,
    pub knowledge_sync: bool,
}
impl Features {
    pub const IDS: &'static [&'static str] =
        &["compression", "greeting", "scheduler", "knowledge-sync"];
    pub fn minimal() -> Self {
        Self::default()
    }
    pub fn full() -> Self {
        Self {
            compression: true,
            greeting: true,
            scheduler: true,
            knowledge_sync: cfg!(feature = "knowledge-sync"),
        }
    }
    pub fn enabled(self, id: &str) -> bool {
        match id {
            "compression" => self.compression,
            "greeting" => self.greeting,
            "scheduler" => self.scheduler,
            "knowledge-sync" => self.knowledge_sync,
            _ => false,
        }
    }
    pub fn ids(self) -> Vec<&'static str> {
        Self::IDS
            .iter()
            .copied()
            .filter(|id| self.enabled(id))
            .collect()
    }
    fn built() -> Self {
        Self {
            compression: cfg!(feature = "compression"),
            greeting: cfg!(feature = "triggers"),
            scheduler: cfg!(feature = "triggers"),
            knowledge_sync: cfg!(feature = "knowledge-sync"),
        }
    }
    pub fn load() -> Result<Self, Box<dyn Error>> {
        let mut features = match env::var("DOGO_FEATURES") {
            Err(env::VarError::NotPresent) => Self::built(),
            Ok(v) => match v.trim() {
                "minimal" | "off" => Self::minimal(),
                "full" | "on" => Self::full(),
                "" => Self::built(),
                _ => return Err("DOGO_FEATURES 只接受 minimal 或 full".into()),
            },
            Err(e) => return Err(e.into()),
        };
        if let Some(enabled) = flag("compression")? {
            features.compression = enabled;
        }
        if let Some(enabled) = flag("greeting")? {
            features.greeting = enabled;
        }
        if let Some(enabled) = flag("scheduler")? {
            features.scheduler = enabled;
        }
        if let Some(value) = flag("knowledge_sync")? {
            features.knowledge_sync = value;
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
