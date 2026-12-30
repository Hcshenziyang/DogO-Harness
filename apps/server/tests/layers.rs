//! 检查跨模块的显式 Rust 路径。main.rs 是组装入口，子模块内的组织方式由各模块自己决定。
//! 只依赖语法树，不为排版、注释、文件长度或某个函数的名字写断言。
use std::{collections::BTreeSet, fs, path::Path};
use syn::{
    ItemMod, UseTree,
    visit::{self, Visit},
};

fn allowed(module: &str) -> &'static [&'static str] {
    match module {
        "model" => &[],
        "endpoint" => &["config"],
        "cancellation" => &["dogo_storage"],
        "agent" => &["model", "dogo_skills", "dogo_storage"],
        "config" => &["model"],
        "session" => &[
            "agent",
            "project",
            "runtime",
            "model",
            "store",
            // session/history.rs 暂时保留既有管理端命令展示。
            "tools",
            "dogo_ai",
            "dogo_agent",
            "dogo_storage",
        ],
        "context" => &[
            "agent",
            "events",
            "model",
            "runtime",
            "store",
            "dogo_ai",
            "dogo_agent",
        ],
        // 生命周期输出与步骤审计共享事件关联，但不依赖执行或业务模块。
        "events" => &["dogo_ai", "dogo_agent", "dogo_storage"],
        "project" => &[
            "agent",
            "cancellation",
            "events",
            "runtime",
            "store",
            "tools",
            "workspace",
            "dogo_storage",
        ],
        "llm" => &["cancellation", "config", "model", "dogo_ai"],
        "tools" => &[
            "agent",
            "dogo_agent",
            "cancellation",
            "config",
            "events",
            "store",
            "workspace",
            "dogo_storage",
            "dogo_mcp",
            "dogo_skills",
        ],
        "runtime" => &[
            "dogo_agent",
            "dogo_ai",
            "dogo_storage",
            "agent",
            "cancellation",
            "config",
            "context",
            "events",
            "llm",
            "model",
            "project",
            "session",
            "store",
            "tools",
            "workspace",
        ],
        "compression" => &["dogo_ai", "dogo_plugin_api"],
        "greeting" | "scheduler" => &["dogo_plugin_api"],
        // 同步插件只使用受限知识接口、桌面管道路由与 HTTPS 客户端。
        "knowledge-sync" => &["dogo_plugin_api", "axum", "reqwest"],
        // 管理接口可以访问存储和工具配置。启动、暂停及恢复回合必须经过 runs。
        "plugins" => &[
            "dogo_plugin_api",
            "context",
            "agent",
            "api",
            "config",
            "runs",
            "dogo_storage",
            "axum",
        ],
        "api" => &[
            "dogo_plugin_api",
            "plugins",
            "endpoint",
            "dogo_storage",
            "agent",
            "config",
            "llm",
            "model",
            "runs",
            "store",
            "tools",
            "workspace",
        ],
        _ => panic!("请为新模块 {module} 指定依赖边界"),
    }
}

struct Imports {
    depth: usize,
    targets: BTreeSet<String>,
}

impl Imports {
    // 非 use 路径与分组导入均可指向 crate 根。子模块间的 super:: 不会跨越分层。
    fn path(&mut self, parts: &[String]) {
        let target = match parts {
            [head, next, ..] if head == "crate" || head == "dogo_harness" => Some(next),
            [head, ..]
                if matches!(
                    head.as_str(),
                    "axum"
                        | "tower"
                        | "tower_http"
                        | "reqwest"
                        | "dogo_plugin_api"
                        | "dogo_ai"
                        | "dogo_agent"
                        | "dogo_storage"
                        | "dogo_skills"
                        | "dogo_memory"
                        | "dogo_mcp"
                ) =>
            {
                Some(head)
            }
            _ if parts.len() > self.depth && parts[..self.depth].iter().all(|p| p == "super") => {
                parts.get(self.depth)
            }
            _ => None,
        };
        if let Some(name) = target {
            self.targets.insert(name.clone());
        }
    }

