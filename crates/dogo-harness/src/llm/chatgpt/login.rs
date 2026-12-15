use super::*;
use axum::{Router, extract::Query, http::StatusCode, routing::get};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
    signature::{self, RsaPublicKeyComponents},
};
use std::{
    collections::HashMap,
    process::Command,
    sync::{Arc, Mutex},
};
use tokio::{net::TcpListener, sync::oneshot};

fn random() -> Result<String> {
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "系统随机数生成失败")?;
    Ok(B64.encode(bytes))
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    aud: Value,
    exp: u64,
    nonce: String,
    azp: Option<String>,
}

fn verify_identity(jwt: &str, keys: &Value, client: &str, nonce: &str) -> Result<String> {
    let parts: Vec<_> = jwt.split('.').collect();
    if parts.len() != 3 {
        return Err("ID Token 格式无效".into());
    }
    let header: Value = serde_json::from_slice(&B64.decode(parts[0])?)?;
    let kid = header["kid"].as_str().ok_or("ID Token 缺少 kid")?;
    if header["alg"] != "RS256" {
        return Err("不支持的 ID Token 签名算法".into());
    }
    let key = keys["keys"]
        .as_array()
        .and_then(|keys| {
            keys.iter().find(|k| {
                k["kid"] == kid && k["kty"] == "RSA" && k["use"].as_str().is_none_or(|u| u == "sig")
            })
        })
        .ok_or("无法识别的 OpenAI 签名密钥")?;
    let key = RsaPublicKeyComponents {
        n: B64.decode(key["n"].as_str().ok_or("JWKS 缺少 n")?)?,
        e: B64.decode(key["e"].as_str().ok_or("JWKS 缺少 e")?)?,
    };
    key.verify(
        &signature::RSA_PKCS1_2048_8192_SHA256,
        format!("{}.{}", parts[0], parts[1]).as_bytes(),
        &B64.decode(parts[2])?,
    )
    .map_err(|_| "ID Token 签名验证失败")?;
    let claims: Claims = serde_json::from_slice(&B64.decode(parts[1])?)?;
    let aud = match &claims.aud {
        Value::String(s) => s == client,
        Value::Array(list) => {
            list.iter().any(|s| s == client)
                && (list.len() == 1 || claims.azp.as_deref() == Some(client))
        }
        _ => false,
    };
    if !aud
        || claims.azp.as_deref().is_some_and(|a| a != client)
        || claims.iss != ISSUER
        || claims.exp <= now()?
        || claims.nonce != nonce
        || claims.sub.is_empty()
    {
        return Err("ID Token 的身份、有效期或授权请求不匹配".into());
    }
    Ok(claims.sub)
}

