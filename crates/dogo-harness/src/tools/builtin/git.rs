//! 查询只接收操作和项目内相对路径，真实目录由已授权的工具上下文绑定。
use super::{Access, Builtin, Call, Effect, Output};
use crate::{
    config::{Action, ToolSource},
    tools::{TurnTools, git},
    workspace::Workspace,
};
use dogo_agent::ToolError;
use serde_json::{Value, json};

pub(super) const GIT_QUERY: Builtin = Builtin {
    name: "git_query",
    access: Access::Git,
    effect: Effect::ReadDocument,
    description: "只读查询本次绑定的本地 Git 工作树。status 返回分支、HEAD、暂存/未暂存/未跟踪计数和授权路径。history 返回近期提交。base 查 revision 与 HEAD 的共同祖先，diff 比较 revision 与 HEAD；staged 比较暂存区与 HEAD，unstaged 比较工作树与暂存区。不会访问远端或修改文件。truncated 表示仅覆盖部分路径。",
    parameters: |_| {
        json!({"type":"object","required":["operation"],"additionalProperties":false,
        "properties":{"operation":{"type":"string","enum":["status","history","base","diff","staged","unstaged"]},
        "revision":{"type":"string","description":"本地分支、已缓存的 refs/remotes/ 分支、提交编号或 HEAD。base 和 diff 必填，history 可选"},
        "path":{"type":"string","description":"仅用于差异或历史的相对路径"},
        "limit":{"type":"integer","minimum":1,"maximum":20,"description":"history 条数，默认 8"}}})
    },
    invoke: |call| Box::pin(call.git_query()),
};

impl TurnTools {
    /// 未指定路径的整库查询同样要逐项检查读取规则。不能借集合查询绕过单文件限制。
    pub(crate) fn git_path_allowed(
        &self,
        space: &Workspace,
        path: &str,
        request: &Value,
        approved: Option<&str>,
    ) -> bool {
        if !self.path_allowed_at(Some(space.id), path) {
            return false;
        }
        let mut scoped = request.clone();
        scoped["path"] = json!(path);
        let rule = self.policy.decide(
            ToolSource::Builtin,
            "git_query",
            self.agent_id,
            Some(space.id),
            &scoped,
        );
        rule.action == Action::Allow || (rule.action == Action::Ask && Some(rule.rule) == approved)
    }

    /// 调度请求只自动包含免审批的状态摘要。需审批的查询必须经过正常的工具调用。
    pub(crate) fn can_describe_git(&self, space: &Workspace) -> bool {
        self.policy
            .decide(
                ToolSource::Builtin,
                "git_query",
                self.agent_id,
                Some(space.id),
                &json!({"operation":"status"}),
            )
            .action
            == Action::Allow
    }
}

impl Call<'_> {
    async fn git_query(self) -> Result<Output, ToolError> {
        let query: git::Query = self.parse()?;
        let tools = self.tools;
        let source = tools
            .workspace
            .as_ref()
            .ok_or_else(|| ToolError::not_executed("本次未绑定 Git 工作区"))?;
        let active = || {
            tools.real_workspace()
                && self.snapshot.git_workspace.as_ref() == Some(source)
                && tools.path_allowed_at(Some(source.id), ".")
                && tools
                    .readable_workspaces()
                    .is_some_and(|(revision, spaces)| {
                        revision == self.snapshot.policy_revision && spaces.contains(source)
                    })
                && crate::workspace::document_directory(&source.root, "").is_ok()
                && !tools.cancel.is_cancelled()
                && !tools.superseded()
        };
        tokio::task::block_in_place(|| {
            if !active() {
                return Err(ToolError::not_executed("工作区或读取授权已变化"));
            }
            let data = query
                .run(&source.root, &tools.cancel, |p| {
                    tools.git_path_allowed(source, p, self.arguments, self.approval_rule)
                })
                .map_err(ToolError::failed)?;
            if !active() {
                return Err(ToolError::failed("查询期间授权已变化，不返回结果"));
            }
            tools.track_git_read();
            Ok(Output::Text(data.to_string()))
        })
    }
}
