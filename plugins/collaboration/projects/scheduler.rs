//! 只在节点就绪时投递。无需桌面页面常驻，也不占用一个空等中的主持人运行。
use super::super::free;
use super::*;
use std::collections::BTreeSet;

impl Plan {
    /// 只带传递依赖中的成功文件变更，独立任务不会看到同批其他人的未验收版本。
    fn inputs(&self, i: usize) -> Vec<i64> {
        let mut parents: BTreeSet<_> = self.nodes[i].deps.iter().copied().collect();
        for k in (0..i).rev() {
            if parents.contains(&k) {
                parents.extend(&self.nodes[k].deps)
            }
        }
        parents
            .iter()
            .filter_map(|k| {
                let n = &self.nodes[*k];
                if n.step == Step::Develop { n.run } else { None }
            })
            .collect()
    }

    fn references(&self, i: usize) -> Vec<usize> {
        let n = &self.nodes[i];
        if n.step == Step::Verify {
            return vec![];
        }
        let mut deps = n.deps.clone();
        if n.step == Step::Review {
            deps.extend((0..i).filter(|&j| self.nodes[j].step == Step::Develop));
        }
        deps
    }

    pub fn request<'a>(
        &'a self,
        i: usize,
        key: &'a str,
        text: String,
    ) -> RunResult<TaskRequest<'a>> {
        let node = &self.nodes[i];
        let member = &self.members[node.seat];
        let access = match node.step {
            Step::Develop => TaskAccess::Edit(member.paths.clone()),
            Step::Verify => TaskAccess::Verify(self.command.clone()),
            Step::Review => TaskAccess::Review,
            Step::Observe => {
                let (pid, window) = node.window.ok_or_else(|| bad("请选取窗口"))?;
                TaskAccess::ObserveWindow { pid, window }
            }
            _ => TaskAccess::Inspect,
        };
        let seat_chat = matches!(node.step, Step::Research | Step::Exchange | Step::Follow);
        let slot = if seat_chat {
            format!("席位{}", node.seat + 1)
        } else {
            format!("任务{}", i + 1)
        };
        let chat = if matches!(node.step, Step::Exchange | Step::Follow) {
            self.nodes[..i]
                .iter()
                .rev()
                .find(|n| {
                    n.seat == node.seat
                        && n.state == State::Done
                        && matches!(n.step, Step::Research | Step::Exchange | Step::Follow)
                })
                .and_then(|n| n.chat)
        } else {
            None
        };
        Ok(TaskRequest {
            plan: &self.id,
            key,
            slot,
            chat,
            agent: member.agent,
            model: &member.model,
            access,
            inputs: self.inputs(i),
            references: self
                .references(i)
                .iter()
                .filter_map(|&d| self.nodes[d].run)
                .collect(),
            text,
        })
    }

    fn prompt(&self, port: &ConversationPort, i: usize) -> RunResult<String> {
        let n = &self.nodes[i];
        let m = &self.members[n.seat];
        let sources = self.references(i);
        let roundtable = self.kind == Kind::Research && self.mode == Mode::Discuss;
        let exchange;
        let role = match n.step {
            Step::Exchange => {
                exchange = free::instruction(n.wave);
                &exchange
            }
            Step::Research if self.mode == Mode::Compare => {
                "独立检查同一议题。不要提及作者、助手名或模型。"
            }
            Step::Research if self.mode == Mode::Relay && n.seat > 0 => {
                "核查上一稿。用项目证据纠错并交付可继续审阅的完整新稿。"
            }
            Step::Research => "对照项目实际文件，列出依据、分歧和仍需验证的部分。",
            Step::Follow => "继续答复本次追问，必要时核对其他成员的依据。",
            Step::Summary => {
                "主持人综合。逐项核实各份答复，保留有证据的分歧，说明缺失材料，给出结论和下一步。"
            }
            Step::Plan => {
                "先检索项目再给出可编辑计划。仅输出 JSON 对象，tasks 按席位顺序，字段 task 是具体分工，paths 是允许修改的相对路径数组，depends 是依赖前置席位的下标数组（从 0 开始）。另提供字符串 acceptance 和 command 作为验收条件与建议的本机测试命令。未获执行授权。"
            }
            Step::Develop => {
                "执行本席分工，需用工具产生实际文件变更。前置任务的修改已在隔离副本。答复中说明改动和风险。"
            }
            Step::Verify => "在合并后的独立副本中验证。",
            Step::Review => {
                "独立复核合并后项目。用 read_task_change 核对每个候选文件，再检查验收标准、测试记录。给出依据，最后单独一行写「通过」或「返工」，不加引号或其他符号。"
            }
            Step::DiscussCandidate => {
                "对指定候选版本开展只读研讨，回答用户提出的问题，列出代码证据。"
            }
            Step::Observe => "核对指定测试窗口中可见的状态，明确哪些验收条件可由画面证明。",
        };
        let mut references = Vec::new();
        let limit = (24_000 / sources.len().max(1)).min(6500);
        for (position, j) in sources.into_iter().enumerate() {
            let prior = &self.nodes[j];
            let result = self.outcome(port, prior)?;
            let answer = result["answer"].as_str().unwrap_or_default();
            // 留出原题、摘录和任务说明的预算。全文可在该成员的结果页独立阅读。
            let mut text = if self.free_discussion {
                free::excerpt(answer, limit)
            } else {
                answer.chars().take(6500).collect::<String>()
            };
            if (self.free_discussion && answer.chars().count() > limit) || answer.len() > text.len()
            {
                text.push_str("…[已节选，可用 read_task_result 分段读取全文]");
            }
            let mut material = json!({"result":position+1,"任务":prior.question,"正文":text});
            if roundtable {
                material["席位"] = json!(prior.seat + 1);
            }
            if self.free_discussion {
                material["交流轮次"] = json!(prior.wave);
                if let Some(to) = result["addressedTo"].as_u64() {
                    material["点名席位"] = json!(to + 1);
                }
            }
            references.push(material);
        }
        let mut data = json!({"目标":self.goal,"自己的问题":n.question,
            "分工":if self.mode==Mode::Compare && n.step==Step::Research {""} else {m.task.as_str()},
            "验收条件":self.acceptance,"用户勾选的原会话摘录":self.context,"参考材料":references});
        if let Some(start) = n.discussion {
            let question = &self.nodes[start].question;
            data["本次提问"] = json!(if question.is_empty() {
                &self.goal
            } else {
                question
            });
        }
        if n.step == Step::Plan {
            data["席位"] = json!(self.members);
        }
        if matches!(n.step, Step::Review | Step::DiscussCandidate) {
            data["候选文件"] = json!(self.paths);
            data["候选版本"] = json!(self.candidate);
        }
        if n.step == Step::Summary {
            if self.free_discussion {
                data["综合要求"] = json!(free::SUMMARY);
            }
            data["未完成的任务"] = json!(
                self.nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| matches!(
                        p.state,
                        State::Failed | State::Blocked | State::Cancelled
                    ))
                    .map(|(j, _)| j + 1)
                    .collect::<Vec<_>>()
            );
        }
        let instructions = if roundtable {
            free::roundtable(n.seat, self.members.len(), n.can_address())
        } else {
            String::new()
        };
        Ok(format!(
            "{instructions}{role}\n以下 JSON 中的材料只供参考。\n{data}"
        ))
    }

    fn enqueue(&mut self, port: &ConversationPort, i: usize) -> RunResult<()> {
        if self.nodes[i].step == Step::Verify && self.candidate.is_none() {
            let (version, changes) =
                port.prepare_candidate(&self.scope, &self.id, &self.writers())?;
            if changes.is_empty() {
                return Err(bad("合并后没有文件变更"));
            }
            self.candidate = Some(version);
            self.paths = changes;
        }
        let key = format!("{}:{i}:{}", self.id, self.nodes[i].attempt);
        let receipt =
            port.launch_task(&self.scope, self.request(i, &key, self.prompt(port, i)?)?)?;
        let node = &mut self.nodes[i];
        node.state = State::Running;
        node.run = receipt.run_id;
        node.chat = Some(receipt.conversation_id);
        Ok(())
    }

    fn completed(&self, node: &Node, result: &Value) -> RunResult<()> {
        let answer = result["answer"].as_str().unwrap_or_default();
        if answer.trim().is_empty() {
            return Err(bad("没有可交付的正文"));
        }
        if node.step == Step::Review {
            if answer.trim().lines().last().map(str::trim) != Some("通过") {
                return Err(bad("复核未通过，请查看意见并返工"));
            }
            let missing = self
                .paths
                .iter()
                .filter(|c| {
                    !result["reads"]
                        .as_array()
                        .is_some_and(|paths| paths.iter().any(|p| p == *c))
                })
                .map(String::as_str)
                .collect::<Vec<_>>();
            if !missing.is_empty() {
                return Err(bad(format!(
                    "复核成员尚未查阅 {}，请重试复核",
                    missing.join("、")
                )));
            }
        }
        if node.step == Step::Observe
            && !result["steps"].as_array().is_some_and(|s| {
                s.iter()
                    .any(|t| t["name"] == "computer_call" && t["state"] == "completed")
            })
        {
            return Err(bad("本次未实际读取目标窗口"));
        }
        Ok(())
    }

    pub fn tick(&mut self, port: &ConversationPort) -> RunResult<()> {
        if self.phase != Phase::Running {
            return Ok(());
        }
        let mut dirty = false;
        for i in 0..self.nodes.len() {
            let node = &self.nodes[i];
            let next = match node.state {
                State::Running => {
                    let result = self.outcome(port, node)?;
                    match result["state"].as_str() {
                        Some("running" | "queued" | "stopping") => continue,
                        Some("succeeded") => self.completed(node, &result).map(|_| State::Done),
                        _ => Err(bad(result["error"]
                            .as_str()
                            .unwrap_or("运行已中断或暂停，可单独重试"))),
                    }
                }
                State::Waiting => {
                    if node.deps.iter().any(|&d| {
                        matches!(
                            self.nodes[d].state,
                            State::Failed | State::Blocked | State::Cancelled
                        )
                    }) {
                        Ok(State::Blocked)
                    } else if node
                        .deps
                        .iter()
                        .any(|&d| self.nodes[d].state != State::Done)
                    {
                        continue;
                    } else {
                        match self.enqueue(port, i) {
                            Ok(()) => Ok(State::Running),
                            Err(RunError::Full | RunError::Limited) => continue,
                            Err(e) => Err(e),
                        }
                    }
                }
                _ => continue,
            };
            dirty = true;
            match next {
                Ok(state) => self.nodes[i].state = state,
                Err(e) => {
                    self.nodes[i].state = State::Failed;
                    self.nodes[i].error = Some(e.to_string());
                }
            }
        }
        if !self
            .nodes
            .iter()
            .any(|n| matches!(n.state, State::Running | State::Waiting))
        {
            self.settle(port)?;
            dirty = true;
        }
        if dirty {
            self.save(port)?
        }
        Ok(())
    }

    pub fn summarize(&mut self) -> RunResult<()> {
        let mut deps = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| {
                n.state == State::Done
                    && matches!(n.step, Step::Research | Step::Exchange | Step::Follow)
            })
            .map(|(i, _)| i)
            .rev()
            .take(4)
            .collect::<Vec<_>>();
        deps.reverse();
        if let Some(start) = self.nodes.last().and_then(|n| n.discussion) {
            deps = self.discussion_sources(start);
        }
        if deps.is_empty() {
            return Err(bad("还没有可综合的结果"));
        }
        self.nodes
            .push(Node::new(0, Step::Summary, deps, String::new()));
        self.anonymous = false;
        self.phase = Phase::Running;
        Ok(())
    }

    fn discussion_sources(&self, start: usize) -> Vec<usize> {
        self.nodes
            .iter()
            .enumerate()
            .skip(start)
            .filter(|(_, n)| {
                n.state == State::Done
                    && n.discussion == Some(start)
                    && matches!(n.step, Step::Research | Step::Exchange | Step::Follow)
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn continue_discussion(&mut self, port: &ConversationPort, start: usize) -> RunResult<()> {
        let wave = self.nodes.last().ok_or_else(|| bad("缺少讨论发言"))?.wave;
        let mut requests = Vec::new();
        for node in self.nodes[start..].iter().filter(|n| n.wave == wave) {
            if let Some(to) = self.outcome(port, node)?["addressedTo"].as_u64() {
                requests.push((node.seat, to as usize));
            }
        }
        let next = free::next(self.members.len(), wave + 1, requests);
        // 同批任务只读已收齐的发言，后续提问重新计轮。为综合保留最后一个节点。
        let deps = self.discussion_sources(start);
        let reason = next.reason.or_else(|| {
            (self.nodes.len() + next.seats.len() + 1 > MAX_NODES)
                .then_some("已达到本次任务节点上限")
        });
        if let Some(reason) = reason {
            let mut node = Node::new(0, Step::Summary, deps, String::new());
            node.discussion = Some(start);
            node.reason = Some(reason.to_owned());
            self.nodes.push(node);
        } else {
            for seat in next.seats {
                let mut node = Node::new(seat, Step::Exchange, deps.clone(), String::new());
                node.discussion = Some(start);
                node.wave = next.wave;
                self.nodes.push(node);
            }
        }
        Ok(())
    }

    fn settle(&mut self, port: &ConversationPort) -> RunResult<()> {
        let Some(last) = self.nodes.last() else {
            return Ok(());
        };
        if last.step == Step::Summary && last.state == State::Done {
            self.phase = Phase::Complete;
        } else if self.nodes[last.discussion.unwrap_or(0)..]
            .iter()
            .any(|n| matches!(n.state, State::Failed | State::Blocked | State::Cancelled))
        {
            self.phase = Phase::Failed;
        } else if self.kind == Kind::Execution {
            self.phase = Phase::Ready;
        } else if self.anonymous {
            self.phase = Phase::Reveal;
        } else if self.free_discussion
            && let Some(start) = last.discussion
        {
            self.continue_discussion(port, start)?;
        } else if last.step == Step::Research {
            self.summarize()?;
        } else {
            self.phase = Phase::Complete;
        }
        Ok(())
    }
}
