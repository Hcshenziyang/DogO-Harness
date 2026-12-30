use super::*;
use axum::{
    body::{Body, to_bytes},
    http::Request as Http,
};
use serde_json::json;
use tower::ServiceExt;

struct Fixture {
    path: PathBuf,
    router: Router,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Fixture {
    fn new() -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target");
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join(format!("test-{}.sqlite", uuid::Uuid::new_v4()));
        let db = store::open(&path).unwrap();
        store::init(&db).unwrap();
        let router = router(path.clone());
        Self { path, router }
    }
    fn db(&self) -> Connection {
        store::open(&self.path).unwrap()
    }
    fn issue(&self, vault: &str) -> String {
        store::pair_code(&self.db(), vault, "test-device").unwrap()
    }
    async fn post(&self, path: &str, data: Value, token: &str) -> (u16, Value) {
        let mut req = Http::post(path).header(header::CONTENT_TYPE, "application/json");
        if !token.is_empty() {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"))
        }
        let resp = self
            .router
            .clone()
            .oneshot(req.body(Body::from(data.to_string())).unwrap())
            .await
            .unwrap();
        let status = resp.status().as_u16();
        if status == 200 {
            assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
        }
        let body = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        if status == 200 {
            return (status, serde_json::from_slice(&body).unwrap());
        }
        assert!(body.is_empty());
        (status, Value::Null)
    }
    async fn pair(&self, vault: &str) -> (String, String) {
        let (status, v) = self
            .post("/v1/pair", json!({"code":self.issue(vault)}), "")
            .await;
        assert_eq!(status, 200);
        assert_eq!(v["vault_id"], vault);
        (
            v["device_id"].as_str().unwrap().into(),
            v["token"].as_str().unwrap().into(),
        )
    }
    async fn exchange(&self, token: &str, cursor: i64, changes: Vec<Value>) -> Value {
        let (status, v) = self
            .post(
                "/v1/sync",
                json!({"cursor":cursor,"changes":changes}),
                token,
            )
            .await;
        assert_eq!(status, 200);
        v
    }
}

fn item(id: u128, v: i64) -> Value {
    json!({"key":uuid::Uuid::from_u128(id),"version":v,"body":{
      "kind":"交付","topic":"检索验收","content":"高风险决策应交叉核对公开依据",
      "tags":["核对"],"expires_at":null,"scope":"global","project":null
    }})
}

#[tokio::test]
async fn only_one_concurrent_exchange_per_code_and_no_raw_secrets() {
    let f = Fixture::new();
    let code = f.issue("alpha");
    let request = json!({"code":code});
    let ((x, xv), (y, yv)) = tokio::join!(
        f.post("/v1/pair", request.clone(), ""),
        f.post("/v1/pair", request, "")
    );
    assert!(matches!((x, y), (200, 401) | (401, 200)));
    let info = if x == 200 { xv } else { yv };
    let token = info["token"].as_str().unwrap();
    assert_eq!(token.len(), 43);
    let bytes = std::fs::read(&f.path).unwrap();
    for value in [token, code.as_str()] {
        assert!(!bytes.windows(value.len()).any(|w| w == value.as_bytes()));
    }
    let listed = store::devices(&f.db(), "alpha").unwrap();
    assert_eq!(listed[0]["device_id"], info["device_id"]);
    assert!(!listed.to_string().contains(token));
    let expired = f.issue("alpha");
    f.db()
        .execute("UPDATE pairing SET expires_at=unixepoch()-1", [])
        .unwrap();
    assert_eq!(f.post("/v1/pair", json!({"code":expired}), "").await.0, 401);
}

#[tokio::test]
async fn wrong_device_cannot_push_and_revocation_is_individual() {
    let f = Fixture::new();
    let (id, a) = f.pair("alpha").await;
    let (_, b) = f.pair("alpha").await;
    let request = json!({"cursor":0,"changes":[item(1,1)]});
    for token in ["", "incorrect", &"0".repeat(43)] {
        assert_eq!(f.post("/v1/sync", request.clone(), token).await.0, 401);
    }
    store::revoke(&f.db(), &id).unwrap();
    assert_eq!(f.post("/v1/sync", request, &a).await.0, 401);
    assert_eq!(f.exchange(&b, 0, vec![]).await["events"], json!([]));
    assert_eq!(f.exchange(&b, 0, vec![item(1, 1)]).await["cursor"], 1);
}

