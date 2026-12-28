//! 使用原定时刻去重，服务离线时只补最近的一次。间隔为秒，不按夏令时切换。
use dogo_plugin_api::runs::{
    RunResult,
    delivery::{Delivery, SessionPort},
};

pub const SPEC: dogo_plugin_api::PluginSpec = dogo_plugin_api::PluginSpec::trigger("scheduler");

pub fn valid(due: Option<i64>, period: Option<i64>) -> bool {
    matches!(due, Some(1..=253402300799)) && matches!(period, Some(60..=31536000))
}

fn latest(due: i64, period: i64, now: i64) -> i64 {
    due + (now - due) / period * period
}
pub fn tick(
    port: SessionPort,
    id: i64,
    due: i64,
    period: i64,
    now: i64,
    mut input: Delivery,
) -> RunResult<i64> {
    let scheduled = latest(due, period, now);
    input.key = format!("schedule:{id}:{scheduled}");
    port.deliver(input)?;
    Ok(scheduled + period)
}
#[test]
fn skips_old_slots() {
    assert_eq!(latest(100, 60, 281), 280);
}