    fn imports(&mut self, tree: &UseTree, mut path: Vec<String>) {
        let last = match tree {
            UseTree::Group(group) => {
                for sub in &group.items {
                    self.imports(sub, path.clone());
                }
                return;
            }
            UseTree::Path(node) => {
                path.push(node.ident.to_string());
                return self.imports(&node.tree, path);
            }
            UseTree::Name(node) => node.ident.to_string(),
            UseTree::Rename(node) => node.ident.to_string(),
            UseTree::Glob(_) => "*".to_owned(),
        };
        path.push(last);
        self.path(&path);
    }
}

impl<'ast> Visit<'ast> for Imports {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        self.imports(&item.tree, vec![]);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        self.path(
            &path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect::<Vec<_>>(),
        );
        visit::visit_path(self, path);
    }

    fn visit_item_mod(&mut self, item: &'ast ItemMod) {
        self.depth += 1;
        visit::visit_item_mod(self, item);
        self.depth -= 1;
    }
}

fn inspect(root: &Path, path: &Path, violations: &mut BTreeSet<String>) {
    if path.is_dir() {
        for item in fs::read_dir(path).unwrap() {
            inspect(root, &item.unwrap().path(), violations);
        }
        return;
    }
    if path.extension().is_none_or(|s| s != "rs") || path == root.join("main.rs") {
        return;
    }
    let relative = path.strip_prefix(root).unwrap();
    let owner = Path::new(relative.iter().next().unwrap())
        .file_stem()
        .unwrap()
        .to_str()
        .unwrap();
    let owner = if relative.starts_with("plugins") && root == Path::new("../..") {
        relative.iter().nth(1).unwrap().to_str().unwrap()
    } else {
        owner
    };
    let file = syn::parse_file(&fs::read_to_string(path).unwrap())
        .unwrap_or_else(|e| panic!("{} {e}", path.display()));
    // 连同 lib.rs 和内嵌模块一起检查，避免从 crate 根再次绕到插件目录。
    if root.ends_with("dogo-harness/src") || owner == "plugins" {
        struct Host;
        impl<'ast> Visit<'ast> for Host {
            fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
                assert!(
                    !attr.path().is_ident("path"),
                    "Harness 和插件装配层不应挂载外部模块"
                );
                visit::visit_attribute(self, attr);
            }
        }
        Host.visit_file(&file);
    }
    if path == root.join("lib.rs") {
        return;
    }
    let permitted = allowed(owner);
    let depth = relative.iter().count() - usize::from(path.ends_with("mod.rs"));
    let mut imports = Imports {
        depth,
        targets: BTreeSet::new(),
    };
    imports.visit_file(&file);
    for target in imports.targets {
        // 模型登录回调与本地模拟服务也使用 HTTP。配置和来源校验借用 reqwest::Url。
        let http = match target.as_str() {
            "axum" | "tower" | "tower_http" => matches!(owner, "api" | "llm"),
            "reqwest" => matches!(owner, "api" | "config" | "llm" | "tools"),
            _ => false,
        };
        if !http && target != owner && !permitted.contains(&target.as_str()) {
            violations.insert(format!("{}  {owner} → {target}", path.display()));
        }
    }
}

#[test]
fn rust_modules_obey_dependency_boundaries() {
    let mut violations = BTreeSet::new();
    for root in ["src", "../../crates/dogo-harness/src"].map(Path::new) {
        inspect(root, root, &mut violations);
    }
    // 每个内置插件独立编译，检查其引用是否只经过公开协议。
    let workspace = Path::new("../..");
    let plugins = workspace.join("plugins");
    if plugins.is_dir() {
        inspect(workspace, &plugins, &mut violations);
    }
    assert!(
        violations.is_empty(),
        "请检查模块职责及 docs/architecture.md\n{}",
        violations.into_iter().collect::<Vec<_>>().join("\n")
    );
}