#[tokio::test]
async fn isolated_vaults_and_device_owned_keys() {
    let f = Fixture::new();
    let (id_a, a) = f.pair("alpha").await;
    let (id_b, b) = f.pair("alpha").await;
    let (_, c) = f.pair("beta").await;
    let mut first = item(1, 1);
    first["body"]["scope"] = "project".into();
    first["body"]["project"] = "team_7".into();
    f.exchange(&a, 0, vec![first.clone()]).await;
    let data = f.exchange(&b, 0, vec![item(1, 3)]).await;
    assert_eq!(data["events"][0]["device_id"], id_a);
    assert_eq!(data["events"][0]["body"], first["body"]);
    assert_eq!(data["events"][1]["device_id"], id_b);
    assert_eq!(data["cursor"], 2);
    assert_eq!(f.exchange(&c, 0, vec![]).await["events"], json!([]));
    let code = f.issue("alpha");
    store::purge(&mut f.db(), "alpha").unwrap();
    assert_eq!(f.post("/v1/pair", json!({"code":code}), "").await.0, 401);
    assert_eq!(
        f.db()
            .query_row("SELECT count(*) FROM records", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    f.exchange(&c, 0, vec![]).await;
}

#[tokio::test]
async fn retries_do_not_resurrect_and_conflicts_rollback_batch() {
    let f = Fixture::new();
    let (_, a) = f.pair("alpha").await;
    assert_eq!(f.exchange(&a, 0, vec![item(1, 2)]).await["cursor"], 1);
    for version in [1, 2] {
        assert_eq!(
            f.exchange(&a, 1, vec![item(1, version)]).await["events"],
            json!([])
        );
    }
    let mut conflict = item(1, 2);
    conflict["body"]["topic"] = "不同的决策".into();
    assert_eq!(
        f.post(
            "/v1/sync",
            json!({"cursor":1,"changes":[item(2,1),conflict]}),
            &a
        )
        .await
        .0,
        409
    );
    let mut deleted = item(1, 3);
    deleted["body"] = Value::Null;
    let data = f.exchange(&a, 1, vec![deleted]).await;
    assert_eq!(data["cursor"], 2);
    assert_eq!(data["events"][0]["body"], Value::Null);
    let all = f.exchange(&a, 0, vec![item(1, 2)]).await;
    assert_eq!(all["events"].as_array().unwrap().len(), 1);
    assert_eq!(all["events"][0]["version"], 3);
    assert!(all["events"][0]["body"].is_null());
}

#[tokio::test]
async fn pagination_and_expiry() {
    let f = Fixture::new();
    let (_, a) = f.pair("alpha").await;
    for offset in [0, 32] {
        f.exchange(&a, 0, (1..=32).map(|n| item(n + offset, 1)).collect())
            .await;
    }
    let mut expired = item(65, 1);
    expired["body"]["expires_at"] = 1.into();
    let page = f.exchange(&a, 0, vec![expired]).await;
    assert_eq!(page["cursor"], 64);
    assert_eq!(page["more"], true);
    let second = f.exchange(&a, 64, vec![]).await;
    assert_eq!(second["more"], false);
    assert_eq!(second["cursor"], 65);
    assert_eq!(second["events"][0]["seq"], 65);
    assert_eq!(second["events"][0]["body"], Value::Null);
    assert_eq!(
        f.post("/v1/sync", json!({"cursor":66,"changes":[]}), &a)
            .await
            .0,
        409
    );
}

#[tokio::test]
async fn untrusted_fields_sensitive_data_and_large_requests_rejected() {
    let f = Fixture::new();
    let (_, a) = f.pair("alpha").await;
    let req = json!({"cursor":0,"changes":[item(1,1)]});
    for name in ["device_id", "vault", "source_run", "messages", "raw_output"] {
        let mut bad = req.clone();
        bad[name] = "unexpected".into();
        assert_eq!(f.post("/v1/sync", bad, &a).await.0, 400);
        let mut bad = req.clone();
        bad["changes"][0]["body"][name] = "unexpected".into();
        assert_eq!(f.post("/v1/sync", bad, &a).await.0, 400);
    }
    for (key, text) in [
        ("kind", "builtin_tool"),
        ("kind", "new_tool"),
        ("kind", "harness_core"),
        ("content", "Authorization: sample"),
        ("content", "/Users/private/local"),
        ("content", a.as_str()),
        ("scope", "project"),
        ("scope", "local"),
        ("project", "foreign"),
    ] {
        let mut bad = req.clone();
        bad["changes"][0]["body"][key] = text.into();
        assert_eq!(f.post("/v1/sync", bad, &a).await.0, 400);
    }
    let mut bad = req.clone();
    bad["changes"][0].as_object_mut().unwrap().remove("body");
    assert_eq!(f.post("/v1/sync", bad, &a).await.0, 400);
    let many = (1..=33).map(|n| item(n, 1)).collect::<Vec<_>>();
    assert_eq!(
        f.post("/v1/sync", json!({"cursor":0,"changes":many}), &a)
            .await
            .0,
        400
    );
    let mut bad = req;
    bad["changes"][0]["body"]["content"] = "a".repeat(530000).into();
    assert_eq!(f.post("/v1/sync", bad, &a).await.0, 413);
    assert_eq!(f.exchange(&a, 0, vec![]).await["cursor"], 0);
}

#[tokio::test]
async fn proposals_are_explicit_read_only_and_distinct_from_legacy_knowledge() {
    let f = Fixture::new();
    let (_, a) = f.pair("alpha").await;
    let (_, b) = f.pair("alpha").await;
    let mut changes = vec![item(1, 1)];
    for kind in ["new_tool", "builtin_tool", "harness_core"] {
        let mut proposed = item(changes.len() as u128 + 1, 1);
        proposed["body"]["record_type"] = "proposal".into();
        proposed["body"]["kind"] = kind.into();
        changes.push(proposed);
    }
    f.exchange(&a, 0, changes.clone()).await;
    let received = f.exchange(&b, 0, vec![]).await;
    assert_eq!(received["cursor"], 4);
    for (i, change) in changes.iter().enumerate() {
        assert_eq!(received["events"][i]["body"], change["body"]);
    }
    for (field, value) in [
        ("kind", "交付"),
        ("kind", "NEW_TOOL"),
        ("record_type", "action"),
        ("content", "Authorization: example"),
        ("action", "execute"),
        ("command", "unknown"),
        ("tool_calls", "unknown"),
    ] {
        let mut bad = changes[1].clone();
        bad["version"] = 2.into();
        bad["body"][field] = value.into();
        assert_eq!(
            f.post("/v1/sync", json!({"cursor":4,"changes":[bad]}), &a)
                .await
                .0,
            400
        );
    }
    assert_eq!(f.exchange(&b, 4, vec![]).await["events"], json!([]));
}
