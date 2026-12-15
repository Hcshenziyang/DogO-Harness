//! 只根据依赖和节点状态调度。准备副本、执行模型、合并文件各自在调度器之外完成。
use super::{
    CompletedNode, CompletedPlan, PlanContext, Result, Stage,
    attempt::{AttemptResult, Start},
    inputs::Workspaces,
};
use crate::steps::StepLog;
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::Ordering,
    time::Duration,
};

pub(super) struct Dependencies {
    pub direct: Vec<usize>,
    pub all: BTreeSet<usize>,
    pub depth: usize,
    pub width: usize,
}

/// Stage::graph 已保证边只指向前序节点。上游顺序同时决定合并顺序和恢复指纹。
fn dependencies(plan: &[Stage]) -> Result<Vec<Dependencies>> {
    let edges = Stage::graph(plan)?;
    let mut result = Vec::<Dependencies>::new();
    for direct in &edges {
        let mut all = BTreeSet::new();
        let mut depth = 1;
        for &d in direct {
            all.extend(result[d].all.iter().copied());
            all.insert(d);
            depth = depth.max(result[d].depth + 1);
        }
        result.push(Dependencies {
            direct: direct.clone(),
            all,
            depth,
            width: edges.iter().filter(|e| *e == direct).count(),
        });
    }
    Ok(result)
}

#[derive(Default)]
struct Progress {
    complete: BTreeMap<usize, CompletedNode>,
    active: BTreeSet<usize>,
    errors: BTreeMap<usize, String>,
    blocked: BTreeSet<usize>,
    round: usize,
}

enum Readiness {
    Skip,
    Stopped,
    Blocked,
    Ready,
}

impl Progress {
    fn readiness(&self, i: usize, stop: bool, deps: &[usize]) -> Readiness {
        if self.active.contains(&i)
            || self.complete.contains_key(&i)
            || self.errors.contains_key(&i)
        {
            return Readiness::Skip;
        }
        if stop {
            return Readiness::Stopped;
        }
        if deps.iter().any(|d| self.errors.contains_key(d)) {
            return Readiness::Blocked;
        }
        if deps.iter().all(|d| self.complete.contains_key(d)) {
            Readiness::Ready
        } else {
            Readiness::Skip
        }
    }

    fn finish(mut self, stages: Vec<Stage>, spaces: Workspaces) -> Result<CompletedPlan> {
        if self.complete.len() + self.errors.len() != stages.len() {
            return Err("存在未满足的依赖，任务已暂停".into());
        }
        if !self.errors.is_empty() {
            self.errors.retain(|i, _| !self.blocked.contains(i));
            let mut problems = self.errors.into_values().collect::<Vec<_>>();
            if !self.blocked.is_empty() {
                problems.push(format!("{} 个后续步骤未执行", self.blocked.len()));
            }
            return Err(format!("协作任务失败，原目录未修改。{}", problems.join("；")).into());
        }
        Ok(CompletedPlan {
            nodes: self.complete,
            stages,
            batches: spaces.batches,
        })
    }
}

