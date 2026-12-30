//! Personal ChatGPT plan usage through OpenAI's public Responses API.
mod login;
pub use login::login;

use crate::config::{CHATGPT_SOURCE, ModelChoice};
use cap_std::{ambient_authority, fs::Dir};
use dogo_ai::{Completion, ModelInput, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const ISSUER: &str = "https://auth.openai.com";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const RESOURCE: &str = "https://api.openai.com/v1";
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";

#[derive(Serialize, Deserialize, Default)]
struct Profile {
    host: String,
    client_id: Option<String>,
    session: Option<Session>,
    #[serde(default)]
    models: Vec<Model>,
}

#[derive(Serialize, Deserialize)]
struct Session {
    subject: String,
    id_token: String,
    access_token: String,
    refresh_token: String,
    scope: String,
    expires_at: u64,
}

#[derive(Serialize, Deserialize)]
struct Model {
    slug: String,
    display_name: Option<String>,
    visibility: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    input_modalities: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    supported_reasoning_levels: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_reasoning_level: Option<String>,
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    token_type: String,
    refresh_token: Option<String>,
    expires_in: u64,
    scope: Option<String>,
    id_token: Option<String>,
}

impl Tokens {
    fn validate(&self, previous_scope: Option<&str>) -> Result<()> {
        let scope = self.scope.as_deref().or(previous_scope).unwrap_or_default();
        if !self.token_type.eq_ignore_ascii_case("Bearer")
            || self.access_token.is_empty()
            || self.expires_in == 0
            || ![PLAN_SCOPE, "resource.invoke"]
                .iter()
                .all(|need| scope.split_ascii_whitespace().any(|s| s == *need))
        {
            return Err("该授权未提供有效的 ChatGPT 订阅推理权限".into());
        }
        Ok(())
    }
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
fn folder() -> Result<PathBuf> {
    if let Some(path) = env::var_os("DOGO_CHATGPT_DIR") {
        return Ok(PathBuf::from(path));
    }
    let home = PathBuf::from(env::var_os("HOME").ok_or("无法确定 ChatGPT 配置目录")?);
    Ok(home.join(".config/dogoharness/chatgpt"))
}

fn read(dir: &Path) -> Result<Profile> {
    match fs::read(dir.join("profile.json")) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Profile::default()),
        Err(e) => Err(e.into()),
    }
}

fn write(dir: &Path, profile: &Profile) -> Result<()> {
    let directory = Dir::open_ambient_dir(dir, ambient_authority())?;
    let mut temp = cap_tempfile::TempFile::new(&directory)?;
    #[cfg(unix)]
    {
        use cap_std::fs::{Permissions, PermissionsExt};
        temp.as_file()
            .set_permissions(Permissions::from_mode(0o600))?;
    }
    temp.write_all(&serde_json::to_vec(profile)?)?;
    temp.as_file().sync_all()?;
    temp.replace("profile.json")?;
    Ok(())
}

async fn lock(dir: &Path) -> Result<fs::File> {
    let mut options = fs::DirBuilder::new();
    options.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut options, 0o700);
    options.create(dir)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("session.lock"))?;
    for _ in 0..100 {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) => {
                tokio::time::sleep(Duration::from_millis(100)).await
            }
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    Err("另一个 DogO 正在更新 ChatGPT 授权，请稍后重试".into())
}

fn known_effort(value: &str) -> Option<&'static str> {
    match value {
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" => Some("xhigh"),
        "max" => Some("max"),
        _ => None,
    }
}

fn model_reasoning_capabilities(model: Model) -> Option<crate::model::ReasoningCapabilities> {
    let levels = model.supported_reasoning_levels?;
    let found: Vec<_> = levels
        .iter()
        .filter_map(|v| {
            v.as_str()
                .or_else(|| v.get("effort").and_then(Value::as_str))
        })
        .filter_map(known_effort)
        .collect();
    let efforts: Vec<_> = ["low", "medium", "high", "xhigh", "max"]
        .into_iter()
        .filter(|v| found.contains(v))
        .map(|v| v.to_owned())
        .collect();
    let default = model
        .default_reasoning_level
        .as_deref()
        .and_then(known_effort)
        .filter(|v| efforts.iter().any(|known| known == *v))
        .unwrap_or("")
        .to_owned();
    Some((efforts, default))
}

