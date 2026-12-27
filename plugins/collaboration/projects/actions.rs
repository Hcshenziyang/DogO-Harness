use super::*;

#[derive(Deserialize)]
pub struct Update {
    revision: i64,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    Pause,
    Resume,
    Cancel,
    Reveal,
    Summarize,
    Ask {
        seat: Option<usize>,
        question: String,
    },
    Observe {
        seat: usize,
        pid: i32,
        window: u32,
        question: String,
    },
    Retry {
        index: usize,
        #[serde(default)]
        note: String,
        replacement: Option<Member>,
    },
    Decide {
        index: usize,
        id: u64,
        allow: bool,
    },
    Apply {
        version: String,
    },
}

impl Plan {
    fn stop(&mut self, port: &ConversationPort, phase: Phase) -> RunResult<()> {
        for n in &mut self.nodes {
            if n.state == State::Running
                && let Some(run) = n.run
            {
                // 已经到达终态的任务不再取消。停止后的迟到回执不会替换重试结果。
                if let Err(e) = port.cancel_task(&self.scope, &self.id, run) {
                    let result = port.task_result(&self.scope, &self.id, run)?;
                    if matches!(result["state"].as_str(), Some("running" | "queued")) {
                        return Err(e);
                    }
                }
                n.state = State::Cancelled;
            } else if n.state == State::Waiting && phase == Phase::Cancelled {
                n.state = State::Cancelled;
            }
        }
        self.phase = phase;
        Ok(())
    }

    fn retry(&mut self, index: usize, note: String, replacement: Option<Member>) -> RunResult<()> {
        let n = self.nodes.get(index).ok_or_else(|| bad("未找到任务"))?;
        if note.chars().count() > 3000
            || !(n.state == State::Failed || (n.state == State::Done && n.step == Step::Develop))
        {
            return Err(bad("请选择开发任务或失败节点，补充说明最多 3000 字"));
        }
        if let Some(m) = replacement {
            if n.seat == 0
                || m.name.len() > 256
                || m.model.len() > 512
                || !matches!(n.step, Step::Research | Step::Develop)
            {
                return Err(bad("当前节点不可换人，请另开任务修改主持人"));
            }
            let current = &mut self.members[n.seat];
            current.agent = m.agent;
            current.name = m.name;
            current.model = m.model;
        }
        let changed = n.step == Step::Develop;
        let mut affected = vec![index];
        for i in index + 1..self.nodes.len() {
            if self.nodes[i].deps.iter().any(|d| affected.contains(d))
                || self.nodes[i].step == Step::Summary
            {
                affected.push(i);
            }
        }
        for i in affected {
            let node = &mut self.nodes[i];
            // 旧候选的补充讨论只能作为记录。不能因开发返工自动重放授权过的界面核对。
            if changed && matches!(node.step, Step::DiscussCandidate | Step::Observe) {
                node.state = State::Superseded;
                continue;
            }
            // 部分综合后重试缺席成员时，下一份综合必须等到该成员实际完成。
            if node.step == Step::Summary && i > index && !node.deps.contains(&index) {
                node.deps.push(index);
            }
            node.reset();
        }
        if changed {
            for node in &mut self.nodes {
                if matches!(node.step, Step::DiscussCandidate | Step::Observe) {
                    node.state = State::Superseded;
                }
            }
            self.paths.clear();
            self.candidate = None;
        }
        if !note.trim().is_empty() {
            let n = &mut self.nodes[index];
            n.question = format!(
                "{}\n本次返工要求：{}",
                n.question
                    .split("\n本次返工要求：")
                    .next()
                    .unwrap_or_default(),
                note
            );
        }
        self.phase = Phase::Running;
        self.issue = None;
        Ok(())
    }

