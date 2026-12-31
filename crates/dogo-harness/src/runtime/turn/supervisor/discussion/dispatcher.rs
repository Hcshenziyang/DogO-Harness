//! 一次运行一个事件循环。只有调度者能派工和提交讨论，执行者并发推进，
//! 每个结果按 (run, discussion_id, agent_id) 回到原发言。无独立后台进程，也不轮询模型。
use super::super::report::ReportIssue;
use super::{
    Action, Response, Result, TurnRunner, Value, Window, actions, answer_fields, json, lane,
};
use crate::events::{RunActor, RunEventKind, step_log::StepLog};
use crate::store::StepKind;
use dogo_agent::Error;
use futures_util::{
    future::BoxFuture,
    stream::{FuturesUnordered, StreamExt},
};
use std::collections::HashMap;
use tokio::sync::{mpsc, watch};

type Sender = mpsc::UnboundedSender<Value>;
enum Event {
    Decision {
        id: i64,
        step: i64,
        main: usize,
        action: Result<Action>,
    },
    Finished {
        id: i64,
        result: Result<Value>,
    },
}

pub(in crate::runtime::turn::supervisor) struct Dispatcher<'a, 'r> {
    runner: &'a TurnRunner<'r>,
    window: watch::Receiver<Window>,
    live: HashMap<i64, Sender>,
    events: FuturesUnordered<BoxFuture<'a, Event>>,
    deciding: bool,
    receipts: HashMap<i64, Value>,
    attempts: HashMap<i64, u8>,
}

