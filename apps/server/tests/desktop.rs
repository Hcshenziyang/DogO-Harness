//! 每个用例在临时数据目录中启动 Cargo 刚构建的服务和本地测试端点。
use std::{path::Path, process::Command};

fn run(script: &str) {
    let server = Path::new(env!("CARGO_MANIFEST_DIR"));
    let full = cfg!(all(feature = "compression", feature = "triggers"));
    let output = Command::new("python3")
        .env_remove("DOGO_FEATURES")
        .env_remove("DOGO_FEATURE_KNOWLEDGE_SYNC")
        .env_remove("DOGO_FEATURE_GREETING")
        .env_remove("DOGO_FEATURE_SCHEDULER")
        .env_remove("DOGO_FEATURE_COMPRESSION")
        .env_remove("DOGO_PLUGINS")
        .current_dir(server.join("../.."))
        .arg(server.join("tests").join(script))
        .arg(env!("CARGO_BIN_EXE_dogoharness"))
        // 部分插件构建使用实际编译进来的集合，避免假定启用压缩就包含所有插件。
        .arg(if full { "full" } else { "" })
        .arg(if cfg!(feature = "triggers") {
            "triggers"
        } else {
            "none"
        })
        .arg(if cfg!(feature = "compression") {
            "compression"
        } else {
            "none"
        })
        .arg(if cfg!(feature = "test-probe") {
            "probe"
        } else {
            "none"
        })
        .arg(if cfg!(feature = "knowledge-sync") {
            "knowledge-sync"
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
fn concurrent_desktop_transport() {
    run("pipe_concurrency.py");
}

#[test]
fn event_driven_transport() {
    run("event_flow.py");
}

#[test]
fn desktop_model_routing() {
    run("desktop_flow.py");
}

#[test]
fn model_concurrency() {
    run("model_concurrency.py");
}

#[cfg(unix)]
#[test]
fn desktop_markdown_and_local_cli() {
    run("documents_cli.py");
}
#[test]
fn single_execution_identity() {
    run("execution_identity.py");
}

#[test]
fn task_lifecycle() {
    run("task_lifecycle.py");
}

#[test]
fn paused_tasks() {
    run("paused_tasks.py");
}

#[test]
fn supervisor_dialogue() {
    run("coordinator.py");
}

#[test]
fn execution_discussion() {
    run("execution_discussion.py");
}

#[test]
fn agent_dispatch() {
    run("agent_dispatch.py");
}

#[test]
fn independent_models() {
    run("independent_models.py");
}

#[test]
fn delegated_models() {
    run("delegated_models.py");
}

#[test]
fn delegated_git() {
    run("delegated_git.py");
}

#[test]
fn delegated_commands() {
    run("delegated_commands.py");
}

#[test]
fn delegated_reports() {
    run("delegated_reports.py");
}

#[test]
fn agent_writes() {
    run("agent_writes.py");
}

#[test]
fn workspace_management() {
    run("workspace_management.py");
}

#[test]
fn supervisor_recovery() {
    run("coordinator_recovery.py");
}

#[test]
fn supervisor_branches() {
    run("coordinator_branches.py");
}

#[test]
fn supervisor_reflection() {
    run("coordinator_reflection.py");
}

#[test]
fn sync_controls() {
    run("sync_controls.py");
}

#[test]
fn supervisor_knowledge() {
    run("coordinator_knowledge.py");
}

#[test]
fn builtin_web_search() {
    run("web_search.py");
}

#[test]
fn supervisor_proposals() {
    run("proposal_inbox.py");
}

#[test]
fn immediate_knowledge() {
    run("immediate_knowledge.py");
}

#[test]
fn supervisor_workflow() {
    run("supervisor_workflow.py");
}

#[test]
fn supervisor_handoff() {
    run("supervisor_handoff.py");
}

#[test]
fn supervisor_bundles() {
    run("supervisor_bundles.py");
}

#[test]
fn supervisor_parallel() {
    run("supervisor_parallel.py");
}

#[test]
fn supervisor_experiments() {
    run("supervisor_experiments.py");
}

#[test]
fn supervisor_flow() {
    run("supervisor_flow.py");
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

#[cfg(feature = "triggers")]
#[test]
fn session_triggers() {
    run("automation.py");
}

#[test]
fn supervisor_permissions() {
    run("supervisor_permissions.py");
}

#[test]
fn autonomous_resources() {
    run("autonomous_resources.py");
}

#[test]
fn context_calibration() {
    run("context_calibration.py");
}
