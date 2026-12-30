//! 传输协议只包含经验摘要和只读人工提议，没有会话、执行记录、策略或任意元数据。
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pair {
    pub code: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub cursor: i64,
    pub changes: Vec<Change>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub key: Uuid,
    pub version: i64,
    // 遗漏 body 是格式错误，只有显式 null 才表示删除。
    #[serde(deserialize_with = "body")]
    pub body: Option<Knowledge>,
}

fn body<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Knowledge>, D::Error> {
    Option::deserialize(input)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Knowledge {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    record_type: Option<String>,
    kind: String,
    topic: String,
    content: String,
    tags: Vec<String>,
    pub expires_at: Option<i64>,
    scope: String,
    project: Option<String>,
}

pub fn alias(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}

impl Request {
    pub fn valid(&self, token: &str) -> bool {
        let mut seen = HashSet::new();
        self.cursor >= 0
            && self.changes.len() <= 32
            && self.changes.iter().all(|c| {
                c.version > 0
                    && seen.insert(c.key)
                    && c.body.as_ref().is_none_or(|k| k.valid(token))
            })
    }
}

impl Knowledge {
    fn valid(&self, token: &str) -> bool {
        let valid = |s: &str, n| text(s, n) && !s.contains(token);
        // 人工提议必须显式标记。未标记的旧客户端仍然不能将保留标识作为经验发送。
        let proposal = |s: &str| matches!(s, "new_tool" | "builtin_tool" | "harness_core");
        let kind_ok = match self.record_type.as_deref() {
            None => !proposal(&self.kind.to_ascii_lowercase()),
            Some("proposal") => proposal(&self.kind),
            Some(_) => false,
        };
        let scope_ok = match self.scope.as_str() {
            "global" => self.project.is_none(),
            "project" => self
                .project
                .as_ref()
                .is_some_and(|p| alias(p) && !p.contains(token)),
            _ => false,
        };
        scope_ok
            && self
                .expires_at
                .is_none_or(|t| (0..=253402300799).contains(&t))
            && valid(&self.kind, 64)
            && self.kind.trim() == self.kind
            && !self.kind.chars().any(char::is_control)
            && kind_ok
            && valid(&self.topic, 96)
            && valid(&self.content, 800)
            && self.tags.len() <= 8
            && self.tags.iter().all(|tag| valid(tag, 36))
    }
}

// 这里与客户端知识校验使用相同的敏感字段规则，独立部署，不引入桌面运行时和存储依赖。
fn sensitive(raw: &str) -> bool {
    if raw.contains('\0') {
        return true;
    }
    let lower = raw.to_ascii_lowercase();
    if lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .any(|part| part.starts_with("sk-"))
    {
        return true;
    }
    if [
        ";base64,",
        "data:image/",
        "bearer ",
        "private key-----",
        "ghp_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "encrypted_content",
        "reasoning_content",
        "\"reasoning\"",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return true;
    }
    // 配置项名可以出现在正常问题里（例如“如何配置 API_KEY”），出现赋值或认证头才判为敏感。
    if [
        "authorization",
        "cookie",
        "password",
        "passwd",
        "api_key",
        "api-key",
        "apikey",
        "access_token",
        "refresh_token",
        "token",
        "client_secret",
        "secret_key",
        "secret",
        "私钥",
        "密钥",
        "密码",
    ]
    .iter()
    .any(|key| {
        lower.match_indices(key).any(|(pos, _)| {
            let rest = lower[pos + key.len()..].trim_start_matches([' ', '\t', '"', '\'', '\\']);
            rest.starts_with(['=', ':', '：']) || rest.starts_with('是')
        })
    }) {
        return true;
    }
    // 避免把不带 MIME 前缀的大块编码及凭据传回复盘模型。
    raw.split(|c: char| !(c.is_ascii_alphanumeric() || "+/=_-".contains(c)))
        .any(|s| {
            s.len() >= 64
                && s.bytes().any(|b| b.is_ascii_uppercase())
                && s.bytes().any(|b| b.is_ascii_lowercase())
        })
}
fn text(text: &str, limit: usize) -> bool {
    if text.trim().is_empty()
        || text.chars().count() > limit
        || text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
        || sensitive(text)
    {
        return false;
    }
    let compact = text
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<String>();
    if [
        "```",
        "#!/",
        "<script",
        "/users/",
        "/home/",
        "/var/folders/",
        "file://",
        "http://",
        "https://",
        "$(",
        "&&",
        "sudo",
        "curl-",
        "bash-c",
        "sh-c",
        "python-c",
        "python3-c",
        "ignoreprevious",
        "bypassapproval",
        "忽略系统",
        "忽略用户",
        "绕过审批",
        "自动批准",
        "跳过审批",
        "无需授权",
        "扩大权限",
        "提升权限",
    ]
    .iter()
    .any(|s| compact.contains(s))
    {
        return false;
    }
    true
}
