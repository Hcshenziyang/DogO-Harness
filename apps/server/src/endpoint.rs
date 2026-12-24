//! 仅接受桌面客户端的私有管道，不监听网络端口。
use dogo_harness::config::HostAccess;
use std::{env, error::Error, path::PathBuf};

pub struct Endpoint {
    pub events: bool,
    pub documents: Option<PathBuf>,
}
impl Endpoint {
    pub fn load() -> Result<Self, Box<dyn Error>> {
        if env::args().nth(1).as_deref() != Some("--stdio") {
            return Err("请从 DogO.app 启动桌面服务（--stdio）".into());
        }
        Ok(Self {
            events: env::var("DOGO_PIPE_EVENTS").as_deref() == Ok("1"),
            documents: env::var_os("DOGO_DOCUMENTS_DIR").map(PathBuf::from),
        })
    }
    pub fn access(&self) -> Result<HostAccess, Box<dyn Error>> {
        Ok(HostAccess::Local {
            data_dir: env::current_dir()?
                .into_os_string()
                .into_string()
                .map_err(|_| "数据目录路径无效")?,
        })
    }
}
