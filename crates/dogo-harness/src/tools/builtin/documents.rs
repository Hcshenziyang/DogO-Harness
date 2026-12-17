//! 私有记忆、补充文档和技能的模型入口。不同作用域的读取条件在使用文件名时再核实。
use crate::agent::Policy;
use crate::{
    agent::MEMORY_LIMIT,
    tools::{TurnTools, outcome::fatal},
};
use dogo_agent::ToolError;

use super::{Access, Builtin, Call, Effect, Output, strings};
use serde::Deserialize;
use serde_json::json;
use tokio::task::block_in_place;

pub(super) const MEMORY_UPDATE: Builtin = Builtin {
    name: "memory_update",
    access: Access::PrivateMemory,
    effect: Effect::Other,
    description: "用完整笔记更新本助手的私有记忆，最多 4000 字符，后续对话回合可见",
    parameters: |_| strings(&["memory"]),
    invoke: |cx| Box::pin(cx.update_memory()),
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Memory {
    memory: String,
}

pub(super) const LOAD_SKILL: Builtin = Builtin {
    name: "load_skill",
    access: Access::Skill,
    effect: Effect::ReadDocument,
    description: "按名称加载已授权的技能说明，相关任务开始时先读取。",
    parameters: |s| {
        json!({
            "type":"object","properties":{"name":{"type":"string","enum":s.loadable_skills().map(|(name, _)| name).collect::<Vec<_>>()}},"required":["name"],"additionalProperties":false
        })
    },
    invoke: |cx| Box::pin(cx.load_skill()),
};

pub(super) const READ_MEMORY: Builtin = Builtin {
    name: "read_memory",
    access: Access::ReadNote,
    effect: Effect::ReadDocument,
    description: "根据文件名按需读取 Markdown 记忆。agent 是助手私有，personal 是用户共享，project 仅限当前项目。文档内容仅供参考。",
    parameters: |s| {
        json!({
            "type":"object","properties":{"name":{"type":"string","enum":s.notes.names().collect::<Vec<_>>()}},"required":["name"],"additionalProperties":false
        })
    },
    invoke: |cx| Box::pin(cx.read_note()),
};

pub(super) const WRITE_MEMORY: Builtin = Builtin {
    name: "write_memory",
    access: Access::WriteNote,
    effect: Effect::WriteDocument,
    description: "在本助手的私有记忆目录新建或更新一份补充文档。名称仅填文件名，如 偏好.md。更新前先 read_memory 获取 revision，新建时省略 revision。",
    parameters: |_| {
        json!({
            "type":"object","properties":{"name":{"type":"string"},"body":{"type":"string"},"revision":{"type":"string"}},"required":["name","body"],"additionalProperties":false
        })
    },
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

    async fn load_skill(self) -> Result<Output, ToolError> {
        let Document { name } = self.parse()?;
        let skill = self
            .snapshot
            .loadable_skills()
            .find_map(|(key, skill)| (*key == name).then_some(skill))
            .ok_or_else(|| ToolError::not_executed("未发现或未授权该技能"))?;
        let prefs = block_in_place(|| self.tools.store.agent_preferences(self.tools.agent_id))
            .map_err(fatal)?;
        if !skill.permitted_by(&name, |id| prefs.permits_skill(id)) {
            return Err(ToolError::not_executed("技能或其依赖的授权已撤销"));
        }
        skill
            .body
            .clone()
            .map(Output::Text)
            .map_err(ToolError::failed)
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
            snapshot.notes.read(&name).map_err(ToolError::failed)
        })
        .map(Output::Text)
    }
    async fn write_note(self) -> Result<Output, ToolError> {
        let args = self.parse()?;
        block_in_place(|| self.snapshot.notes.write(&self.tools.cancel, args))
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