impl<'a, 'r: 'a> Dispatcher<'a, 'r> {
    pub(in crate::runtime::turn::supervisor) fn new(
        runner: &'a TurnRunner<'r>,
        window: watch::Receiver<Window>,
    ) -> Self {
        Self {
            runner,
            window,
            live: HashMap::new(),
            events: FuturesUnordered::new(),
            deciding: false,
            receipts: HashMap::new(),
            attempts: HashMap::new(),
        }
    }

    pub(in crate::runtime::turn::supervisor) async fn serve(mut self) -> Error {
        match self.listen().await {
            Err(e) => e,
            Ok(()) => "调度事件循环意外结束".into(),
        }
    }

    fn notify(&self) {
        self.runner.steering.changed_discussion();
        self.runner.observation.publish(
            Some(RunActor::new(self.window.borrow().agent)),
            RunEventKind::StateChanged,
        );
    }

    async fn listen(&mut self) -> Result<()> {
        let runner = self.runner;
        runner.store.interrupt_discussion_agents(runner.run_id)?;
        loop {
            if !self.deciding && runner.steering.pending_discussion() {
                self.next_question()?;
            }
            tokio::select! {
                Some(event)=self.events.next(),if !self.events.is_empty()=>self.apply(event)?,
                _=runner.steering.incoming()=>{
                    // 只通知已经由持久化状态标为中断的执行者。直接调整主线不广播。
                    if !self.live.is_empty(){
                        for row in runner.store.discussion_agents(runner.run_id)? {
                            if row["status"]=="interrupted" && let Some(tx)=row["id"].as_i64().and_then(|id| self.live.get(&id)){
                                let _=tx.send(json!({"action":"stop_agent"}));
                            }
                        }
                    }
                },
            }
        }
    }

    fn next_question(&mut self) -> Result<()> {
        let runner = self.runner;
        for item in runner.store.discussions(runner.run_id)? {
            if item["status"] != "pending" {
                continue;
            }
            let id = item["id"].as_i64().ok_or("讨论编号缺失")?;
            if item["superseded"] == true {
                self.fail(id, "直接引导已取代这条发言。")?;
                continue;
            }
            // 等待某个执行者的讨论不占住下一条用户发言的调度通道。
            if item["agents"].as_array().is_some_and(|agents| {
                agents
                    .iter()
                    .any(|a| matches!(a["status"].as_str(), Some("running" | "paused")))
            }) {
                continue;
            }
            let n = self.attempts.entry(id).or_default();
            if *n >= 12 {
                self.fail(id, "本条讨论连续调度未得到可交付结果。")?;
                continue;
            }
            *n += 1;
            let window = self.window.borrow().clone();
            let receipt = self.receipts.remove(&id);
            let main = runner.steering.execution_status().0;
            let step = runner.store.begin_step(
                runner.run_id,
                window.agent,
                StepKind::Control,
                "supervisor_discussion",
                None,
                Some(if receipt.is_some() {
                    "控制回执"
                } else if item["agents"].is_array() {
                    "独立执行结果"
                } else {
                    "讨论中"
                }),
            )?;
            self.deciding = true;
            self.events.push(Box::pin(async move {
                let action = window.request(runner, step, &item, receipt.as_ref()).await;
                Event::Decision {
                    id,
                    step,
                    main,
                    action,
                }
            }));
            break;
        }
        Ok(())
    }

    fn apply(&mut self, event: Event) -> Result<()> {
        let runner = self.runner;
        match event {
            Event::Finished { id, result } => {
                self.live.remove(&id);
                let (status, detail) = match result {
                    Ok(data) if data["stopped"] == true => ("stopped", data),
                    Ok(data) if data["status"] == "partial" => ("partial", data),
                    Ok(data) if data["blocked"] == true => ("blocked", data),
                    Ok(data) => ("completed", data),
                    Err(error) => {
                        // 不公开模型、工具、存储层的原始错误。报告校验只提供固定分类。
                        let reason = error
                            .downcast_ref::<ReportIssue>()
                            .map(|e| e.message())
                            .unwrap_or("独立执行未完成，可查看执行追踪。");
                        (
                            "failed",
                            json!({"blocked":true,"report":reason,"blocker":reason,"public_blocker":reason}),
                        )
                    }
                };
                runner
                    .store
                    .update_discussion_agent(runner.run_id, id, status, &detail)?;
                self.notify();
            }
            Event::Decision {
                id,
                step,
                main,
                action,
            } => {
                self.deciding = false;
                let stale = runner
                    .store
                    .discussions(runner.run_id)?
                    .iter()
                    .find(|r| r["id"] == id)
                    .is_none_or(|r| r["superseded"] == true || r["status"] != "pending");
                let reply_only =
                    matches!(&action,Ok(Action::Answer(v)) if v.get("instruction").is_none());
                let decision = if stale || !reply_only && !runner.steering.accept_reply(false) {
                    Err("新要求已生效".into())
                } else {
                    action.and_then(|a| self.dispatch(id, main, a))
                };
                let (status, detail) = match decision {
                    Ok(description) => ("completed", description),
                    Err(_) => {
                        if !runner.store.paused(runner.run_id)? {
                            self.fail(
                                id,
                                if stale {
                                    "直接引导已取代先前讨论。"
                                } else {
                                    "请求未完成或调度操作无效，没有把这条消息改投给原执行者。"
                                },
                            )?;
                        }
                        ("failed", "本次讨论未下发新调整")
                    }
                };
                runner.store.update_step(step, status, Some(detail))?;
                self.notify();
            }
        }
        Ok(())
    }

    fn dispatch(&mut self, id: i64, main: usize, action: Action) -> Result<&'static str> {
        let runner = self.runner;
        let (name, args) = match action {
            Action::Answer(decision) => return self.publish(id, decision),
            Action::Invoke(name, args) => (name, args),
        };
        let mut receipt = json!({"operation":name,"status":"accepted"});
        let mut immediate = None;
        let mut instruction = None;
        match name.as_str() {
            _ if super::super::workspaces::operation(&name) => {
                let scope = self.window.borrow().scope.clone();
                receipt = scope.manage(runner, &name, &args)?;
            }
            "spawn_agent" | "execute_agent" | "assign_agent" | "review_agent"
            | "parallel_agents" => {
                let Ok(jobs) = actions::jobs(&name, args.clone()) else {
                    self.receipts.insert(
                        id,
                        json!({"operation":name,"status":"rejected","executed":false,
                        "reason":"分工参数格式、权限模式或容量不符合工具声明"}),
                    );
                    return Ok("未启动，分工参数无效");
                };
                let scope = self.window.borrow().scope.clone();
                let previous = runner.store.discussion_agents(runner.run_id)?;
                if let Some(error) = jobs
                    .iter()
                    .find_map(|spec| scope.validate_spec(runner, spec).err())
                {
                    self.receipts.insert(
                        id,
                        json!({"operation":name,"status":"rejected","executed":false,
                        "reason":error.to_string()}),
                    );
                    return Ok("未启动，分工超出当前可用范围");
                }
                if self.live.len() + jobs.len() > 8 || previous.len() + jobs.len() > 32 {
                    self.receipts.insert(id,json!({"operation":name,"status":"rejected","executed":false,
                        "reason":"本轮独立执行名额不足","available":(8usize.saturating_sub(self.live.len())).min(32usize.saturating_sub(previous.len()))}));
                    return Ok("未启动，独立执行已达本轮上限");
                }
                if let Some(board) = args.get("board") {
                    runner.store.set_discussion_board(runner.run_id, board)?;
                }
                let mut prepared: Vec<(Value, lane::Prepared)> = Vec::new();
                for mut spec in jobs {
                    match scope.prepare(runner, &mut spec) {
                        Ok(job) => prepared.push((spec, job)),
                        Err(error) => {
                            for (spec, job) in prepared {
                                drop(job);
                                if spec.get("workspace").is_some() {
                                    scope.manage(
                                        runner,
                                        "release_workspace",
                                        &json!({"workspace_id":spec["workspace_id"]}),
                                    )?;
                                }
                            }
                            self.receipts.insert(id,json!({"status":"rejected","operation":name,"executed":false,"reason":error.to_string()}));
                            return Ok("未启动，请核对工作区");
                        }
                    }
                }
                for (spec, job) in prepared {
                    let agent = runner
                        .store
                        .start_discussion_agent(runner.run_id, id, &spec)?;
                    if agent <= 0 {
                        return Err("该讨论暂不能继续分派".into());
                    }
                    runner.steering.independent(id);
                    let (tx, rx) = mpsc::unbounded_channel();
                    self.live.insert(agent, tx);
                    let scope = scope.clone();
                    self.events.push(Box::pin(async move {
                        let result = lane::run(runner, scope, agent, spec, job, rx).await;
                        Event::Finished { id: agent, result }
                    }));
                }
                // 成功启动的新分工已有单独的数量预算。连续控制回执的防空转计数不限制补查。
                self.attempts.remove(&id);
                return Ok("独立分派，等待结果");
            }
            "read_agent_report" => {
                receipt = super::reports::page(
                    &runner.store.discussion_agents(runner.run_id)?,
                    id,
                    &args,
                );
            }
            "list_agents" => receipt["status"] = json!("当前执行者列于 agents"),
            "organize_task" | "manage_knowledge" | "remember_and_reply" => {
                if let Some(board) = args.get("board") {
                    runner.store.set_discussion_board(runner.run_id, board)?;
                }
                if let Some(q) = args["query"].as_str() {
                    if q.chars().count() > 128 {
                        return Err("查询过长".into());
                    }
                    receipt["query"] = json!(q);
                }
                immediate = args["answer"].as_str();
            }
            "pause_task" => {
                let reason = args["message"].as_str().ok_or("暂停需要给出原因")?;
                self.publish(
                    id,
                    json!({"answer":reason,"reason":"调度 Agent 请求暂停整个任务。"}),
                )?;
                runner
                    .service
                    .pause(runner.conversation_id, runner.run_id)
                    .map_err(|_| "任务未暂停")?;
                return Ok("请求暂停");
            }
            _ => {
                let (target, command) = actions::command(&name, &args)?;
                receipt["agent_id"] = json!(target);
                if target == "main" {
                    if main == 0 || main != runner.steering.execution_status().0 {
                        receipt["status"] = json!("执行者已提交或发生变化，未操作");
                    } else if name == "adjust_resources"
                        && let Some(model) = args["model"].as_str()
                        && !self.window.borrow().resources["choices"]
                            .as_array()
                            .is_some_and(|choices| choices.iter().any(|m| m["model"] == model))
                    {
                        // 该工具同时面向主线和独立执行者，主线另按自己的可选列表预检。
                        self.receipts.insert(
                            id,
                            json!({"operation":name,"status":"rejected","executed":false,
                            "reason":"主执行模型不在本轮 main_choices 中"}),
                        );
                        return Ok("未调整主执行模型");
                    } else if name == "update_assignment" {
                        instruction = command["message"].as_str().map(str::to_owned);
                        immediate = Some(
                            args["answer"]
                                .as_str()
                                .unwrap_or("已向当前执行者提交调整。"),
                        );
                    } else if name == "request_report" {
                        receipt["actions"] = json!(runner.store.run_actions(runner.run_id)?);
                        receipt["batches"] = json!(runner.steering.batches());
                    } else if !runner.steering.control_execution(main, command) {
                        receipt["status"] = json!("执行者已变更，未操作");
                    }
                } else {
                    let agent = target.parse::<i64>()?;
                    let Some(tx) = self.live.get(&agent) else {
                        self.receipts.insert(
                            id,
                            json!({"status":"执行者已结束或编号无效，未操作","agent_id":target}),
                        );
                        return Ok("执行者已结束");
                    };
                    if name == "pause_agent" || name == "resume_agent" {
                        let status = if name == "pause_agent" {
                            "paused"
                        } else {
                            "running"
                        };
                        if !runner.store.update_discussion_agent(
                            runner.run_id,
                            agent,
                            status,
                            &json!({}),
                        )? {
                            return Err("执行者状态已变化".into());
                        }
                    }
                    tx.send(command).map_err(|_| "执行者已结束")?;
                }
                immediate = immediate.or_else(|| args["answer"].as_str());
            }
        }
        if let Some(text) = immediate {
            let answer = answer_fields(
                Response {
                    answer: text.to_owned(),
                    reason: args["reason"].as_str().unwrap_or("已处理本条讨论。").into(),
                    instruction,
                    board: None,
                    revisit_after: None,
                },
                id,
            )?;
            return self.publish(id, answer);
        }
        self.receipts.insert(id, receipt);
        Ok("已提交调度操作")
    }

    fn fail(&self, id: i64, reason: &str) -> Result<()> {
        self.publish(
            id,
            json!({"failed":true,"answer":"本条讨论未完成，可重新发送。","reason":reason}),
        )?;
        Ok(())
    }

    fn publish(&self, id: i64, mut decision: Value) -> Result<&'static str> {
        let runner = self.runner;
        let deadline = decision["revisit_after"]
            .as_u64()
            .map(|n| runner.steering.batches().saturating_add(n as usize));
        if let Some(batch) = deadline {
            decision["deadline_batch"] = json!(batch);
        }
        let instruction = decision["instruction"].as_str();
        let replacement = json!({"failed":true,"answer":"已收到更新的直接引导，本条讨论未调整执行。","reason":"直接引导优先。"});
        let mut failed = decision["failed"] == true;
        let saved = runner
            .steering
            .resolve_discussion(id, instruction, |ordinal, stale| {
                failed |= stale;
                runner.store.complete_discussion(
                    runner.run_id,
                    id,
                    if stale { &replacement } else { &decision },
                    ordinal,
                )
            })?;
        if !saved {
            runner.check_pause()?;
            return Err("讨论未能提交，已保留原消息".into());
        }
        if !failed && let Some(batch) = deadline {
            runner.steering.remind(id, batch);
        }
        self.notify();
        Ok(if failed {
            "未调整执行"
        } else if instruction.is_some() {
            "调整已下发"
        } else if deadline.is_some() {
            "继续执行，已预约复查"
        } else {
            "执行继续"
        })
    }
}