impl PlanContext<'_> {
    pub(super) async fn schedule(&self, plan: &[Stage]) -> Result<CompletedPlan> {
        let runner = self.runner;
        let mut spaces = Workspaces::new(self)?;
        let mut progress = Progress::default();
        let mut pending = FuturesUnordered::new();
        let mut validated = plan.to_vec();
        let mut edges = dependencies(plan)?;
        loop {
            let nodes = runner.store.nodes(runner.run_id)?;
            if nodes.iter().enumerate().any(|(i, n)| n.number != i + 1) {
                return Err("任务编号不连续，无法安全恢复".into());
            }
            if !nodes.iter().map(|n| &n.stage).eq(validated.iter()) {
                validated = nodes.iter().map(|n| n.stage.clone()).collect();
                runner.validate_plan(self.lead, &validated, self.snapshot)?;
                edges = dependencies(&validated)?;
            }
            let mut changed = false;
            for (i, node) in nodes.iter().enumerate() {
                let deps = &edges[i];
                match progress.readiness(i, node.stop, &deps.direct) {
                    Readiness::Skip => continue,
                    reason @ (Readiness::Stopped | Readiness::Blocked) => {
                        let (status, reason) = match reason {
                            Readiness::Stopped => ("stopped", "用户停止此任务"),
                            _ => {
                                progress.blocked.insert(i);
                                ("blocked", "依赖的任务未成功")
                            }
                        };
                        runner.store.finish_node(
                            runner.run_id,
                            node.number,
                            status,
                            Some(reason),
                            None,
                        )?;
                        progress.errors.insert(i, reason.into());
                        changed = true;
                        continue;
                    }
                    Readiness::Ready => {}
                }
                if runner.store.paused(runner.run_id)? {
                    return Err("已暂停，恢复后将保留成功的子任务".into());
                }
                match self.start(node, deps, &progress.complete, &mut spaces, progress.round)? {
                    Start::Reused(done) => {
                        progress.complete.insert(i, *done);
                        changed = true;
                    }
                    Start::Reload => {
                        changed = true;
                        break;
                    }
                    Start::Run(attempt) => {
                        progress.active.insert(i);
                        pending.push(self.run_attempt(*attempt));
                    }
                }
            }
            if pending.is_empty() {
                if changed || self.retry_reviews(&mut progress)? {
                    continue;
                }
                return progress.finish(validated, spaces);
            }
            // 用户仍可修改未启动的节点，定期重读图。已启动的任务一直由同一个 future 持有。
            tokio::select! {
                Some(result)=pending.next()=>self.record(&mut progress,result)?,
                _=tokio::time::sleep(Duration::from_millis(200))=>{}
            }
        }
    }

    fn retry_reviews(&self, progress: &mut Progress) -> Result<bool> {
        if progress.errors.is_empty() || !progress.blocked.is_empty() {
            return Ok(false);
        }
        let runner = self.runner;
        let Some(branch) = runner.store.retry_reviews(
            runner.run_id,
            runner.remaining_steps.load(Ordering::Relaxed),
        )?
        else {
            return Ok(false);
        };
        let step = runner.store.begin_step(
            runner.run_id,
            self.lead.agent_id,
            crate::store::StepKind::Control,
            "revise_and_review",
            None,
            None,
        )?;
        runner.store.update_step(
            step,
            "completed",
            Some(&format!(
                "步骤 {} 按审查意见返工，随后重新审查",
                branch[0] + 1
            )),
        )?;
        progress.round += 1;
        // 只失效本次返工分支。基线、角色与交接内容一起释放，不会混用旧版作者或证据。
        for i in branch {
            progress.complete.remove(&i);
            progress.errors.remove(&i);
        }
        Ok(true)
    }

    fn record(&self, progress: &mut Progress, attempt: AttemptResult) -> Result<()> {
        let runner = self.runner;
        let store = runner.store;
        let run = runner.run_id;
        let AttemptResult {
            assignment,
            step,
            result,
        } = attempt;
        let i = assignment.index;
        progress.active.remove(&i);
        match result {
            Ok((child, commit)) => {
                if !child.changes.is_empty() {
                    store.save_proposals(
                        step,
                        assignment.base.as_ref().ok_or("缺少工作目录")?,
                        &child.changes,
                    )?;
                }
                let note = format!(
                    "子会话 {} · 副本改动 {} 个文件{commit}",
                    child.id,
                    child.changes.len()
                );
                if !store.finish_node(run, i + 1, "completed", None, Some(json!(child)))? {
                    let reason = "用户停止此任务";
                    store.finish_node(run, i + 1, "stopped", Some(reason), None)?;
                    store.update_step(step, "stopped", Some(reason))?;
                    progress.errors.insert(i, reason.into());
                    return Ok(());
                }
                store.update_step(step, "completed", Some(&note))?;
                progress
                    .complete
                    .insert(i, assignment.complete(child, false));
            }
            Err(reason) => {
                let status = if store.node_signal(run, i + 1)?.0 {
                    "stopped"
                } else {
                    "failed"
                };
                store.update_step(step, status, Some(&reason))?;
                store.finish_node(run, i + 1, status, Some(&reason), None)?;
                progress
                    .errors
                    .insert(i, format!("任务 {} · {}：{reason}", i + 1, assignment.name));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diamond_graph_combines_each_ancestor_once_in_dependency_order() {
        let mut nodes: Vec<_> = (1..=4)
            .map(|id| Stage::fixed(id, format!("task {id}")))
            .collect();
        nodes[2].parallel = true;
        nodes[3].depends_on = Some(vec![3, 2]);
        let graph = dependencies(&nodes).unwrap();
        assert_eq!(graph[1].width, 2);
        assert_eq!(graph[2].direct, [0]);
        assert_eq!(graph[3].direct, [2, 1]);
        assert_eq!(graph[3].depth, 3);
        assert_eq!(graph[3].all.iter().copied().collect::<Vec<_>>(), [0, 1, 2]);
        nodes[1].depends_on = Some(vec![4]);
        assert!(dependencies(&nodes).is_err());
    }
}
