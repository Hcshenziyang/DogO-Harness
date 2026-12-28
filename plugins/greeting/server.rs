//! 日期由桌面首个窗口按用户日历给出；服务重连本身不是启动事件。
use dogo_plugin_api::runs::{
    RunResult,
    delivery::{Delivery, SessionPort},
};

pub const SPEC: dogo_plugin_api::PluginSpec = dogo_plugin_api::PluginSpec::trigger("greeting");

pub fn valid(due: Option<i64>, period: Option<i64>) -> bool {
    due.is_none() && period.is_none()
}

pub fn open(port: SessionPort, id: i64, date: &str, mut input: Delivery) -> RunResult<()> {
    input.key = format!("greeting:{id}:{date}");
    port.deliver(input)?;
    Ok(())
}
