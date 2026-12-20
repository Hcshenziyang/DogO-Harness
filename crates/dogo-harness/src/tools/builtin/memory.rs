//! 记忆工具接入宿主路由。只允许访问快照中授权的名称，执行时再次检查当前权限。
use crate::{
    agent::MEMORY_LIMIT,
    tools::{TurnTools, outcome::fatal},
};
use dogo_agent::ToolError;
use dogo_memory::model;

use super::{Access, Builtin, Call, Effect, Output, strings};
use serde::Deserialize;
use tokio::task::block_in_place;

pub(super) const MEMORY_UPDATE: Builtin = Builtin {
    name: "memory_update",
    access: Access::PrivateMemory,
    effect: Effect::Other,
    description: model::UPDATE,
    parameters: |_| strings(&["memory"]),
    invoke: |cx| Box::pin(cx.update_memory()),
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Memory {
    memory: String,
}

pub(super) const READ_MEMORY: Builtin = Builtin {
    name: "read_memory",
    access: Access::ReadNote,
    effect: Effect::ReadDocument,
    description: model::READ,
    parameters: |s| model::read_parameters(s.notes.files.names()),
    invoke: |cx| Box::pin(cx.read_note()),
};

pub(super) const WRITE_MEMORY: Builtin = Builtin {
    name: "write_memory",
    access: Access::WriteNote,
    effect: Effect::WriteDocument,
    description: model::WRITE,
    parameters: |_| model::write_parameters(),
    invoke: |cx| Box::pin(cx.write_note()),
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    name: String,
}

impl Call<'_> {
    async fn update_memory(self) -> Result<Output, ToolError> {
        let Memory { memory } = self.parse()?;
        self.tools.update_memory(memory).map(Output::Text)
    }

    async fn read_note(self) -> Result<Output, ToolError> {
        let Document { name } = self.parse()?;
        let tools = self.tools;
        let snapshot = self.snapshot;
        block_in_place(|| {
            let prefs = tools
                .store
                .agent_preferences(tools.agent_id)
                .map_err(fatal)?;
            if name.starts_with("personal/") && !prefs.personal_notes {
                return Err(ToolError::not_executed("个人记忆授权已撤销"));
            }
            if name.starts_with("project/")
                && (!prefs.project_notes
                    || !tools.attached().map_err(fatal)?
                    || !tools.effective_policy().map_err(fatal)?.read_file)
            {
                return Err(ToolError::not_executed("项目记忆授权已撤销"));
            }
            snapshot.notes.files.read(&name).map_err(ToolError::failed)
        })
        .map(Output::Text)
    }
    async fn write_note(self) -> Result<Output, ToolError> {
        let args = self.parse()?;
        block_in_place(|| self.snapshot.notes.files.write(&self.tools.cancel, args))
            .map(Output::Text)
            .map_err(ToolError::failed)
    }
}

impl TurnTools {
    fn update_memory(&self, memory: String) -> Result<String, ToolError> {
        if memory.chars().count() > MEMORY_LIMIT {
            return Err(ToolError::not_executed("私有记忆最多可保存 4000 个字符"));
        }
        block_in_place(|| {
            let mut previous = self.memory.lock().unwrap();
            if !self
                .store
                .update_memory(self.agent_id, &previous, &memory)
                .map_err(fatal)?
            {
                return Err(ToolError::failed(
                    "私有记忆已被其他回合或用户修改，请在下一回合读取最新笔记后再更新",
                ));
            }
            *previous = memory;
            Ok("已保存私有记忆".into())
        })
    }
}

impl crate::tools::ToolSnapshot {
    /// 只取宿主按本轮授权筛选的材料，后续仍由上下文组装统一计入预算。
    pub(crate) fn append_notes(
        &self,
        store: &crate::store::SqliteStore,
        instructions: &mut String,
    ) -> rusqlite::Result<()> {
        if self.notes.personal {
            model::append_personal(instructions, &store.personal_memory()?);
        }
        if let Some(id) = self.notes.project {
            let note = store.notebook(id)?;
            if let Some(body) = note["body"].as_str() {
                model::append_project(instructions, body);
            }
        }
        Ok(())
    }
}
