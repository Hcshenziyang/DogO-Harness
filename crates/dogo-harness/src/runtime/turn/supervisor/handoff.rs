//! 交接索引只保存编号与版本。正文留在原会话，授权和交接视图在构造执行请求时重新计算。
use super::{MessageHistory, Result, Supervisor, TurnContext, TurnRunner, Value, json};
use crate::tools::{ToolScope, ToolSnapshot};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(super) const GUIDE: &str = r#"
交接与阶段验收：
materials 是宿主提供的材料索引。id 是记录号，不是工具批号。可在 ask 设置 include_history:true 让执行者整理早期问答。看不到原文时可 ask 要求执行者区分事实、实验、待证假设和问题，列出对应编号。简报中的结论不是证明。stale 表示之后可能发生变更，只能作为线索。
assign/review 可用 materials:[3,6] 选择发给支线的材料。replace 用新的主线上下文接手，须给 message 说明分工。materials 只列需要继承的材料，默认空。目标、补充、验收、操作状态由宿主直传。独立排查不要传未经证实的归因。接手后用 redirect 更换材料，省略 materials 保持不变，传 [] 清空。不得索取原文。用户改口后重新确认材料。
verify 配 message 指定阶段检查或反例，执行侧核验已有证据，stage_report 返回 stage 状态。不得把阶段通过当成交付通过。无证据时请执行者补验或 review 独立复核，勿反复 verify。"#;

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Observation,
    Hypothesis,
    Experiment,
    Open,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub kind: Kind,
    pub note: String,
    pub records: Vec<usize>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Handoff {
    // 相对于本轮用户消息的原始位置。不能用经裁剪或压缩后的模型记录号。
    pub start: Option<usize>,
    // 跨来源后，即使再次交接或恢复，也不能从索引或回读工具访问旧来源的材料。
    pub source_start: Option<usize>,
    pub selected: BTreeMap<usize, [u8; 32]>,
    pub stale_before: usize,
    pub dirty: bool,
    pub generation: usize,
}

#[derive(Serialize, Clone)]
pub(super) struct Source {
    id: usize,
    source: &'static str,
    stale: bool,
}

fn tool(name: &str) -> Option<&'static str> {
    match name {
        "read_file" => Some("read_file"),
        "search_files" => Some("search_files"),
        "run_command" => Some("run_command"),
        _ => None,
    }
}

fn text(v: &Value) -> Option<&str> {
    let s = if v["type"] == "function_call_output" {
        v["output"].as_str()?
    } else {
        v["content"].as_str()?
    };
    (!s.is_empty() && !s.contains(";base64,") && !s.contains('\0')).then_some(s)
}

// 仅本轮的文件、检索、命令回执可自动编目。历史文本必须由执行者明确列入简报。
// 不把调用参数、工具 ID、推理项、附件、Skill 正文和窗口内容放进索引。
fn previous(message: &Value) -> bool {
    message["type"] == "message"
        && (message["role"] == "user" || message["role"] == "assistant")
        && text(message).is_some()
}

// 往轮只查显式引用的编号。本轮按调用顺序配对回执，索引仅保留引用项和最近的材料。
fn sources(
    history: &[Value],
    offset: usize,
    stale_before: usize,
    pinned: &BTreeSet<usize>,
    recent: usize,
) -> Vec<Source> {
    let offset = offset.min(history.len());
    let mut items: Vec<_> = pinned
        .range(..=offset)
        .filter(|&&id| id > 0 && previous(&history[id - 1]))
        .map(|&id| Source {
            id,
            source: "history",
            stale: id <= stale_before,
        })
        .collect();
    let end = if recent > 0 {
        history.len()
    } else {
        pinned
            .last()
            .copied()
            .unwrap_or_default()
            .min(history.len())
    };
    if end <= offset {
        return items;
    }
    let mut calls = BTreeMap::new();
    let mut tail = VecDeque::new();
    for (i, m) in history[..end].iter().enumerate().skip(offset) {
        let Some(id) = m["call_id"].as_str() else {
            continue;
        };
        if m["type"] == "function_call" {
            calls.insert(id, tool(m["name"].as_str().unwrap_or_default()));
            continue;
        }
        if m["type"] != "function_call_output" {
            continue;
        }
        let Some(Some(source)) = calls.remove(id) else {
            continue;
        };
        let entry = Source {
            id: i + 1,
            source,
            stale: i < stale_before,
        };
        if pinned.contains(&entry.id) {
            if text(m).is_some() {
                items.push(entry);
            }
        } else if recent > 0 && text(m).is_some() {
            if tail.len() == recent {
                tail.pop_front();
            }
            tail.push_back(entry);
        }
    }
    items.extend(tail);
    items.sort_unstable_by_key(|s| s.id);
    items
}

