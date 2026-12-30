//! 凭据不写到 SQLite、备份或模型上下文。配置仅在应用数据目录内使用。
use super::{Problem, SyncResult};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use uuid::Uuid;

pub(super) const PROFILE: &str = "knowledge-sync.json";
const FILE_ERROR: Problem = Problem("设备凭据文件不可用，请检查本机数据目录和文件权限");
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    pub endpoint: String,
    pub device_id: String,
    pub token: String,
}

pub(super) fn valid_secret(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

pub(super) fn endpoint(value: &str) -> SyncResult<String> {
    let invalid = Problem("需要不含凭据、参数和片段的 HTTPS 服务地址");
    let url = Url::parse(value.trim()).map_err(|_| invalid)?;
    if value.len() > 1024
        || url.scheme() != "https"
        || url.host_str().is_none()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid);
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

impl Profile {
    pub fn read() -> SyncResult<Option<Self>> {
        let f = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(PROFILE)
        {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            v => v.map_err(|_| FILE_ERROR)?,
        };
        let meta = f.metadata().map_err(|_| FILE_ERROR)?;
        // SAFETY: 仅查询当前进程有效用户。
        if !meta.is_file()
            || meta.len() > 4096
            || meta.mode() & 0o077 != 0
            || meta.nlink() != 1
            || meta.uid() != unsafe { libc::geteuid() }
        {
            return Err(FILE_ERROR);
        }
        let mut raw = Vec::new();
        f.take(4097).read_to_end(&mut raw).map_err(|_| FILE_ERROR)?;
        let p: Self = serde_json::from_slice(&raw).map_err(|_| FILE_ERROR)?;
        if raw.len() > 4096
            || Uuid::parse_str(&p.device_id).is_err()
            || !valid_secret(&p.token)
            || endpoint(&p.endpoint)? != p.endpoint
        {
            return Err(FILE_ERROR);
        }
        Ok(Some(p))
    }
    pub fn write(&self) -> SyncResult<()> {
        let tmp = format!(".sync-{}.tmp", Uuid::new_v4());
        let mut file = OpenOptions::new()
            .write(true)
            .mode(0o600)
            .create_new(true)
            .open(&tmp)
            .map_err(|_| FILE_ERROR)?;
        let mut store = || -> SyncResult<()> {
            file.write_all(&serde_json::to_vec(self).map_err(|_| FILE_ERROR)?)
                .map_err(|_| FILE_ERROR)?;
            file.sync_all().map_err(|_| FILE_ERROR)?;
            // 独占发布，不能覆盖先前或其他进程创建的身份。
            fs::hard_link(&tmp, PROFILE).map_err(|_| FILE_ERROR)
        };
        let result = store();
        fs::remove_file(tmp).map_err(|_| FILE_ERROR)?;
        result
    }
    pub fn remove() -> SyncResult<()> {
        if Path::new(PROFILE).try_exists().map_err(|_| FILE_ERROR)? {
            fs::remove_file(PROFILE).map_err(|_| FILE_ERROR)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_private_tls_endpoint() {
        for url in [
            "http://example.com",
            "https://u:p@example.com/sync",
            "file:///tmp",
            "https://example.com/?key=test",
            "https://example.com/#token",
        ] {
            assert!(endpoint(url).is_err());
        }
        assert_eq!(
            endpoint("https://example.com/dogo/sync/").ok().as_deref(),
            Some("https://example.com/dogo/sync")
        );
        assert!(!valid_secret(&" ".repeat(43)));
    }
}
