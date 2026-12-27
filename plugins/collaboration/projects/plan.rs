//! 计划由服务端维护。客户端只提交目标、席位和显式用户动作，不能回传运行状态、候选文件或审查结论。
use super::super::free;
use super::*;

pub const MAX_NODES: usize = 128;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Research,
    Proposal,
    Execution,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Discuss,
    Compare,
    Relay,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub agent: i64,
    pub model: String,
    pub name: String,
    #[serde(default)]
    pub task: String,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub depends: Vec<usize>,
    #[serde(default)]
    pub review_only: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub id: String,
    pub kind: Kind,
    pub goal: String,
    pub mode: Mode,
    #[serde(default)]
    pub free_discussion: bool,
    pub members: Vec<Member>,
    pub workspace: i64,
    pub permission: PermissionMode,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub acceptance: String,
    #[serde(default)]
    pub context: Vec<Value>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Running,
    Reveal,
    Complete,
    Ready,
    Applied,
    Paused,
    Cancelled,
    Failed,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Plan,
    Research,
    Exchange,
    Follow,
    Summary,
    Develop,
    Verify,
    Review,
    DiscussCandidate,
    Observe,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Waiting,
    Running,
    Done,
    Failed,
    Blocked,
    Cancelled,
    Superseded,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Node {
    pub seat: usize,
    pub step: Step,
    #[serde(default)]
    pub wave: usize,
    /// 本次全体提问的第一个节点。单独追问没有讨论起点。
    pub discussion: Option<usize>,
    pub reason: Option<String>,
    pub state: State,
    pub deps: Vec<usize>,
    pub question: String,
    pub attempt: usize,
    pub run: Option<i64>,
    pub chat: Option<i64>,
    pub error: Option<String>,
    pub window: Option<(i32, u32)>,
    pub previous: Vec<i64>,
}

impl Node {
    pub fn new(seat: usize, step: Step, deps: Vec<usize>, question: String) -> Self {
        Self {
            seat,
            step,
            wave: 0,
            discussion: None,
            reason: None,
            state: State::Waiting,
            deps,
            question,
            attempt: 1,
            run: None,
            chat: None,
            error: None,
            window: None,
            previous: vec![],
        }
    }
    pub fn can_address(&self) -> bool {
        self.discussion.is_some()
            && self.wave < free::MAX_WAVES
            && matches!(self.step, Step::Research | Step::Follow | Step::Exchange)
    }

    pub fn reset(&mut self) {
        self.state = State::Waiting;
        if let Some(run) = self.run.take() {
            self.previous.push(run)
        }
        self.attempt += 1;
        self.error = None;
        self.chat = None;
    }
}

#[derive(Serialize, Deserialize)]
pub struct Plan {
    #[serde(skip)]
    pub revision: i64,
    pub id: String,
    pub kind: Kind,
    pub scope: ProjectScope,
    pub goal: String,
    pub mode: Mode,
    #[serde(default)]
    pub free_discussion: bool,
    pub members: Vec<Member>,
    pub context: Vec<Value>,
    pub command: String,
    pub acceptance: String,
    pub phase: Phase,
    pub nodes: Vec<Node>,
    pub anonymous: bool,
    pub candidate: Option<String>,
    pub paths: Vec<String>,
    pub issue: Option<String>,
}

fn overlaps(first: &[String], second: &[String]) -> bool {
    first.iter().any(|a| {
        second.iter().any(|b| {
            a == "."
                || b == "."
                || a == b
                || a.starts_with(&format!("{b}/"))
                || b.starts_with(&format!("{a}/"))
        })
    })
}

impl Plan {
    pub fn create(start: Start, port: &ConversationPort, owner: i64) -> RunResult<Self> {
        if start.free_discussion && (start.kind != Kind::Research || start.mode != Mode::Discuss) {
            return Err(bad("只有项目研讨的圆桌讨论可以开启自由讨论"));
        }
        if !super::super::records::is_id(&start.id)
            || !(2..=4).contains(&start.members.len())
            || start.goal.trim().is_empty()
            || start.goal.chars().count() > 8000
            || start.command.len() > 8192
            || start.acceptance.chars().count() > 4000
            || start.members.iter().any(|m| {
                m.agent <= 0
                    || m.model.is_empty()
                    || m.name.len() > 256
                    || m.model.len() > 512
                    || m.task.chars().count() > 3000
                    || m.depends.len() > 4
                    || m.paths.len() > 64
            })
        {
            return Err(bad("请填写有效议题和 2 至 4 个席位"));
        }
        let scope = port.bind_project(
            owner,
            start.workspace,
            start.members[0].agent,
            start.permission,
        )?;
        if !start.version.is_empty() && scope.version != start.version {
            return Err(bad("项目内容已变化，请重新预检"));
        }
        let anonymous = start.kind == Kind::Research && start.mode == Mode::Compare;
        let mut plan = Self {
            revision: 0,
            id: start.id,
            kind: start.kind,
            scope,
            goal: start.goal,
            mode: start.mode,
            free_discussion: start.free_discussion,
            members: start.members,
            context: start.context,
            command: start.command,
            acceptance: start.acceptance,
            phase: Phase::Running,
            nodes: vec![],
            anonymous,
            candidate: None,
            paths: vec![],
            issue: None,
        };
        match plan.kind {
            Kind::Research => {
                for i in 0..plan.members.len() {
                    let deps = if plan.mode == Mode::Relay && i > 0 {
                        vec![i - 1]
                    } else {
                        vec![]
                    };
                    let mut node = Node::new(i, Step::Research, deps, String::new());
                    node.discussion = plan.free_discussion.then_some(0);
                    plan.nodes.push(node);
                }
            }
            Kind::Proposal => plan
                .nodes
                .push(Node::new(0, Step::Plan, vec![], String::new())),
            Kind::Execution => plan.development()?,
        }
        // 先核对整组授权，避免成员 A 已经读取项目后才发现 B 无法参与。
        for i in 0..plan.nodes.len() {
            let task = plan.request(i, "preflight", String::new())?;
            port.check_task(&plan.scope, &task)?;
        }
        Ok(plan)
    }