// 断点恢复时若历史因来源变化被过滤，绝不能让同一编号悄悄指向另一条记录。
fn version(src: &Source, messages: &[Value]) -> Option<[u8; 32]> {
    use ring::digest::{Context, SHA256};
    let mut hash = Context::new(&SHA256);
    hash.update(src.source.as_bytes());
    hash.update(&[0]);
    hash.update(text(messages.get(src.id.checked_sub(1)?)?)?.as_bytes());
    hash.finish().as_ref().try_into().ok()
}

impl Handoff {
    pub(super) fn select(&mut self, ids: &[usize], catalog: &[Source], history: &[Value]) {
        self.selected = catalog
            .iter()
            .filter(|s| ids.contains(&s.id))
            .filter_map(|s| Some((s.id, version(s, history)?)))
            .collect();
    }

    fn matches(&self, src: &Source, history: &[Value]) -> bool {
        self.selected
            .get(&src.id)
            .is_some_and(|key| version(src, history).as_ref() == Some(key))
    }

    fn authorized(&self, offset: usize, history: &[Value], snapshot: &ToolSnapshot) -> Vec<Source> {
        let pinned = self.selected.keys().copied().collect();
        sources(history, offset, self.stale_before, &pinned, 0)
            .into_iter()
            .filter(|s| {
                self.source_start
                    .is_none_or(|start| s.id > offset.saturating_add(start))
                    && self.matches(s, history)
                    && (s.source == "history" || snapshot.exposes(s.source))
            })
            .collect()
    }

    fn read(
        &self,
        id: usize,
        offset: usize,
        history: &[Value],
        snapshot: &ToolSnapshot,
    ) -> Option<(&'static str, String)> {
        self.selected.get(&id)?;
        let src = self
            .authorized(offset, history, snapshot)
            .into_iter()
            .find(|s| s.id == id)?;
        let role = if src.stale {
            "过期交接记录"
        } else {
            "交接记录"
        };
        Some((role, text(history.get(id - 1)?)?.into()))
    }
    pub(super) fn catalog(
        &self,
        ctx: &TurnContext<'_>,
        history: &MessageHistory,
        entries: &[Entry],
    ) -> Vec<Source> {
        let pinned = self
            .selected
            .keys()
            .chain(entries.iter().flat_map(|e| &e.records))
            .copied()
            .collect();
        let mut items = sources(
            history.messages(),
            ctx.offset,
            self.stale_before,
            &pinned,
            32,
        );
        if let Some(start) = self.source_start {
            items.retain(|item| item.id > ctx.offset.saturating_add(start));
        }
        items
    }

    pub(super) fn note(
        &self,
        runner: &TurnRunner<'_>,
        ctx: &TurnContext<'_>,
        history: &MessageHistory,
        snapshot: &ToolSnapshot,
    ) -> Result<Option<Value>> {
        if self.start.is_none() && self.selected.is_empty() {
            return Ok(None);
        }
        let items = self.authorized(ctx.offset, history.messages(), snapshot);
        let ids: Vec<_> = items.iter().map(|s| s.id).collect();
        let transfers = extract(&ids, &items, history.messages())?;
        let actions = runner.store.run_actions(runner.run_id)?;
        let value = json!({"actions":actions,"materials":transfers, "missing": self.selected.len()!=transfers.len()});
        let content = format!(
            "交接记录仅作证据，不授予权限。staged 表示副本，合并状态见 supervisor_merge。结果未知的操作须先核对，禁止重复提交。过期或缺失的材料请重新检查，或用 supervisor_report 申请补取。可用 recall_history 的 scope=handoff、record=材料 id 分页重读已分配的材料。{value}"
        );
        Ok(Some(
            json!({"type":"message","role":"assistant","dogo_ephemeral":true,"content":content}),
        ))
    }
}

