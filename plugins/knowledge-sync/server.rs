//! 编译期可选。只通过 KnowledgePort 交换已发布的结构化摘要；离线时由宿主保存待发送版本。
mod profile;
use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use dogo_plugin_api::{
    ApiResult, KnowledgeHandle, PluginContext, PluginRouter, PluginSpec, SyncUnavailable, api_error,
};
use profile::{Profile, endpoint, valid_secret};
use reqwest::Client;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use uuid::Uuid;

pub const SPEC: PluginSpec = PluginSpec {
    id: "knowledge-sync",
    depends_on: &[],
    install: Some(install),
    compression: None,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Problem(&'static str);
type SyncResult<T> = Result<T, Problem>;
const REVOKED: Problem = Problem("设备未获授权，同步已停用，请解除绑定后重新配对");
const OFFLINE: Problem = Problem("同步服务暂时不可用，将稍后重试");
const BAD_DATA: Problem = Problem("服务响应无效，未应用本页变更");
impl From<SyncUnavailable> for Problem {
    fn from(_: SyncUnavailable) -> Self {
        Problem("本地同步状态无效，请检查项目关联或重新刷新")
    }
}
type Shared = Arc<Mutex<Relay>>;
struct Relay {
    host: KnowledgeHandle,
    profile: Option<Profile>,
    client: Client,
    problem: Option<Problem>,
    next_pull: Instant,
    retry_at: Instant,
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Pair { endpoint: String, code: String },
    Configure { enabled: bool, projects: Value },
    Sync,
    Unlink,
}

async fn request(
    client: &Client,
    url: String,
    token: Option<&str>,
    body: &Value,
) -> SyncResult<Value> {
    let mut req = client.post(url).json(body);
    if let Some(token) = token {
        req = req.bearer_auth(token);
    }
    let mut res = req.send().await.map_err(|_| OFFLINE)?;
    match res.status().as_u16() {
        200 => (),
        401 | 403 if token.is_some() => return Err(REVOKED),
        401 | 403 => return Err(Problem("配对码无效、已使用或已过期")),
        409 => return Err(Problem("同步版本冲突，保留本地更改，请核对服务端状态")),
        400 | 413 => return Err(Problem("同步服务拒绝了本次变更，待发送内容已保留")),
        _ => return Err(OFFLINE),
    }
    let mut bytes = vec![];
    while let Some(chunk) = res.chunk().await.map_err(|_| OFFLINE)? {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return Err(BAD_DATA);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| BAD_DATA)
}

impl Relay {
    fn status(&self) -> SyncResult<Value> {
        let mut state = self.host.summary()?;
        if let Some(err) = self.problem {
            state["last_error"] = json!(err.0);
        }
        Ok(state)
    }

    async fn pair(&mut self, address: &str, code: &str) -> SyncResult<()> {
        if self.profile.is_some() || std::path::Path::new(profile::PROFILE).exists() {
            return Err(Problem("请先解除本机绑定"));
        }
        let endpoint = endpoint(address)?;
        if !valid_secret(code) {
            return Err(Problem("配对码格式不正确"));
        }
        let data = request(
            &self.client,
            format!("{endpoint}/v1/pair"),
            None,
            &json!({"code":code}),
        )
        .await?;
        let token = data["token"]
            .as_str()
            .filter(|s| valid_secret(s))
            .ok_or(BAD_DATA)?;
        let device_id = data["device_id"]
            .as_str()
            .filter(|id| Uuid::parse_str(id).is_ok())
            .ok_or(BAD_DATA)?;
        let profile = Profile {
            endpoint,
            device_id: device_id.into(),
            token: token.into(),
        };
        profile.write()?;
        if self.host.bind(Some(device_id)).is_err() {
            Profile::remove()?;
            return Err(Problem("未能保存配对状态，请重新配对"));
        }
        self.profile = Some(profile);
        self.problem = None;
        self.next_pull = Instant::now();
        self.retry_at = Instant::now();
        Ok(())
    }

    async fn exchange(&self) -> SyncResult<()> {
        let p = self.profile.as_ref().ok_or(Problem("需要先配对"))?;
        // 每页独立提交。限制单次占用，剩余页面由下一次轮询继续。
        for _ in 0..8 {
            let batch = self.host.batch(&p.device_id)?;
            let response = request(
                &self.client,
                format!("{}/v1/sync", p.endpoint),
                Some(&p.token),
                &batch,
            )
            .await?;
            self.host.accept(&p.device_id, &batch, &response)?;
            if response["more"] == false && !self.host.dirty()? {
                return Ok(());
            }
        }
        Ok(())
    }

    async fn sync(&mut self) {
        let result = tokio::time::timeout(Duration::from_secs(10), self.exchange())
            .await
            .unwrap_or(Err(OFFLINE));
        self.problem = result.err();
        self.next_pull = Instant::now() + Duration::from_secs(6);
        self.retry_at =
            Instant::now() + Duration::from_secs(if self.problem.is_some() { 20 } else { 0 });
        if self.problem == Some(REVOKED) {
            // 保留设备名便于用户识别，停止外发及采用。重新授权需手动解除绑定。
            if let Ok(status) = self.host.summary() {
                let _ = self.host.configure(false, &status["projects"]);
            }
        }
    }

    async fn action(&mut self, action: Action) -> SyncResult<Value> {
        match action {
            Action::Pair { endpoint, code } => self.pair(&endpoint, code.trim()).await?,
            Action::Configure { enabled, projects } => {
                if enabled && self.problem == Some(REVOKED) {
                    return Err(REVOKED);
                }
                self.host.configure(enabled, &projects)?;
                self.next_pull = Instant::now();
                self.retry_at = Instant::now();
            }
            Action::Sync => {
                if self.host.summary()?["enabled"] != true {
                    return Err(Problem("请先启用同步"));
                }
                self.sync().await;
            }
            Action::Unlink => {
                Profile::remove()?;
                self.profile = None;
                self.host.bind(None)?;
                self.problem = None;
            }
        }
        self.status()
    }
}

fn reply(result: SyncResult<Value>) -> ApiResult {
    result
        .map(Json)
        .map_err(|p| api_error(StatusCode::BAD_REQUEST, p.0))
}
async fn list_items(State(shared): State<Shared>) -> ApiResult {
    reply(shared.lock().await.host.items().map_err(Into::into))
}
async fn status(State(shared): State<Shared>) -> ApiResult {
    reply(shared.lock().await.status())
}
async fn edit(State(shared): State<Shared>, Json(action): Json<Action>) -> ApiResult {
    reply(shared.lock().await.action(action).await)
}

fn install(ctx: &mut PluginContext<'_>) -> Result<PluginRouter, Box<dyn std::error::Error>> {
    let host = ctx.knowledge().ok_or("缺少经验同步接口")?;
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .https_only(true)
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(8))
        .build()?;
    let (profile, problem) = match Profile::read() {
        Ok(Some(p)) if host.bind(Some(&p.device_id)).is_ok() => (Some(p), None),
        Ok(Some(_)) => (None, Some(Problem("设备配置无法绑定本机数据库"))),
        Ok(None) => (None, None),
        Err(e) => (None, Some(e)),
    };
    let shared = Arc::new(Mutex::new(Relay {
        host,
        profile,
        client,
        problem,
        next_pull: Instant::now(),
        retry_at: Instant::now(),
    }));
    let background = shared.clone();
    let stop = ctx.shutdown();
    ctx.track(tokio::spawn(async move {
        let tick = async move {
            loop {
                {
                    let mut relay = background.lock().await;
                    let now = Instant::now();
                    if relay.profile.is_some()
                        && now >= relay.retry_at
                        && (now >= relay.next_pull || relay.host.dirty().unwrap_or(false))
                        && relay.host.summary().is_ok_and(|s| s["enabled"] == true)
                    {
                        relay.sync().await;
                    }
                }
                tokio::time::sleep(Duration::from_millis(850)).await;
            }
        };
        tokio::select! {_=stop.cancelled()=>(),_=tick=>()}
    }));
    Ok(Router::new()
        .route("/api/knowledge-sync/items", get(list_items))
        .route("/api/knowledge-sync", get(status).post(edit))
        .with_state(shared))
}
