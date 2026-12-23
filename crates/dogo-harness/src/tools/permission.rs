//! 桌面端在提交时确定本轮模式，执行中也可切换。旧调用方不传模式，沿用原有授权规则。
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    ReadOnly,
    Manual,
    Workspace,
    Full,
}

/// 本轮可热切换的模式。提交后保持同一个信号，执行中的切换对后续每一步生效；
/// 已经发出的操作不追溯。不传模式时沿用提交前读出的授权规则。
#[derive(Clone, Default)]
pub(crate) struct LivePermissionMode(std::sync::Arc<std::sync::atomic::AtomicU8>);

impl LivePermissionMode {
    pub(crate) fn new(mode: PermissionMode) -> Self {
        Self(std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
            mode.discriminant(),
        )))
    }

    /// 只改写当前信号，不影响提交时读出的其他回合。
    pub(crate) fn set(&self, mode: PermissionMode) {
        self.0
            .store(mode.discriminant(), std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn get(&self) -> PermissionMode {
        match self.0.load(std::sync::atomic::Ordering::SeqCst) {
            0 => PermissionMode::ReadOnly,
            1 => PermissionMode::Manual,
            2 => PermissionMode::Workspace,
            _ => PermissionMode::Full,
        }
    }
}

impl PermissionMode {
    fn discriminant(self) -> u8 {
        match self {
            Self::ReadOnly => 0,
            Self::Manual => 1,
            Self::Workspace => 2,
            Self::Full => 3,
        }
    }
}
