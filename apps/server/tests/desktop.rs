//! 每个用例在临时数据目录中启动 Cargo 刚构建的服务和本地测试端点。
use std::{path::Path, process::Command};

fn run(script: &str) {
    let server = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new("python3")
        .env_remove("DOGO_FEATURES")
        .env_remove("DOGO_FEATURE_GREETING")
        .env_remove("DOGO_FEATURE_SCHEDULER")
        .env_remove("DOGO_FEATURE_COMPRESSION")
        .env_remove("DOGO_PLUGINS")
        .current_dir(server.join("../.."))
        .arg(server.join("tests").join(script))
        .arg(env!("CARGO_BIN_EXE_dogoharness"))
        .arg(if cfg!(feature = "compression") {
            "full"
        } else {
            "minimal"
        })
        .arg(if cfg!(feature = "triggers") {
            "triggers"
        } else {
            "none"
        })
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
fn desktop_only() {
    let output = Command::new(env!("CARGO_BIN_EXE_dogoharness"))
        .arg(if cfg!(feature = "triggers") {
            "triggers"
        } else {
            "none"
        })
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--stdio"));
}
#[test]
fn desktop_acceptance() {
    run("minimal_acceptance.py");
}
#[test]
fn event_driven_transport() {
    run("event_flow.py");
}
#[test]
fn desktop_model_routing() {
    run("desktop_flow.py");
}
#[cfg(unix)]
#[test]
fn desktop_markdown_and_local_cli() {
    run("documents_cli.py");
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

#[cfg(all(feature = "triggers", feature = "compression"))]
#[test]
fn session_triggers() {
    run("automation.py");
}
