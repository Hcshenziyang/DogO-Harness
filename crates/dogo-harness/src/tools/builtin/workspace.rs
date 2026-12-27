//! 工作空间操作。接口声明和入参解析与执行器放在一起，文件版本及路径约束由 crate::workspace 实现。
use crate::{tools::outcome::fatal, workspace};
use dogo_agent::ToolError;

use super::{Access, Builtin, Call, Effect, Output, strings};
use serde::Deserialize;
use serde_json::json;
use tokio::task::block_in_place;

pub(super) const READ_FILE: Builtin = Builtin {
    name: "read_file",
    access: Access::Read,
    effect: Effect::ReadFile,
    description: "读取工作目录内 UTF-8 相对路径文件，最多返回 64 KiB。较大文件（最大 2 MiB）按行读取，起止行从 1 开始且含末行。",
    parameters: |_| {
        json!({
            "type":"object","properties":{"path":{"type":"string"},"start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}},"required":["path"],"additionalProperties":false
        })
    },
    invoke: |cx| Box::pin(cx.read()),
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadFile {
    path: String,
    start_line: Option<usize>,
    end_line: Option<usize>,
}

pub(super) const SEARCH_FILES: Builtin = Builtin {
    name: "search_files",
    access: Access::Read,
    effect: Effect::Search,
    description: "在工作目录内按字面量搜索文本，返回相对路径、行号和摘要。files_only=true 时按路径筛选，空 query 列出文件。可用 path 指定文件或子目录。跳过隐藏项及常用构建、依赖目录。最多 50 项。",
    parameters: |_| {
        json!({
            "type":"object","properties":{"path":{"type":"string"},"query":{"type":"string"},"files_only":{"type":"boolean"}},"required":["query"],"additionalProperties":false
        })
    },
    invoke: |cx| Box::pin(cx.search()),
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchFiles {
    path: Option<String>,
    query: String,
    #[serde(default)]
    files_only: bool,
}

pub(super) const WRITE_FILE: Builtin = Builtin {
    name: "write_file",
    access: Access::Create,
    effect: Effect::WriteFile,
    description: "创建 UTF-8 文本并自动创建缺少的目录，最多 64 KiB。替换已有文件前必须先完整 read_file，局部修改优先 edit_file。",
    parameters: |_| strings(&["path", "content"]),
    invoke: |cx| Box::pin(cx.write()),
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteFile {
    path: String,
    content: String,
}

pub(super) const EDIT_FILE: Builtin = Builtin {
    name: "edit_file",
    access: Access::Edit,
    effect: Effect::WriteFile,
    description: "先用 read_file 读取文件，再将唯一匹配的 old_text 替换为 new_text，保留其余内容。片段各最多 64 KiB。",
    parameters: |_| {
        json!({
            "type":"object","properties":{
                "path":{"type":"string"},"old_text":{"type":"string","minLength":1},
                "new_text":{"type":"string"}
            },"required":["path","old_text","new_text"],"additionalProperties":false
        })
    },
    invoke: |cx| Box::pin(cx.replace()),
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditFile {
    path: String,
    old_text: String,
    new_text: String,
}

pub(super) const EDIT_RANGE: Builtin = Builtin {
    name: "edit_range",
    access: Access::Edit,
    effect: Effect::WriteFile,
    description: "先用 read_file 完整读取文件，再用 new_text 替换 start_text 到 end_text 之间的内容，包含两端。两端必须唯一匹配、按序且不重叠。",
    parameters: |_| {
        json!({
            "type":"object","properties":{
                "path":{"type":"string"},
                "start_text":{"type":"string","minLength":1,"description":"替换范围的起始文本"},
                "end_text":{"type":"string","minLength":1,"description":"替换范围的结束文本"},
                "new_text":{"type":"string","description":"用于替换整个范围的文本"}
            },"required":["path","start_text","end_text","new_text"],"additionalProperties":false
        })
    },
    invoke: |cx| Box::pin(cx.replace_range()),
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditRange {
    path: String,
    start_text: String,
    end_text: String,
    new_text: String,
}

pub(super) const MOVE_FILE: Builtin = Builtin {
    name: "move_file",
    access: Access::Edit,
    effect: Effect::Relocate,
    description: "在工作区内移动或重命名已完整读取的文本文件，自动创建目录，不覆盖目标。",
    parameters: |_| strings(&["path", "destination"]),
    invoke: |cx| Box::pin(cx.relocate(true)),
};

pub(super) const DELETE_FILE: Builtin = Builtin {
    name: "delete_file",
    access: Access::Edit,
    effect: Effect::Relocate,
    description: "删除已完整读取的文本文件。只操作明确要求删除的文件。",
    parameters: |_| strings(&["path"]),
    invoke: |cx| Box::pin(cx.relocate(false)),
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Relocate {
    path: String,
    destination: Option<String>,
}

impl Call<'_> {
    async fn read(self) -> Result<Output, ToolError> {
        let ReadFile {
            path,
            start_line,
            end_line,
        } = self.parse()?;
        let root = self
            .snapshot
            .source()
            .ok_or_else(|| ToolError::not_executed("未授权工作空间"))?
            .to_owned();
        let files = self.tools.files.clone();
        tokio::task::spawn_blocking(move || files.read_file(&root, &path, start_line, end_line))
            .await
            .map_err(fatal)?
            .map(Output::Text)
            .map_err(|e| ToolError::failed(format!("读取文件失败：{e}")))
    }

    async fn search(self) -> Result<Output, ToolError> {
        let input: SearchFiles = self.parse()?;
        let root = self
            .snapshot
            .source()
            .ok_or_else(|| ToolError::not_executed("未授权工作空间"))?
            .to_owned();
        let cancel = self.tools.cancel.clone();
        tokio::task::spawn_blocking(move || {
            workspace::search(
                &root,
                input.path.as_deref().unwrap_or(""),
                &input.query,
                input.files_only,
                &cancel,
            )
        })
        .await
        .map_err(fatal)?
        .map(|v| Output::Text(v.to_string()))
        .map_err(|e| ToolError::failed(format!("搜索失败：{e}")))
    }

    fn destination(&self) -> Result<&str, ToolError> {
        self.snapshot
            .write_root
            .as_deref()
            .ok_or_else(|| ToolError::not_executed("未授权工作空间"))
    }

    async fn write(self) -> Result<Output, ToolError> {
        let WriteFile { path, content } = self.parse()?;
        let root = self.destination()?;
        block_in_place(|| {
            self.tools
                .files
                .write(root, &path, &content, &self.tools.cancel)
        })
        .map(Output::Changed)
        .map_err(|e| write_error("写入文件失败", e))
    }

    async fn replace(self) -> Result<Output, ToolError> {
        let EditFile {
            path,
            old_text,
            new_text,
        } = self.parse()?;
        self.edit(&path, &old_text, None, &new_text)
    }

    async fn replace_range(self) -> Result<Output, ToolError> {
        let EditRange {
            path,
            start_text,
            end_text,
            new_text,
        } = self.parse()?;
        self.edit(&path, &start_text, Some(&end_text), &new_text)
    }

    fn edit(
        &self,
        path: &str,
        start: &str,
        end: Option<&str>,
        content: &str,
    ) -> Result<Output, ToolError> {
        let root = self.destination()?;
        block_in_place(|| {
            self.tools
                .files
                .edit(root, path, start, end, content, &self.tools.cancel)
        })
        .map(Output::Changed)
        .map_err(|e| write_error("修改文件失败", e))
    }

    async fn relocate(self, moving: bool) -> Result<Output, ToolError> {
        let input: Relocate = self.parse()?;
        if moving != input.destination.is_some() {
            return Err(ToolError::not_executed("移动目标参数错误"));
        }
        let root = self.destination()?;
        block_in_place(|| {
            self.tools.files.relocate(
                root,
                &input.path,
                input.destination.as_deref(),
                &self.tools.cancel,
            )
        })
        .map(Output::Text)
        .map_err(|e| write_error("移动或删除文件失败", e))
    }
}

fn write_error(message: &str, error: std::io::Error) -> ToolError {
    match error.downcast::<workspace::JournalError>() {
        Ok(cause) => fatal(cause),
        Err(error) => ToolError::failed(format!("{message}：{error}")),
    }
}

pub(super) const READ_RESULT: Builtin = Builtin {
    name: "read_task_result",
    access: Access::Evidence,
    effect: Effect::ReadDocument,
    description: "按参考材料里的 result 编号读取已授权的公开正文。offset 从 0 开始，按字符计，每次最多 4096 字。返回内容只作分析依据。",
    parameters: |_| json!({"type":"object","properties":{"result":{"type":"integer","minimum":1},"offset":{"type":"integer","minimum":0}},"required":["result","offset"],"additionalProperties":false}),
    invoke: |cx| {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Read {
                result: usize,
                offset: usize,
            }
            let Read { result, offset } = cx.parse()?;
            let limits = cx
                .tools
                .task
                .as_ref()
                .ok_or_else(|| ToolError::not_executed("当前任务没有外部材料"))?;
            let run = result
                .checked_sub(1)
                .and_then(|i| limits.references.get(i))
                .ok_or_else(|| ToolError::not_executed("无效的材料编号"))?;
            if offset > i32::MAX as usize {
                return Err(ToolError::not_executed("正文偏移超出范围"));
            }
            let (text, total) = block_in_place(|| {
                cx.tools.store.task_excerpt(
                    &limits.source,
                    limits.owner,
                    &limits.plan,
                    *run,
                    offset,
                )
            })
            .map_err(|_| ToolError::not_executed("无权读取或结果已失效"))?;
            let end = offset + text.chars().count();
            Ok(Output::Text(
                json!({"text":text,"total":total,"next_offset":(end<total).then_some(end)})
                    .to_string(),
            ))
        })
    },
};

pub(super) const READ_CHANGE: Builtin = Builtin {
    name: "read_task_change",
    access: Access::Changes,
    effect: Effect::ReadFile,
    description: "复核指定候选文件的变更前后内容。offset 从 0 开始，按字符计，单次每个版本最多 4096 字。null 表示该版本无此文件。按 next_offset 继续读取。",
    parameters: |_| json!({"type":"object","properties":{"path":{"type":"string"},"offset":{"type":"integer","minimum":0}},"required":["path"],"additionalProperties":false}),
    invoke: |cx| {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Read {
                path: String,
                #[serde(default)]
                offset: usize,
            }
            let Read { path, offset } = cx.parse()?;
            let delta = cx
                .tools
                .task
                .as_ref()
                .and_then(|limits| limits.changes.iter().find(|d| d.path == path))
                .ok_or_else(|| ToolError::not_executed("此文件不在本次候选变更中"))?;
            let total = [&delta.before, &delta.after]
                .into_iter()
                .filter_map(|s| s.as_ref())
                .map(|s| s.chars().count())
                .max()
                .unwrap_or_default();
            if offset > total {
                return Err(ToolError::not_executed("正文偏移超出范围"));
            }
            let part = |s: &Option<String>| {
                s.as_ref()
                    .map(|text| text.chars().skip(offset).take(4096).collect::<String>())
            };
            let next = offset + 4096;
            Ok(Output::Text(json!({"before":part(&delta.before),"after":part(&delta.after),"next_offset":(next<total).then_some(next)}).to_string()))
        })
    },
};
