//! 权限模式按可自动执行的范围从严到宽排序。
#[derive(
    Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    ReadOnly,
    Manual,
    Workspace,
    Full,
}

/// 本轮可热切换的模式。提交后保持同一个信号，执行中的切换对后续每一步生效；
/// 已经发出的操作不追溯。不传模式时沿用提交前读出的授权规则。
#[derive(Clone)]
pub(crate) struct LivePermissionMode(std::sync::Arc<std::sync::atomic::AtomicU8>);

impl Default for LivePermissionMode {
    fn default() -> Self {
        // 首次桌面同步前也要共享信号。未设置模式时仍使用工具基础授权。
        Self(std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
            u8::MAX,
        )))
    }
}

impl LivePermissionMode {
    pub(crate) fn new(mode: PermissionMode) -> Self {
        Self(std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
            mode as u8,
        )))
    }

    /// 只改写当前信号，不影响提交时读出的其他回合。
    pub(crate) fn set(&self, mode: PermissionMode) {
        self.0
            .store(mode as u8, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn current(&self) -> Option<PermissionMode> {
        Some(match self.0.load(std::sync::atomic::Ordering::SeqCst) {
            u8::MAX => return None,
            0 => PermissionMode::ReadOnly,
            1 => PermissionMode::Manual,
            2 => PermissionMode::Workspace,
            3 => PermissionMode::Full,
            _ => PermissionMode::ReadOnly,
        })
    }
}

/// 调度器仅能收窄本上下文。排队、审批以及桌面领取期间保留主权限的实时信号。
#[derive(Clone, Default)]
pub(super) struct Permissions {
    pub main: Option<LivePermissionMode>,
    pub limit: Option<PermissionMode>,
}

impl Permissions {
    pub fn effective(&self) -> Option<PermissionMode> {
        let main = self.main.as_ref().and_then(LivePermissionMode::current);
        match self.limit {
            None => main,
            Some(limit) => intersect(main, Some(limit)),
        }
    }

    /// 升权不能追溯放行旧调用，降权对待执行操作立即生效。
    pub fn for_snapshot(&self, snapshot: Option<PermissionMode>) -> Option<PermissionMode> {
        intersect(self.effective(), snapshot)
    }
}

fn intersect(a: Option<PermissionMode>, b: Option<PermissionMode>) -> Option<PermissionMode> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        // 未指定模式时使用基础授权。仅允许进一步限制，不能因此启用自动执行。
        (mode, None) | (None, mode) => mode.filter(|m| *m <= PermissionMode::Manual),
    }
}

impl PermissionMode {
    pub(crate) fn restrict(self, submitted: Option<Self>) -> Option<Self> {
        intersect(Some(self), submitted)
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Manual => "manual",
            Self::Workspace => "workspace",
            Self::Full => "full",
        }
    }
}