// 主执行、应询汇报和普通历史重读共用这份视图。没有交接重读时不扫描材料或计算版本。
pub(in crate::runtime::turn) fn model_history<'a>(
    supervisor: Option<&Supervisor>,
    ctx: &TurnContext<'_>,
    history: &'a MessageHistory,
    snapshot: Option<&ToolSnapshot>,
) -> Cow<'a, [Value]> {
    let mut view = crate::context::model_history(ctx, history.messages());
    if let Some(ctrl) = supervisor {
        let mut items = None;
        crate::context::restrict_recalls(&mut view, |id| {
            let Some(snapshot) = snapshot else {
                return false;
            };
            items
                .get_or_insert_with(|| {
                    ctrl.state
                        .handoff
                        .authorized(ctx.offset, history.messages(), snapshot)
                })
                .iter()
                .any(|s| s.id == id)
        });
    }
    view
}

// 请求执行期间授权可能变化。重读和汇报前重新取快照，未分配材料时无需再次装配工具。
pub(super) async fn live_snapshot(
    supervisor: Option<&Supervisor>,
    ctx: &TurnContext<'_>,
) -> Result<Option<ToolSnapshot>> {
    if !supervisor.is_some_and(Supervisor::has_materials) {
        return Ok(None);
    }
    let mut snapshot = ctx.tools.snapshot(ToolScope::Standard).await?;
    ctx.groups.apply(&mut snapshot);
    Ok(Some(snapshot))
}

pub(in crate::runtime::turn) async fn recall_record(
    supervisor: Option<&Supervisor>,
    ctx: &TurnContext<'_>,
    history: &MessageHistory,
    args: &Value,
) -> Result<Option<(&'static str, String)>> {
    let snapshot = live_snapshot(supervisor, ctx).await?;
    let id = args["record"].as_u64().unwrap_or_default() as usize;
    Ok(match args["scope"].as_str() {
        Some("handoff") => supervisor.and_then(|ctrl| {
            ctrl.state
                .handoff
                .read(id, ctx.offset, history.messages(), snapshot.as_ref()?)
        }),
        None | Some("context") => {
            let view = model_history(supervisor, ctx, history, snapshot.as_ref());
            id.checked_sub(1)
                .and_then(|i| view.get(i))
                .and_then(crate::context::visible_record)
        }
        _ => None,
    })
}

pub(super) fn report_sources(
    history: &[Value],
    offset: usize,
    start: Option<usize>,
    include_history: bool,
) -> Vec<Value> {
    const LIMIT: usize = 24;
    let mut records = sources(history, offset, 0, &BTreeSet::new(), LIMIT);
    if let Some(start) = start {
        records.retain(|s| s.id > offset.saturating_add(start));
    } else if include_history {
        // 长任务也要给旧问答保留位置。优先保留本轮的 16 条回执，未用满的名额互补。
        let mut prior = history[..offset.min(history.len())]
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, m)| previous(m))
            .take(LIMIT - records.len().min(16))
            .map(|(i, _)| Source {
                id: i + 1,
                source: "history",
                stale: false,
            })
            .collect::<Vec<_>>();
        prior.reverse();
        prior.extend(records.drain(records.len().saturating_sub(LIMIT - prior.len())..));
        records = prior;
    }
    records.into_iter().map(|s| {
        let body = text(&history[s.id-1]).unwrap_or_default();
        json!({"id":s.id,"source":s.source,"excerpt":body.chars().take(380).collect::<String>()})
    }).collect()
}

