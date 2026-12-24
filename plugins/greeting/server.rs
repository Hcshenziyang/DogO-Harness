//! 日期由桌面首个窗口按用户日历给出；服务重连本身不是启动事件。
use dogo_harness::runs::{
    RunResult,
    delivery::{Delivery, SessionPort},
};
pub(super) fn open(port: SessionPort, id: i64, date: &str, mut input: Delivery) -> RunResult<()> {
    input.key = format!("greeting:{id}:{date}");
    port.deliver(input)?;
    Ok(())
}
