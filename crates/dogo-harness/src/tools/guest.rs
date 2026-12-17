//! One-shot Linux execution. Copy explicitly selected files over stdin, never mount a host path.
use crate::store::ExecutionRules;
use base64::{Engine, engine::general_purpose::STANDARD};
use tokio::process::Command;

pub fn validate(rules: &ExecutionRules) -> Result<(), String> {
    let target = &rules.execution;
    if target.is_empty() {
        return Ok(());
    }
    let (kind, id) = target
        .split_once(':')
        .ok_or("执行目标格式应为 docker:镜像、vm:实例或 ssh:主机别名")?;
    if id.len() > 160
        || !id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        || !id.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || b"._-".contains(&b)
                || kind == "docker" && b"/:@".contains(&b)
        })
        || !matches!(kind, "docker" | "vm" | "ssh")
    {
        return Err("执行目标格式无效".into());
    }
    if rules.transfer.len() > 128 {
        return Err("每次最多传输 128 个文件".into());
    }
    for name in &rules.transfer {
        if name.len() > 512
            || name.split('/').any(|part| {
                part.is_empty()
                    || part.starts_with(['.', '-'])
                    || !part
                        .chars()
                        .all(|c| c.is_alphanumeric() || "._- ".contains(c))
                    || [
                        "secret",
                        "token",
                        "credential",
                        "id_rsa",
                        "id_ed25519",
                        ".key",
                        ".pem",
                        ".p12",
                        ".pfx",
                        ".sqlite",
                        ".db",
                        ".env",
                        "password",
                    ]
                    .iter()
                    .any(|k| part.to_lowercase().contains(k))
            })
        {
            return Err("传输仅允许明确列出的普通相对路径，排除隐藏、密钥和数据库文件".into());
        }
    }
    Ok(())
}

fn process(target: &str) -> Result<Command, String> {
    let (kind, id) = target.split_once(':').ok_or("请先选择执行目标")?;
    let mut child = match kind {
        "docker" => {
            let mut cmd = Command::new("docker");
            cmd.args([
                "run",
                "--rm",
                "--pull=never",
                "-i",
                "--network=none",
                "--cap-drop=ALL",
                "--read-only",
                "--user",
                "65534:65534",
                "--security-opt=no-new-privileges",
                "--pids-limit=128",
                "--memory=1g",
                "--cpus=2",
                "--tmpfs",
                "/tmp:rw,nosuid,nodev,size=256m,mode=1777",
                "--entrypoint",
                "/bin/sh",
                id,
                "-s",
            ]);
            cmd
        }
        "vm" => {
            let mut cmd = Command::new("multipass");
            cmd.args(["exec", id, "--", "/bin/sh", "-s"]);
            cmd
        }
        "ssh" => {
            let mut cmd = Command::new("/usr/bin/ssh");
            cmd.args([
                "-T",
                "-oBatchMode=yes",
                "-oConnectTimeout=8",
                "-oStrictHostKeyChecking=yes",
                "-oForwardAgent=no",
                "-oForwardX11=no",
                "-oClearAllForwardings=yes",
                "-oPermitLocalCommand=no",
                "-oRemoteCommand=none",
                "--",
                id,
                "/bin/sh -s",
            ]);
            cmd
        }
        _ => return Err("未知执行环境".into()),
    };
    child.env_clear().current_dir("/");
    for key in ["PATH", "HOME", "SSH_AUTH_SOCK"] {
        if let Some(value) = std::env::var_os(key) {
            child.env(key, value);
        }
    }
    Ok(child)
}

fn script(root: &str, files: &[String], command: &str) -> Result<Vec<u8>, String> {
    let mut result = String::from(
        "set -eu\numask 077\nd=$(mktemp -d /tmp/dogo.XXXXXXXX)\ntrap 'rm -rf -- \"$d\"' EXIT\ncd \"$d\"\nexport HOME=\"$d\" TMPDIR=\"$d\"\n",
    );
    for file in files {
        let body = crate::workspace::read(root, file)
            .map_err(|e| format!("无法读取 {file}，未发送。{e}"))?;
        if let Some((dir, _)) = file.rsplit_once('/') {
            result.push_str(&format!("mkdir -p './{dir}'\n"));
        }
        result.push_str(&format!(
            "base64 -d > './{file}' <<'DOGO_DATA'\n{}\nDOGO_DATA\n",
            STANDARD.encode(body.as_bytes())
        ));
        if result.len() > 12 * 1024 * 1024 {
            return Err("传输超过上限，未发送任何文件".into());
        }
    }
    result.push_str(&format!("base64 -d > .dogo-script <<'DOGO_DATA'\n{}\nDOGO_DATA\ntimeout 55 /bin/sh .dogo-script </dev/null\n",STANDARD.encode(command.as_bytes())));
    Ok(result.into_bytes())
}

pub(super) async fn execute(
    root: &str,
    rules: &ExecutionRules,
    command: &str,
) -> Result<super::command::CommandOutput, String> {
    validate(rules)?;
    let data = tokio::task::block_in_place(|| script(root, &rules.transfer, command))?;
    super::command::run_process(process(&rules.execution)?, Some(data)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn targets_and_copy_boundaries() {
        let mut rule = ExecutionRules::default();
        for (kind, needle) in [
            ("docker:busybox:local", "--network=none"),
            ("vm:dev", "exec"),
            ("ssh:qa", "-oStrictHostKeyChecking=yes"),
        ] {
            rule.execution = kind.into();
            validate(&rule).unwrap();
            let cmd = process(kind).unwrap();
            assert!(cmd.as_std().get_args().any(|a| a == needle));
        }
        rule.execution = "ssh:-oProxyCommand=echo".into();
        assert!(validate(&rule).is_err());
        rule.execution = "ssh:qa".into();
        for bad in [
            ".env",
            "x/../y",
            "/tmp/q",
            "key.pem",
            "auth/credentials.txt",
            "foo'",
            "x;id",
        ] {
            rule.transfer = vec![bad.into()];
            assert!(validate(&rule).is_err());
        }
        let body = script(
            env!("CARGO_MANIFEST_DIR"),
            &["Cargo.toml".into()],
            "cat 'Cargo.toml'",
        )
        .unwrap();
        let data = String::from_utf8(body).unwrap();
        assert!(
            !data.contains("cat 'Cargo") && data.contains("timeout 55") && !data.contains(".env")
        );
    }
}
