//! 只生成执行端的历史摘要，压缩时机和保留范围由宿主的调度者决定。
mod summary;

use dogo_plugin_api::{
    PluginSpec,
    compression::{Compression, CompressionInput},
};

struct History;

impl Compression for History {
    fn summary(&self, input: CompressionInput<'_>) -> String {
        let mut text = summary::progress(input.earlier);
        summary::add_excerpts(input.earlier, &mut text);
        text
    }
}

pub const SPEC: PluginSpec = PluginSpec {
    id: "compression",
    depends_on: &[],
    install: None,
    compression: Some(|| Box::new(History)),
};

#[test]
fn summary_keeps_record_numbers_without_copying_raw_tool_data_or_reasoning() {
    use serde_json::json;
    let earlier = [
        json!({"type":"message","role":"user","content":"优先确认变更"}),
        json!({"type":"reasoning","content":"PRIVATE REASONING"}),
        json!({"type":"function_call","name":"run_command","call_id":"1","arguments":"PRIVATE ARGS"}),
        json!({"type":"function_call_output","call_id":"1","output":"PRIVATE OUTPUT"}),
        json!({"type":"message","role":"assistant","content":"已完成核对"}),
    ];
    let plugin = SPEC.compression.unwrap()();
    let text = plugin.summary(CompressionInput { earlier: &earlier });
    assert!(text.contains("[1] 用户 优先确认变更"));
    assert!(text.contains("[4]命令已返回"));
    assert!(text.contains("[5] 助手 已完成核对"));
    assert!(!text.contains("PRIVATE"));
}