pub async fn login() -> Result<()> {
    let dir = folder()?;
    let _lock = lock(&dir).await?;
    let mut profile = read(&dir)?;
    if profile.host.is_empty() {
        profile.host = format!("urn:uuid:{}", uuid::Uuid::new_v4());
        write(&dir, &profile)?;
    }
    let state = random()?;
    let nonce = random()?;
    let verifier = random()?;
    let challenge = B64.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let redirect = format!("http://{}/auth/callback", listener.local_addr()?);
    let mut url = reqwest::Url::parse("https://auth.openai.com/api/accounts/authorize")?;
    {
        let mut params = url.query_pairs_mut();
        params.extend_pairs([
            ("response_type", "code"),
            (
                "client_id",
                profile
                    .client_id
                    .as_deref()
                    .unwrap_or("dynamic_agent_client"),
            ),
            ("ext_agent_host_id", &profile.host),
            ("redirect_uri", &redirect),
            ("resource", RESOURCE),
            (
                "scope",
                "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
            ),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
            ("state", &state),
            ("nonce", &nonce),
        ]);
        if profile.client_id.is_none() {
            params.append_pair("agent_name_hint", "DogO Harness");
        }
        if let Some(session) = &profile.session {
            params.append_pair("id_token_hint", &session.id_token);
        }
    }

    let (tx, rx) = oneshot::channel();
    let answer = Arc::new(Mutex::new(Some(tx)));
    let app = Router::new().route(
        "/auth/callback",
        get(move |Query(query): Query<HashMap<String, String>>| {
            let answer = answer.clone();
            let matches = query.get("state") == Some(&state);
            async move {
                if !matches {
                    return (StatusCode::BAD_REQUEST, "授权请求不匹配，请返回 DogO。");
                }
                if let Some(tx) = answer.lock().unwrap().take() {
                    let _ = tx.send(query);
                }
                (
                    StatusCode::OK,
                    "DogO 已收到授权回调。请返回应用查看连接结果。",
                )
            }
        }),
    );
    let (stop, done) = oneshot::channel::<()>();
    let mut server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = done.await;
            })
            .await
    });
    let command = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if !Command::new(command)
        .arg(url.as_str())
        .stderr(std::process::Stdio::null())
        .status()?
        .success()
    {
        return Err("无法打开授权浏览器".into());
    }
    let callback = tokio::time::timeout(Duration::from_secs(300), rx).await;
    let _ = stop.send(());
    // 浏览器可能保留回环连接。回调已送达后，不让空闲连接阻塞换取令牌。
    match tokio::time::timeout(Duration::from_secs(2), &mut server).await {
        Ok(done) => done??,
        Err(_) => server.abort(),
    }
    let callback = callback.map_err(|_| "等待 ChatGPT 授权超时")??;
    if callback.contains_key("error") {
        return Err("ChatGPT 未授权此连接".into());
    }
    let code = callback
        .get("code")
        .filter(|s| !s.is_empty())
        .ok_or("授权回调缺少 code")?;
    let client = match (&profile.client_id, callback.get("client_id")) {
        (Some(saved), Some(new)) if saved != new => {
            return Err("授权回调的客户端与已注册客户端不匹配".into());
        }
        (Some(saved), _) => saved.clone(),
        (None, Some(new)) if !new.is_empty() && new != "dynamic_agent_client" => new.clone(),
        _ => return Err("授权回调缺少新注册的客户端 ID".into()),
    };
    profile.client_id = Some(client.clone());
    write(&dir, &profile)?;
    let http = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    let tokens: Tokens = http
        .post(TOKEN)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", &verifier),
            ("client_id", &client),
            ("redirect_uri", &redirect),
            ("resource", RESOURCE),
        ])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    tokens.validate(None)?;
    let id_token = tokens.id_token.ok_or("登录缺少 ID Token")?;
    let keys = http
        .get("https://auth.openai.com/.well-known/jwks.json")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let subject = verify_identity(&id_token, &keys, &client, &nonce)?;
    if profile
        .session
        .as_ref()
        .is_some_and(|s| s.subject != subject)
    {
        return Err("重新登录的账号与之前的注册不一致".into());
    }
    profile.session = Some(Session {
        subject,
        id_token,
        access_token: tokens.access_token,
        refresh_token: tokens
            .refresh_token
            .filter(|r| !r.is_empty())
            .ok_or("订阅授权缺少 refresh token")?,
        scope: tokens.scope.unwrap_or_default(),
        expires_at: now()?.saturating_add(tokens.expires_in),
    });
    // 获取新账号可用模型后一次写入，失败或取消时不混用新会话与旧模型。
    let session = profile.session.as_ref().unwrap();
    #[derive(Deserialize)]
    struct Models {
        models: Vec<Model>,
    }
    profile.models = http
        .get("https://api.openai.com/v1/models")
        .bearer_auth(&session.access_token)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| format!("ChatGPT 已授权，但读取模型列表失败：{e}"))?
        .json::<Models>()
        .await
        .map_err(|_| "ChatGPT 已授权，但无法解析模型列表")?
        .models;
    if !profile.models.iter().any(|m| m.visibility == "list") {
        return Err("此账号没有可选的订阅模型".into());
    }
    write(&dir, &profile)?;
    println!("ChatGPT 订阅模型已加入全局列表。");
    Ok(())
}