    fn ask(&mut self, seat: Option<usize>, question: String) -> RunResult<()> {
        if question.trim().is_empty()
            || question.chars().count() > 8000
            || seat.is_some_and(|s| s >= self.members.len())
            || self.anonymous
            || self.kind == Kind::Proposal
            || (self.kind == Kind::Execution && self.candidate.is_none())
        {
            return Err(bad("请检查问题和目标席位，并先确认本轮可追问"));
        }
        let (step, deps) = if self.kind == Kind::Research {
            let mut d = self
                .nodes
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, n)| n.state == State::Done)
                .take(4)
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            d.reverse();
            (Step::Follow, d)
        } else {
            (
                Step::DiscussCandidate,
                self.nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.step == Step::Develop)
                    .map(|(i, _)| i)
                    .collect(),
            )
        };
        let discussion = (self.free_discussion && seat.is_none()).then_some(self.nodes.len());
        if discussion.is_some() && self.nodes.len() + self.members.len() + 1 > MAX_NODES {
            return Err(bad("本次任务剩余节点不足以完成全体发言和综合，请另开讨论"));
        }
        for i in 0..self.members.len() {
            if seat.is_none_or(|s| s == i) {
                let mut node = Node::new(i, step, deps.clone(), question.clone());
                node.discussion = discussion;
                self.nodes.push(node);
            }
        }
        self.phase = Phase::Running;
        Ok(())
    }

    pub fn update(&mut self, port: &ConversationPort, input: Update) -> RunResult<()> {
        if self.revision != input.revision {
            return Err(bad("状态已更新，请刷新后重试"));
        }
        if self.phase == Phase::Applied || self.phase == Phase::Cancelled {
            return Err(bad("任务已结束"));
        }
        match input.action {
            Action::Decide { index, id, allow } if self.phase == Phase::Running => {
                let run = self
                    .nodes
                    .get(index)
                    .filter(|n| n.state == State::Running)
                    .and_then(|n| n.run)
                    .ok_or_else(|| bad("审批已失效"))?;
                return port.decide_task(&self.scope, &self.id, run, id, allow);
            }
            Action::Pause if self.phase == Phase::Running => self.stop(port, Phase::Paused)?,
            Action::Resume if self.phase == Phase::Paused => {
                for n in &mut self.nodes {
                    if n.state == State::Cancelled {
                        n.reset()
                    }
                }
                self.phase = Phase::Running;
            }
            Action::Cancel => self.stop(port, Phase::Cancelled)?,
            _ if self.phase == Phase::Running || self.phase == Phase::Paused => {
                return Err(bad("请先等待本轮完成或继续任务"));
            }
            Action::Reveal if self.anonymous => {
                self.anonymous = false;
                if self.phase == Phase::Reveal {
                    self.summarize()?
                }
            }
            Action::Retry {
                index,
                note,
                replacement,
            } => self.retry(index, note, replacement)?,
            Action::Summarize if self.kind == Kind::Research && !self.anonymous => {
                self.summarize()?
            }
            Action::Ask { seat, question } => self.ask(seat, question)?,
            Action::Observe {
                seat,
                pid,
                window,
                question,
            } if self.kind == Kind::Execution
                && self.phase == Phase::Ready
                && seat < self.members.len()
                && !question.trim().is_empty()
                && question.chars().count() <= 2000 =>
            {
                let mut n = Node::new(seat, Step::Observe, vec![], question);
                n.window = Some((pid, window));
                self.nodes.push(n);
                self.phase = Phase::Running;
            }
            Action::Apply { version }
                if self.phase == Phase::Ready && self.kind == Kind::Execution =>
            {
                if self.candidate.as_deref() != Some(&version)
                    || !self
                        .nodes
                        .iter()
                        .all(|n| matches!(n.state, State::Done | State::Superseded))
                    || ![Step::Verify, Step::Review]
                        .iter()
                        .all(|s| self.nodes.iter().any(|n| n.step == *s))
                {
                    return Err(bad("请先完成最新候选版本的验收"));
                }
                self.phase = Phase::Applied;
                let scope = self.scope.clone();
                let key = self.id.clone();
                let writers = self.writers();
                return port.apply_candidate(&scope, &key, &writers, &version, || self.save(port));
            }
            _ => return Err(bad("当前任务状态不允许此操作")),
        }
        if self.nodes.len() > MAX_NODES {
            return Err(bad("本次任务已达 128 个节点，请另开讨论"));
        }
        self.save(port)
    }
}
