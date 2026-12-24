//! xAI device grant for a registered DogO public client. Never import another app's session.
use crate::config::{GROK_SOURCE, Gateway, ModelChoice, private_file};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

#[derive(Serialize, Deserialize)]
struct Profile {
    client_id: String,
    access_token: String,
    refresh_token: Option<String>,
    expires: u64,
    models: Vec<String>,
}
struct Challenge {
    client_id: String,
    code: String,
    expires: Instant,
    next: Instant,
    interval: u64,
}
pub struct Grok {
    folder: PathBuf,
    issuer: String,
    api: String,
    client: Client,
    auth: Mutex<Option<Challenge>>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Grok {
    pub fn new(folder: PathBuf) -> Result<Self, reqwest::Error> {
        Ok(Self {
            folder,
            issuer: "https://auth.x.ai".into(),
            api: "https://api.x.ai/v1".into(),
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(12))
                .build()?,
            auth: Mutex::new(None),
        })
    }
    fn read(&self) -> Result<Profile, String> {
        let data = std::fs::read(self.folder.join("grok.json")).map_err(|_| "请先登录 Grok")?;
        serde_json::from_slice(&data).map_err(|_| "Grok 授权资料不可用，请重新登录".into())
    }
    pub fn choices(&self) -> Vec<ModelChoice> {
        self.read()
            .ok()
            .into_iter()
            .flat_map(|p| p.models)
            .map(|id| ModelChoice {
                label: format!("{id} · {GROK_SOURCE}"),
                id: format!("grok/{id}"),
                name: id,
                source: GROK_SOURCE.into(),
                source_id: "grok".into(),
            })
            .collect()
    }
    pub async fn start(&self, client_id: String) -> Result<Value, String> {
        if client_id.is_empty()
            || client_id.len() > 250
            || client_id.chars().any(char::is_whitespace)
        {
            return Err("需要 xAI 为本应用签发的 OAuth Client ID".into());
        }
        let mut state = self.auth.lock().await;
        let challenge: Value = self
            .client
            .post(format!("{}/oauth2/device/code", self.issuer))
            .form(&[
                ("client_id", client_id.as_str()),
                ("scope", "openid offline_access api:access"),
            ])
            .send()
            .await
            .map_err(|_| "无法连接 xAI 授权服务")?
            .error_for_status()
            .map_err(|_| "xAI 未接受设备授权申请，请检查客户端注册和权限")?
            .json()
            .await
            .map_err(|_| "无法读取设备授权响应")?;
        let code = challenge["device_code"].as_str().ok_or("未返回设备码")?;
        let link = challenge["verification_uri"]
            .as_str()
            .ok_or("缺少登录地址")?;
        let url = reqwest::Url::parse(link).map_err(|_| "无效登录地址")?;
        if url.scheme() != "https"
            || !matches!(
                url.host_str(),
                Some("accounts.x.ai" | "auth.x.ai" | "x.ai" | "grok.com")
            )
            || !url.username().is_empty()
        {
            return Err("登录地址不属于 xAI".into());
        }
        let user = challenge["user_code"].as_str().ok_or("缺少用户验证码")?;
        let expiry = challenge["expires_in"].as_u64().unwrap_or(600).min(1800);
        let interval = challenge["interval"].as_u64().unwrap_or(5).clamp(1, 60);
        *state = Some(Challenge {
            client_id,
            code: code.into(),
            expires: Instant::now() + Duration::from_secs(expiry),
            next: Instant::now() + Duration::from_secs(interval),
            interval,
        });
        Ok(json!({"url":link,"code":user,"interval":interval,"expires_in":expiry}))
    }
    async fn token(&self, params: &[(&str, &str)]) -> Result<Value, String> {
        let response = self
            .client
            .post(format!("{}/oauth2/token", self.issuer))
            .form(params)
            .send()
            .await
            .map_err(|_| "xAI 授权连接失败")?;
        let status = response.status();
        let data: Value = response.json().await.map_err(|_| "xAI 授权响应无法读取")?;
        if matches!(
            data["error"].as_str(),
            Some("authorization_pending" | "slow_down")
        ) {
            return Ok(data);
        }
        if !status.is_success()
            || !data["token_type"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("bearer"))
            || data["access_token"].as_str().is_none_or(|v| v.is_empty())
        {
            return Err("xAI 未批准请求或授权已失效，请重新登录".into());
        }
        Ok(data)
    }
    pub async fn poll(&self) -> Result<Value, String> {
        let mut state = self.auth.lock().await;
        let device = state.as_mut().ok_or("请先开始登录")?;
        if device.expires <= Instant::now() {
            *state = None;
            return Err("设备码已过期".into());
        }
        if device.next > Instant::now() {
            return Ok(json!({"pending":true,"interval":device.interval}));
        }
        let data = self
            .token(&[
                ("client_id", &device.client_id),
                ("device_code", &device.code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .await?;
        if let Some(error) = data["error"].as_str() {
            if error == "slow_down" {
                device.interval = (device.interval + 5).min(90);
            }
            device.next = Instant::now() + Duration::from_secs(device.interval);
            return Ok(json!({"pending":true,"interval":device.interval}));
        }
        let access = data["access_token"].as_str().ok_or("未返回令牌")?;
        let list: Value = self
            .client
            .get(format!("{}/models", self.api))
            .bearer_auth(access)
            .send()
            .await
            .map_err(|_| "无法核验模型列表")?
            .error_for_status()
            .map_err(|_| "已登录，但 xAI 未开放模型访问，请检查账户权限")?
            .json()
            .await
            .map_err(|_| "无法读取模型清单")?;
        let models = list["data"]
            .as_array()
            .ok_or("模型清单为空")?
            .iter()
            .filter_map(|m| m["id"].as_str())
            .filter(|id| {
                id.starts_with("grok-")
                    && !["image", "imagine", "voice", "video", "audio", "embedding"]
                        .iter()
                        .any(|s| id.contains(s))
            })
            .take(100)
            .map(str::to_string)
            .collect::<Vec<_>>();
        if models.is_empty() {
            return Err("账号未返回可用文本模型".into());
        }
        let profile = Profile {
            client_id: device.client_id.clone(),
            access_token: access.into(),
            refresh_token: data["refresh_token"].as_str().map(str::to_string),
            expires: now() + data["expires_in"].as_u64().unwrap_or(3600).min(31536000),
            models,
        };
        private_file(&self.folder, "grok.json", &profile).map_err(|_| "无法保存 Grok 授权")?;
        *state = None;
        Ok(json!({"pending":false,"interval":0}))
    }
    pub async fn disconnect(&self, forget: bool) -> Result<Value, String> {
        let mut state = self.auth.lock().await;
        *state = None;
        if forget
            && let Err(e) = std::fs::remove_file(self.folder.join("grok.json"))
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err("未能清除本地授权".into());
        }
        Ok(json!({"pending":false}))
    }
    pub(super) async fn gateway(&self, model: &str) -> Result<Gateway, String> {
        let _guard = self.auth.lock().await;
        let mut p = self.read()?;
        if !p.models.iter().any(|id| id == model) {
            return Err("此模型未获得 xAI 授权".into());
        }
        if p.expires <= now() + 90 {
            let data = self
                .token(&[
                    ("client_id", &p.client_id),
                    (
                        "refresh_token",
                        p.refresh_token.as_deref().ok_or("请重新登录 xAI")?,
                    ),
                    ("grant_type", "refresh_token"),
                ])
                .await?;
            p.access_token = data["access_token"]
                .as_str()
                .ok_or("请重新登录 xAI")?
                .into();
            if let Some(refresh) = data["refresh_token"].as_str() {
                p.refresh_token = Some(refresh.into())
            }
            p.expires = now() + data["expires_in"].as_u64().unwrap_or(3600).min(31536000);
            private_file(&self.folder, "grok.json", &p).map_err(|_| "无法保存 xAI 授权")?;
        }
        Ok(Gateway {
            url: format!("{}/responses", self.api)
                .parse()
                .map_err(|_| "xAI 地址无效")?,
            api_key: p.access_token,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        routing::{get, post},
    };
    #[tokio::test]
    async fn device_grant_discovery_refresh_and_logout() {
        let app=Router::new()
            .route("/oauth2/device/code",post(||async{Json(json!({"verification_uri":"https://accounts.x.ai/oauth2/device","device_code":"private-device","user_code":"fixture","interval":1,"expires_in":60}))}))
            .route("/oauth2/token",post(||async{Json(json!({"access_token":"rotated","refresh_token":"fixture","token_type":"Bearer","expires_in":3600}))}))
            .route("/models",get(||async{Json(json!({"data":[{"id":"grok-fixture"},{"id":"grok-image"}]}))}));
        let sock = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", sock.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(sock, app).await.unwrap() });
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut login = Grok::new(dir.clone()).unwrap();
        login.issuer = address.clone();
        login.api = address;
        let notice = login.start("test-client".into()).await.unwrap();
        assert!(!notice.to_string().contains("private-device"));
        assert_eq!(login.poll().await.unwrap()["pending"], true);
        login.auth.lock().await.as_mut().unwrap().next = Instant::now();
        assert_eq!(login.poll().await.unwrap()["pending"], false);
        assert_eq!(login.choices().len(), 1);
        let mut profile = login.read().unwrap();
        profile.expires = 0;
        profile.access_token = "expired".into();
        private_file(&dir, "grok.json", &profile).unwrap();
        assert_eq!(
            login.gateway("grok-fixture").await.unwrap().api_key,
            "rotated"
        );
        login.disconnect(true).await.unwrap();
        assert!(login.choices().is_empty());
        std::fs::remove_dir(dir).unwrap();
        server.abort();
    }
}
