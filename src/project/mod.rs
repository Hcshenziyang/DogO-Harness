use serde::Serialize;

/// 项目组织跨助手的会话；可选的工作目录供项目会话的内置文件工具使用。
#[derive(Serialize)]
pub(crate) struct Project {
    pub id: i64,
    pub name: String,
    pub workspace_root: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Workspace {
    pub id: i64,
    pub root: String,
}
