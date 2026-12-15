//! 桌面管道与 HTTP 的入口配置只在服务组装时读取。
use dogo_harness::config::HostAccess;
use std::{env, error::Error, path::PathBuf};

/// 桌面管道和 HTTP 互斥。只有桌面可挂载个人文档、接收私有事件。
pub enum Endpoint {
    Desktop {
        events: bool,
        documents: Option<PathBuf>,
    },
    Http {
        port: u16,
        secret: Option<String>,
    },
}

impl Endpoint {
    pub fn load() -> Result<Self, Box<dyn Error>> {
        if env::args().nth(1).as_deref() == Some("--stdio") {
            return Ok(Self::Desktop {
                events: env::var("DOGO_PIPE_EVENTS").as_deref() == Ok("1"),
                documents: env::var_os("DOGO_DOCUMENTS_DIR").map(PathBuf::from),
            });
        }
        let secret = env::var("DOGO_WEB_ADMIN_TOKEN").ok();
        if secret
            .as_ref()
            .is_some_and(|s| s.len() < 32 || !s.bytes().all(|b| b.is_ascii_graphic()))
        {
            return Err("Web 管理令牌至少 32 位，不可包含空白".into());
        }
        let port = env::var("DOGO_API_PORT")
            .unwrap_or_else(|_| "8787".into())
            .parse()?;
        Ok(Self::Http { port, secret })
    }

    /// 只有私有管道可使用进程工作目录中的全局技能，HTTP 管理令牌不能授予此能力。
    pub fn access(&self) -> Result<HostAccess, Box<dyn Error>> {
        Ok(match self {
            Self::Desktop { .. } => HostAccess::Local {
                data_dir: env::current_dir()?
                    .into_os_string()
                    .into_string()
                    .map_err(|_| "数据目录路径无效")?,
            },
            Self::Http {
                secret: Some(_), ..
            } => HostAccess::Managed,
            Self::Http { secret: None, .. } => HostAccess::Standard,
        })
    }

    pub fn pipe_events(&self) -> bool {
        matches!(self, Self::Desktop { events: true, .. })
    }
}