    fn development(&mut self) -> RunResult<()> {
        if self.command.trim().is_empty() || self.acceptance.trim().is_empty() {
            return Err(bad("请明确验收条件和在隔离副本运行的测试命令"));
        }
        let mut reviewer = self.members.len() - 1;
        // 编辑器按拓扑顺序排列。只允许依赖前面的开发席位，从输入端消除环。
        for (seat, m) in self.members.iter().enumerate() {
            if m.review_only {
                if seat != self.members.len() - 1 {
                    return Err(bad("独立复核席位请放在最后"));
                }
                reviewer = seat;
                continue;
            }
            if m.task.trim().is_empty()
                || m.paths.is_empty()
                || m.depends.iter().any(|i| *i >= seat)
            {
                return Err(bad("开发席位需填写任务和文件范围，且只能依赖前面的席位"));
            }
            let mut deps = m.depends.clone();
            for i in 0..seat {
                if overlaps(&self.members[i].paths, &m.paths) {
                    deps.push(i)
                }
            }
            deps.sort_unstable();
            deps.dedup();
            self.nodes
                .push(Node::new(seat, Step::Develop, deps, m.task.clone()));
        }
        let test = self.nodes.len();
        self.nodes.push(Node::new(
            0,
            Step::Verify,
            (0..test).collect(),
            self.command.clone(),
        ));
        self.nodes.push(Node::new(
            reviewer,
            Step::Review,
            vec![test],
            self.acceptance.clone(),
        ));
        Ok(())
    }

    pub fn load(port: &ConversationPort, owner: i64, key: &str) -> RunResult<Self> {
        let (revision, body) = port.load_plan(owner, key)?;
        let mut plan: Self = serde_json::from_str(&body).map_err(|_| bad("项目任务记录损坏"))?;
        if plan.id != key
            || plan.scope.owner != owner
            || port.project_id(owner)? != plan.scope.project
        {
            return Err(bad("项目任务归属已变更"));
        }
        plan.revision = revision;
        Ok(plan)
    }

    pub fn save(&mut self, port: &ConversationPort) -> RunResult<()> {
        let title = self
            .goal
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(56)
            .collect::<String>();
        let category = match self.kind {
            Kind::Research => "研讨",
            Kind::Proposal => "计划",
            Kind::Execution => "协作",
        };
        let title = format!("{category} · {title}");
        self.revision = port.store_plan(
            &self.scope,
            &self.id,
            &title,
            &serde_json::to_string(&self).map_err(bad)?,
            self.revision,
            self.phase == Phase::Running,
        )?;
        Ok(())
    }

    pub fn outcome(&self, port: &ConversationPort, node: &Node) -> RunResult<Value> {
        let Some(run) = node.run else {
            return Ok(Value::Null);
        };
        let mut result = port.task_result(&self.scope, &self.id, run)?;
        if node.can_address()
            && let Some(raw) = result["answer"].as_str()
        {
            let names = self.members.iter().map(|m| m.name.as_str());
            result["addressedTo"] = json!(free::target(raw, node.seat, names));
        }
        Ok(result)
    }

    pub fn view(&self, port: &ConversationPort) -> RunResult<Value> {
        let mut view = json!({"id":self.id,"owner":self.scope.owner,"scope":self.scope,"kind":self.kind,"mode":self.mode,
            "free_discussion":self.free_discussion,
            "goal":self.goal,"phase":self.phase,"anonymous":self.anonymous,"issue":self.issue,"revision":self.revision,
            "candidate":self.candidate,"command":self.command,"acceptance":self.acceptance,"members":self.members,
            "context":self.context,"nodes":self.nodes,
            "paths":self.paths});
        for (i, node) in self.nodes.iter().enumerate() {
            let mut result = self.outcome(port, node)?;
            if let Some(obj) = result.as_object_mut() {
                obj.remove("reads");
                obj.remove("agent");
            }
            view["nodes"][i]["result"] = result;
        }
        Ok(view)
    }

    pub fn writers(&self) -> Vec<i64> {
        self.nodes
            .iter()
            .filter(|n| n.step == Step::Develop && n.state == State::Done)
            .filter_map(|n| n.run)
            .collect()
    }
}