pub(super) fn supports_images(name: &str) -> bool {
    folder()
        .and_then(|dir| read(&dir))
        .ok()
        .and_then(|profile| profile.models.into_iter().find(|m| m.slug == name))
        .and_then(|m| m.input_modalities)
        .map(|inputs| inputs.iter().any(|s| s == "image"))
        .unwrap_or_else(|| {
            ["gpt-4o", "gpt-4.1", "gpt-5", "gpt-6"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        })
}

pub(crate) fn saved_models() -> Result<(Vec<ModelChoice>, crate::model::ReasoningCatalog)> {
    if env::var_os("HOME").is_none() && env::var_os("DOGO_CHATGPT_DIR").is_none() {
        return Ok((vec![], Default::default()));
    }
    let profile = read(&folder()?)?;
    if profile.session.is_none() {
        return Ok((vec![], Default::default()));
    }
    let mut capabilities = std::collections::HashMap::new();
    let models = profile
        .models
        .into_iter()
        .filter(|m| m.visibility == "list")
        .map(|m| {
            let id = format!("chatgpt/{}", m.slug);
            let name = m.display_name.clone().unwrap_or_else(|| m.slug.clone());
            let label = format!("{name} · {CHATGPT_SOURCE}");
            if let Some(value) = model_reasoning_capabilities(m) {
                capabilities.insert(id.clone(), value);
            }
            ModelChoice {
                id,
                label,
                name,
                source: CHATGPT_SOURCE.into(),
                source_id: "chatgpt".into(),
            }
        })
        .collect();
    Ok((models, capabilities))
}

async fn access_token(http: &Client, dir: &Path, model: &str, endpoint: &str) -> Result<String> {
    // The profile is replaced atomically. The uncontended valid-token path needs no exclusive lock.
    if let Ok(profile) = read(dir)
        && let Some(session) = profile.session
        && session.expires_at > now()?.saturating_add(90)
        && profile
            .models
            .iter()
            .any(|m| m.visibility == "list" && m.slug == model)
    {
        return Ok(session.access_token);
    }
    let _lock = lock(dir).await?;
    let mut profile = read(dir)?;
    let session = profile
        .session
        .as_mut()
        .ok_or("请先在全局连接中登录 ChatGPT")?;
    if !profile
        .models
        .iter()
        .any(|m| m.visibility == "list" && m.slug == model)
    {
        return Err("此模型不在已授权的订阅模型列表中".into());
    }
    if session.expires_at <= now()?.saturating_add(90) {
        let tokens: Tokens = http
            .post(endpoint)
            .timeout(Duration::from_secs(60))
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", &session.refresh_token),
                ("resource", RESOURCE),
                (
                    "client_id",
                    profile.client_id.as_deref().ok_or("缺少订阅注册 ID")?,
                ),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        tokens.validate(Some(&session.scope))?;
        if let Some(scope) = tokens.scope {
            session.scope = scope
        }
        if let Some(refresh) = tokens.refresh_token {
            session.refresh_token = refresh
        }
        session.expires_at = now()?.saturating_add(tokens.expires_in);
        session.access_token = tokens.access_token;
        let access = session.access_token.clone();
        write(dir, &profile)?;
        return Ok(access);
    }
    Ok(session.access_token.clone())
}

pub(super) async fn infer(
    http: &Client,
    model: &str,
    prompt: &ModelInput<'_>,
    trace: &mut dogo_ai::http::Exchange,
) -> Result<Completion> {
    let dir = folder()?;
    let token = access_token(http, &dir, model, TOKEN).await?;
    let request = http
        .post("https://api.openai.com/v1/responses")
        .bearer_auth(token)
        .json(&request_body(model, prompt));
    trace.send_responses_stream(request, prompt.partial).await
}

fn request_body<'a>(
    model: &str,
    prompt: &'a ModelInput<'_>,
) -> dogo_ai::http::ResponsesRequest<'a> {
    let mut body =
        json!({"model":model,"instructions":prompt.instructions,"store":false,"stream":true});
    if !prompt.effort.is_empty() {
        body["reasoning"] = json!({"effort":prompt.effort});
    }
    if !prompt.tools.is_empty() {
        body["tools"] = json!([{"type":"namespace","name":"dogo","description":"Tools executed by DogO with the current permissions","tools":prompt.tools}]);
    }
    dogo_ai::http::ResponsesRequest {
        options: body,
        input: &prompt.input,
    }
}