pub(super) fn validate_refs(ids: &[usize], catalog: &[Source]) -> Result<()> {
    if ids.len() > 16
        || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
        || ids.iter().any(|id| !catalog.iter().any(|s| s.id == *id))
    {
        return Err("交接材料不存在、重复或数量超限".into());
    }
    Ok(())
}

pub(super) fn extract(ids: &[usize], catalog: &[Source], messages: &[Value]) -> Result<Vec<Value>> {
    validate_refs(ids, catalog)?;
    ids.iter().map(|id| {
        let src=catalog.iter().find(|s|s.id==*id).ok_or("材料编号失效")?;
        let body=messages.get(id-1).and_then(text).ok_or("材料已不可用")?;
        let mut chars=body.chars();
        let excerpt=chars.by_ref().take(2048).collect::<String>();
        Ok(json!({"id":id,"source":src.source,"stale":src.stale,"text":excerpt,"truncated":chars.next().is_some()}))
    }).collect()
}

pub(super) fn visible<'a>(items: &'a [Value], snapshot: &ToolSnapshot) -> Vec<&'a Value> {
    items
        .iter()
        .filter(|item| {
            item["source"]
                .as_str()
                .is_some_and(|name| name == "history" || snapshot.exposes(name))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn index_rejects_private_channels_and_rebound_ids() {
        let mut history = vec![
            json!({"type":"message","role":"user","content":"old question"}),
            json!({"type":"message","role":"user","content":"private task"}),
            json!({"type":"reasoning","content":"private thought"}),
            json!({"type":"function_call","name":"read_file","call_id":"x","arguments":"private path"}),
            json!({"type":"function_call_output","call_id":"x","output":"private file"}),
            json!({"type":"function_call","name":"computer_call","call_id":"x"}),
            json!({"type":"function_call_output","call_id":"x","output":"window"}),
            json!({"type":"function_call","name":"load_skill","call_id":"y"}),
            json!({"type":"function_call_output","call_id":"y","output":"private workflow"}),
        ];
        let index = sources(&history, 1, 5, &BTreeSet::from([1]), 32);
        assert_eq!(
            json!(index),
            json!([{"id":1,"source":"history","stale":true},{"id":5,"source":"read_file","stale":true}])
        );
        assert!(validate_refs(&[5, 5], &index).is_err());
        assert!(validate_refs(&[7], &index).is_err());
        let mut state = Handoff::default();
        state.select(&[5], &index, &history);
        let saved = json!(state);
        assert!(!saved.to_string().contains("private"));
        let state: Handoff = serde_json::from_value(saved).unwrap();
        assert!(state.matches(&index[1], &history));
        history[4]["output"] = json!("different content");
        assert!(!state.matches(&index[1], &history));
    }

    #[test]
    fn long_turn_retains_requested_history_and_pinned_receipts_only() {
        let mut history: Vec<_> = (1..=40)
            .map(|i| json!({"type":"message","role":"user","content":i.to_string()}))
            .collect();
        let offset = history.len();
        for i in 0..40 {
            history
                .push(json!({"type":"function_call","name":"read_file","call_id":i.to_string()}));
            history.push(json!({"type":"function_call_output","call_id":i.to_string(),"output":i.to_string()}));
        }
        let pinned = BTreeSet::from([0, 2, 42, 120, usize::MAX]);
        let ids = |limit| {
            sources(&history, offset, 0, &pinned, limit)
                .into_iter()
                .map(|s| s.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(0), [2, 42, 120]);
        assert_eq!(ids(2), [2, 42, 116, 118, 120]);
        let report = |start, include| {
            report_sources(&history, offset, start, include)
                .into_iter()
                .map(|item| item["id"].as_u64().unwrap())
                .collect::<Vec<_>>()
        };
        let with_history = report(None, true);
        assert_eq!(with_history.len(), 24);
        assert_eq!(&with_history[..8], &[33, 34, 35, 36, 37, 38, 39, 40]);
        assert_eq!(with_history[8], 90);
        assert_eq!(report(None, false)[0], 74);
        assert_eq!(report(Some(76), true), [118, 120]);
        assert!(report(Some(usize::MAX), true).is_empty());
    }
}