/// 用 Cargo 解析后的包名检查真实依赖（包括重命名的依赖），开发测试依赖单独处理。
#[test]
fn packages_keep_one_way_dependencies() {
    let allowed: &[(&str, &[&str])] = &[
        ("dogo-ai", &[]),
        ("dogo-agent", &["dogo-ai"]),
        ("dogo-skills", &[]),
        ("dogo-memory", &[]),
        ("dogo-mcp", &[]),
        ("dogo-storage", &["dogo-skills", "dogo-memory", "dogo-mcp"]),
        (
            "dogo-harness",
            &[
                "dogo-ai",
                "dogo-agent",
                "dogo-storage",
                "dogo-skills",
                "dogo-mcp",
            ],
        ),
        ("dogo-plugin-api", &["dogo-harness"]),
        ("dogo-plugin-compression", &["dogo-plugin-api", "dogo-ai"]),
        ("dogo-plugin-greeting", &["dogo-plugin-api"]),
        ("dogo-plugin-scheduler", &["dogo-plugin-api"]),
        ("dogo-plugin-knowledge-sync", &["dogo-plugin-api"]),
        (
            "dogoharness",
            &[
                "dogo-harness",
                "dogo-storage",
                "dogo-plugin-api",
                "dogo-plugin-compression",
                "dogo-plugin-greeting",
                "dogo-plugin-scheduler",
                "dogo-plugin-knowledge-sync",
            ],
        ),
    ];
    let data = cargo(&[
        "metadata",
        "--locked",
        "--offline",
        "--format-version",
        "1",
        "--no-deps",
    ]);
    let metadata: serde_json::Value = serde_json::from_str(&data).unwrap();
    let packages = metadata["packages"].as_array().unwrap();
    let workspace = Path::new(metadata["workspace_root"].as_str().unwrap());
    for &(name, targets) in allowed {
        let package = packages
            .iter()
            .find(|pkg| pkg["name"] == name)
            .unwrap_or_else(|| panic!("缺少工作区成员 {name}"));
        let path = if name == "dogoharness" {
            workspace.join("apps/server")
        } else if let Some(id) = name.strip_prefix("dogo-plugin-")
            && id != "api"
        {
            workspace.join("plugins").join(id)
        } else {
            workspace.join("crates").join(name)
        };
        assert_eq!(
            Path::new(package["manifest_path"].as_str().unwrap()),
            path.join("Cargo.toml")
        );
        if name == "dogo-harness" {
            for id in ["compression", "delivery"] {
                assert!(
                    package["features"].get(id).is_none(),
                    "运行策略 {id} 应在服务端装配"
                );
            }
        }
        for dep in package["dependencies"].as_array().unwrap() {
            if dep["kind"] == "dev" || dep["path"].is_null() {
                continue;
            }
            let other = dep["name"].as_str().unwrap();
            if name == "dogoharness"
                && other.starts_with("dogo-plugin-")
                && other != "dogo-plugin-api"
            {
                assert_eq!(dep["optional"], true, "具体插件必须可以从服务端裁剪");
            }
            assert!(targets.contains(&other), "{name} 不应依赖 {other}");
        }
    }
}

fn cargo(args: &[&str]) -> String {
    let result = std::process::Command::new(env!("CARGO"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}

/// 工作区统一编译会合并可选特性，因此分别检查各库的依赖树。
#[test]
fn standalone_agent_does_not_pull_in_the_host() {
    for name in [
        "dogo-agent",
        "dogo-skills",
        "dogo-memory",
        "dogo-storage",
        "dogo-mcp",
    ] {
        let mut args = vec![
            "tree",
            "--offline",
            "--locked",
            "-p",
            name,
            "--edges",
            "normal",
            "--prefix",
            "none",
        ];
        if name == "dogo-mcp" {
            args.push("--no-default-features");
        }
        let tree = cargo(&args);
        let deps: BTreeSet<_> = tree
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .collect();
        if name == "dogo-agent" {
            assert!(deps.contains("dogo-ai"));
        }
        if name != "dogo-storage" {
            for host in ["rusqlite", "libsqlite3-sys", "tokio"] {
                assert!(!deps.contains(host), "{name} 引入了 {host}");
            }
        }
        for host in ["dogoharness", "dogo-harness", "reqwest", "axum", "rmcp"] {
            assert!(!deps.contains(host), "{name} 引入了 {host}");
        }
    }
}

#[test]
fn minimal_binary_does_not_link_concrete_plugins() {
    let tree = cargo(&[
        "tree",
        "--locked",
        "--offline",
        "-p",
        "dogoharness",
        "--no-default-features",
        "--edges",
        "normal",
        "--prefix",
        "none",
    ]);
    for name in tree
        .lines()
        .filter_map(|line| line.split_whitespace().next())
    {
        assert!(
            !name.starts_with("dogo-plugin-") || name == "dogo-plugin-api",
            "最小服务引入了 {name}"
        );
    }
}
