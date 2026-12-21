//! 每个用例在临时数据目录中启动 Cargo 刚构建的服务和本地测试端点。
use std::{path::Path, process::Command};

fn run(script: &str) {
    let server = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new("python3")
        .current_dir(server.join("../.."))
        .arg(server.join("tests").join(script))
        .arg(env!("CARGO_BIN_EXE_dogoharness"))
        .args((script == "plugins_flow.py" && cfg!(feature = "test-probe")).then_some("--probe"))
        .output()
        .expect("集成测试需要 Python 3");
    assert!(
        output.status.success(),
        "{script} 失败\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn web_chat_and_dynamic_mcp() {
    run("web_flow.py");
}
#[test]
fn event_driven_transport() {
    run("event_flow.py");
}
#[test]
fn turn_control() {
    run("turn_control.py");
}
#[test]
fn tool_call_policy() {
    run("tool_policy.py");
}
#[cfg(all(target_os = "macos", feature = "vision"))]
#[test]
fn desktop_vision() {
    run("vision_flow.py");
}

#[test]
fn desktop_model_routing() {
    run("desktop_flow.py");
}
#[test]
fn parallel_workflow() {
    run("parallel_flow.py");
}
#[cfg(unix)]
#[test]
fn desktop_markdown_and_local_cli() {
    run("documents_cli.py");
}
#[test]
fn hybrid_conversation() {
    run("hybrid_flow.py");
}
#[test]
fn plugin_registry() {
    run("plugins_flow.py");
}

#[test]
fn optional_policies() {
    run("optional_flow.py");
}

#[test]
fn assistant_management() {
    run("agent_management.py");
}

#[test]
fn project_management() {
    run("project_management.py");
}

#[test]
fn conversation_management() {
    run("conversation_management.py");
}

#[test]
fn history_branches_and_local_data() {
    run("local_data.py");
}
