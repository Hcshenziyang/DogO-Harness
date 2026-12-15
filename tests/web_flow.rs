use std::process::Command;

/// 把 Cargo 构建的服务程序交给 Python 测试，覆盖从网页 API、Agent Loop 到 MCP 的完整链路。
#[test]
fn web_chat_and_dynamic_mcp() {
    let result = Command::new("python3")
        .arg("tests/web_flow.py")
        .arg(env!("CARGO_BIN_EXE_dogoharness"))
        .output()
        .expect("运行网页集成测试需要 Python 3");
    assert!(
        result.status.success(),
        "网页集成测试失败\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn desktop_model_routing() {
    let status = Command::new("python3")
        .arg("tests/desktop_flow.py")
        .arg(env!("CARGO_BIN_EXE_dogoharness"))
        .status()
        .expect("运行桌面集成测试需要 Python 3");
    assert!(status.success(), "桌面管道集成测试失败");
}

#[test]
fn parallel_workflow() {
    let status = Command::new("python3")
        .arg("tests/parallel_flow.py")
        .arg(env!("CARGO_BIN_EXE_dogoharness"))
        .status()
        .expect("运行并行协作测试需要 Python 3");
    assert!(status.success(), "并行协作测试失败");
}

#[cfg(unix)]
#[test]
fn desktop_markdown_and_local_cli() {
    assert!(
        Command::new("python3")
            .arg("tests/documents_cli.py")
            .arg(env!("CARGO_BIN_EXE_dogoharness"))
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn hybrid_conversation() {
    assert!(
        Command::new("python3")
            .arg("tests/hybrid_flow.py")
            .arg(env!("CARGO_BIN_EXE_dogoharness"))
            .status()
            .unwrap()
            .success()
    );
}
