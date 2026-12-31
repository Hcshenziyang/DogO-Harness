use super::*;

pub(in crate::runtime::turn::supervisor) const GUIDE: &str = r#"
工作区与执行者分开管理。workspaces 列出本轮可用编号，如何组织、是否拆分或合并由你判断。shared 为当前目录。project:数字 是此项目另一个已授权真实目录，必须按 workspaces 的 id 显式选择，勿按路径或目录名猜测。真实目录 git=true 时，branch、head、staged、unstaged、untracked 分别表示当前分支、提交、暂存、未暂存和未跟踪数量，truncated 表示仅覆盖部分路径，status_unavailable 表示无法确认变更情况。age_ms 表示复用的状态距今多少毫秒，需即时状态请用 inspect_workspace。只读分工可用 git_query 核对基准、历史和差异。project:数字 仅可只读派发，或用作 source_id 创建独立副本；禁止直接写入其他项目目录或跨目录合并。共享读取的 freshness=changed 仍提供原简报，drift 指出已变的路径或检索；由你判断是否需要补查及补查范围。不能把过期结果说成最新。
snapshot 固定创建时的授权文本，isolated 可暂存修改，worktree 取本地提交的独立文本副本。默认从当前文件（含未提交）取样，也可指定 revision 或 source_id。隐藏项和构建产物不在默认范围，skipped 为其他未捕获数量，范围不足要说明。具名副本没有真实 Git 元数据，验证命令仅在已获授权且本次明确开放的验证副本执行。暂存不会改变主线，合并由你主动调用 merge_workspace，成功后须复验。临时资源仅在本次运行期间存在，结束或中断后回收，未合并的变更不会保留。恢复后以当前 workspaces 为准。"#;

const NAMES: [&str; 7] = [
    "list_workspaces",
    "create_workspace",
    "inspect_workspace",
    "diff_workspace",
    "refresh_workspace",
    "merge_workspace",
    "release_workspace",
];
pub(in crate::runtime::turn::supervisor) fn operation(name: &str) -> bool {
    NAMES.contains(&name)
}

pub(in crate::runtime::turn::supervisor) fn kind_schema() -> Value {
    json!({"type":"object","required":["kind"],"additionalProperties":false,
        "properties":{"kind":{"type":"string","enum":["snapshot","isolated","worktree"]},
        "paths":{"type":"array","maxItems":32,"items":{"type":"string"},"description":"可选项目相对路径，文件或目录"},
        "source_id":{"type":"string","description":"从已有工作区编号派生，真实目录允许同时选 revision"},
        "revision":{"type":"string","description":"本地 Git 提交或分支，worktree 默认 HEAD"}}})
}

pub(in crate::runtime::turn::supervisor) fn definitions() -> Vec<Value> {
    let identifier = json!({"type":"string"});
    let base = kind_schema();
    let mut tools = vec![];
    let descriptions = [
        "查看本轮工作区、占用和暂存数。",
        "从授权文本或提交创建独立工作区，返回 workspace_id。",
        "查看指定工作区基准和状态。",
        "核对源工作区相对于目标的文件差异、待合并路径和冲突，不返回原文。",
        "用原基准重新取样，使用中的工作区不能刷新。",
        "将指定工作区的暂存变化合并至 target_id（默认 shared），可用 paths 选择文件。不会提交 Git。",
        "回收空闲的临时工作区。仍有修改时 discard=true 才能丢弃。",
    ];
    for (name, description) in NAMES.into_iter().zip(descriptions) {
        let mut schema = json!({
            "type":"object","additionalProperties":false,
            "properties":{"workspace_id":identifier},"required":["workspace_id"]
        });
        match name {
            "list_workspaces" => {
                schema = json!({"type":"object","properties":{},"additionalProperties":false});
            }
            "create_workspace" => schema = base.clone(),
            "merge_workspace" | "diff_workspace" => {
                schema["properties"]["target_id"] = identifier.clone();
                if name == "merge_workspace" {
                    schema["properties"]["paths"] = base["properties"]["paths"].clone();
                }
            }
            "release_workspace" | "refresh_workspace" => {
                schema["properties"]["discard"] = json!({"type":"boolean"});
            }
            _ => (),
        }
        tools.push(json!({
            "name":name,"type":"function","strict":false,"description":description,"parameters":schema
        }));
    }
    tools
}

fn diff(
    runner: &TurnRunner<'_>,
    tools: &TurnTools,
    entries: &Entries,
    id: &str,
    target: &str,
) -> Result<Value> {
    let item = entries.get(id).ok_or(MISSING)?;
    authorized_origin(tools, item.origin.as_ref())?;
    let owner = item
        .origin
        .as_ref()
        .or(runner.workspace.as_ref())
        .map(|s| s.id);
    let root = match (target, item.origin.as_ref()) {
        (SHARED, None) => original(runner)?,
        (_, Some(space)) if target == format!("project:{}", space.id) => &space.root,
        _ => {
            let other = entries.get(target).ok_or(MISSING)?;
            if item.origin != other.origin {
                return Err("请在同一授权来源内比较差异".into());
            }
            &other.root.root
        }
    };
    let scan = |dir: &str| {
        source::capture(dir, None, &item.spec.paths, &runner.cancel, |p| {
            tools.path_allowed_at(owner, p)
        })
    };
    let left = scan(&item.root.root)?;
    let right = scan(root)?;
    let mut changed: Vec<_> = left
        .files
        .keys()
        .chain(right.files.keys())
        .filter(|k| left.files.get(*k) != right.files.get(*k))
        .collect();
    changed.sort();
    changed.dedup();
    let conflicts: Vec<_> = item
        .changes
        .values()
        .filter(|d| d.before.as_ref() != right.files.get(&d.path))
        .map(|d| &d.path)
        .collect();
    let staged: Vec<_> = item.changes.keys().collect();
    let bounded = |paths: &[&String]| {
        let mut bytes = 0;
        paths
            .iter()
            .filter(|path| tools.path_allowed_at(owner, path))
            .take(64)
            .take_while(|path| {
                bytes += path.len();
                bytes <= 4096
            })
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
    };
    allowed(runner, tools)?;
    authorized_origin(tools, item.origin.as_ref())?;
    let paths = bounded(&changed);
    let staged_paths = bounded(&staged);
    let conflicting = bounded(&conflicts);
    Ok(
        json!({"paths":paths,"total":changed.len(),"conflicts":conflicting,
        "truncated":paths.len()<changed.len() || staged_paths.len()<staged.len() || conflicting.len()<conflicts.len(),
        "staged_paths":staged_paths,"target_id":target}),
    )
}

