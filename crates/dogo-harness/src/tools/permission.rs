//! 桌面端在提交时确定本轮模式。旧调用方不传模式，沿用原有授权规则。
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PermissionMode {
    ReadOnly,
    Manual,
    Workspace,
    Full,
}