pub async fn logout() -> Result<()> {
    let dir = folder()?;
    let _lock = lock(&dir).await?;
    let mut profile = read(&dir)?;
    let Some(session) = profile.session.take() else {
        return Ok(());
    };
    let client = profile.client_id.as_deref().ok_or("缺少订阅注册 ID")?;
    let http = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .build()?;
    let mut revoked = false;
    for attempt in 0..2 {
        let reply = http
            .post("https://auth.openai.com/api/accounts/oauth/revoke")
            .form(&[
                ("token", &*session.refresh_token),
                ("token_type_hint", "refresh_token"),
                ("client_id", client),
            ])
            .send()
            .await;
        match reply {
            Ok(response) if response.status().is_success() => {
                revoked = true;
                break;
            }
            Ok(response) if !response.status().is_server_error() => break,
            _ if attempt == 0 => tokio::time::sleep(Duration::from_millis(500)).await,
            _ => break,
        }
    }
    profile.models.clear();
    write(&dir, &profile)?;
    if !revoked {
        return Err("本机已断开；未能确认远端撤销，请在 ChatGPT 设置中断开 DogO".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_body_includes_selected_effort() {
        let prompt = ModelInput {
            model: "chatgpt/gpt-6.2-sol",
            instructions: "test".into(),
            input: Vec::new().into(),
            tools: Vec::new().into(),
            effort: "xhigh",
            partial: None,
        };
        assert_eq!(
            serde_json::to_value(request_body("gpt-6.2-sol", &prompt)).unwrap()["reasoning"],
            json!({"effort":"xhigh"})
        );
        let prompt = ModelInput {
            effort: "",
            ..prompt
        };
        assert!(
            serde_json::to_value(request_body("gpt-6.2-sol", &prompt))
                .unwrap()
                .get("reasoning")
                .is_none()
        );
    }

    #[test]
    fn catalog_reasoning_metadata_is_ordered_and_gated() {
        let model: Model = serde_json::from_value(json!({"slug":"gpt-6.2-sol", "visibility":"list", "supported_reasoning_levels":[{"effort":"high"},{"effort":"low"},{"effort":"ultra"},{"effort":"low"}], "default_reasoning_level":"high"})).unwrap();
        assert_eq!(
            model_reasoning_capabilities(model),
            Some((vec!["low".to_owned(), "high".to_owned()], "high".to_owned()))
        );
    }

    use axum::{Form, Json, Router, routing::post};
    use std::{
        collections::HashMap,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    #[tokio::test]
    async fn simultaneous_requests_rotate_a_session_once() {
        let dir = std::env::temp_dir().join(format!("dogo-auth-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let session = Session {
            subject: "user".into(),
            id_token: "id".into(),
            access_token: "expired".into(),
            refresh_token: "original".into(),
            scope: format!("resource.invoke {PLAN_SCOPE}"),
            expires_at: 0,
        };
        write(
            &dir,
            &Profile {
                host: "host".into(),
                client_id: Some("test-client".into()),
                session: Some(session),
                models: vec![Model {
                    supported_reasoning_levels: None,
                    default_reasoning_level: None,
                    input_modalities: None,
                    slug: "test-model".into(),
                    display_name: None,
                    visibility: "list".into(),
                }],
            },
        )
        .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let app=Router::new().route("/",post(move |Form(body):Form<HashMap<String,String>>|{
            count.fetch_add(1,Ordering::SeqCst);
            async move {
                assert_eq!(body["refresh_token"],"original");
                assert_eq!(body["client_id"],"test-client");
                assert_eq!(body["resource"],RESOURCE);
                Json(json!({"token_type":"Bearer","access_token":"new","refresh_token":"rotated","expires_in":3600}))
            }
        }));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = Client::builder().no_proxy().build().unwrap();
        let first = access_token(&http, &dir, "test-model", &endpoint);
        let second = access_token(&http, &dir, "test-model", &endpoint);
        let (a, b) = tokio::join!(first, second);
        assert_eq!(a.unwrap(), "new");
        assert_eq!(b.unwrap(), "new");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let saved = read(&dir).unwrap().session.unwrap();
        assert_eq!(saved.refresh_token, "rotated");
        assert!(
            access_token(&http, &dir, "not-granted", &endpoint)
                .await
                .is_err()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(dir.join("profile.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        server.abort();
        fs::remove_dir_all(dir).unwrap();
    }
}