impl Registry {
    /// 不把临时根、工具原始输出或文件内容写入调度事件。
    pub(in crate::runtime::turn::supervisor) fn manage(
        &self,
        runner: &TurnRunner<'_>,
        agent: i64,
        tools: &TurnTools,
        groups: &super::super::bundles::Groups,
        name: &str,
        args: &Value,
    ) -> Result<Value> {
        let id = if name == "create_workspace" {
            format!("ws-{}", uuid::Uuid::new_v4().simple())
        } else {
            args["workspace_id"].as_str().unwrap_or_default().to_owned()
        };
        let target = args["target_id"].as_str().unwrap_or(SHARED);
        let detail =
            json!({"operation":name,"workspace_id":id,"target_id":target,"kind":args["kind"]});
        let step = runner.store.begin_step(
            runner.run_id,
            agent,
            StepKind::Control,
            "supervisor_workspace",
            None,
            Some(&detail.to_string()),
        )?;
        let result = tokio::task::block_in_place(|| -> Result<Value> {
            let def = definitions()
                .into_iter()
                .find(|d| d["name"] == name)
                .ok_or("无效管理操作")?;
            let fields = &def["parameters"]["properties"];
            if args.as_object().is_none_or(|m| {
                m.iter().any(|(key, v)| {
                    fields.get(key).is_none_or(|f| match f["type"].as_str() {
                        Some("string") => v.as_str().is_none_or(|s| s.is_empty() || s.len() > 256),
                        Some("boolean") => !v.is_boolean(),
                        Some("array") => v.as_array().is_none_or(|a| a.len() > 32),
                        _ => true,
                    })
                })
            }) {
                return Err("工作区参数格式无效".into());
            }
            if name == "list_workspaces" {
                return Ok(
                    json!({"workspaces":self.describe(runner,(groups.can_capture() && tools.authorize_observation()).then_some(tools),true,None)}),
                );
            }
            if name != "release_workspace" {
                allowed(runner, tools)?;
                if !groups.can_capture() {
                    return Err("当前分工未授权读取工作区".into());
                }
            }
            if name == "inspect_workspace" && (id == SHARED || id.starts_with("project:")) {
                return self
                    .describe(runner, Some(tools), true, Some(&id))
                    .into_iter()
                    .find(|w| w["id"] == id)
                    .ok_or_else(|| MISSING.into());
            }
            let mut entries = self.entries.lock().unwrap();
            let discard = args["discard"] == true;
            match name {
                "create_workspace" | "refresh_workspace" => {
                    let spec = if name == "create_workspace" {
                        if entries.len() >= 8 {
                            return Err("本轮同时最多 8 个临时工作区".into());
                        }
                        serde_json::from_value(args.clone()).map_err(|_| "未知工作区类型或参数")?
                    } else {
                        let old = entries.get(&id).ok_or(MISSING)?;
                        old.idle(discard)?;
                        old.spec.clone()
                    };
                    let entry = create(runner, tools, &entries, spec)?;
                    allowed(runner, tools)?;
                    let view = entry.view(&id);
                    entries.insert(id.clone(), entry);
                    Ok(view)
                }
                "inspect_workspace" => {
                    let entry = entries.get(&id).ok_or(MISSING)?;
                    authorized_origin(tools, entry.origin.as_ref())?;
                    Ok(entry.view(&id))
                }
                "release_workspace" => {
                    entries.get(&id).ok_or(MISSING)?.idle(discard)?;
                    entries.remove(&id);
                    Ok(json!({}))
                }
                "diff_workspace" => diff(runner, tools, &entries, &id, target),
                "merge_workspace" => {
                    if !groups.can_merge() {
                        return Err("当前分工没有可用的写入工具".into());
                    }
                    let paths: Option<Vec<String>> = args
                        .get("paths")
                        .cloned()
                        .map(serde_json::from_value)
                        .transpose()?;
                    merge(runner, agent, tools, &mut entries, &id, target, paths)
                }
                _ => Err("管理操作无效".into()),
            }
        });
        let mut receipt = match result {
            Ok(mut body) => {
                if body["status"].is_null() {
                    body["status"] = json!("completed");
                }
                body
            }
            Err(error) => {
                let reason = if error.is::<std::io::Error>() || error.is::<serde_json::Error>() {
                    "工作区输入无效或不可用".to_owned()
                } else {
                    error.to_string()
                };
                json!({"status":"rejected","executed":false,"reason":reason})
            }
        };
        receipt["operation"] = json!(name);
        if !id.is_empty() {
            receipt["workspace_id"] = json!(id);
        }
        runner.store.update_step(
            step,
            if receipt["status"] == "completed" {
                "completed"
            } else {
                "failed"
            },
            Some(&receipt.to_string()),
        )?;
        Ok(receipt)
    }
}
