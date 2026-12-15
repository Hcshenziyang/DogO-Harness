//! 在不启动网络和 SQLite 的条件下检验连接恢复及授权边界。
#![cfg(feature = "client")]
use dogo_mcp::{Binding, BindingStore, Catalog, McpClient, MissingBinding, ToolGrant};
use std::io;

const NAME: &str = "mcp__demo__list";
struct Saved;
impl BindingStore for Saved {
    type Error = io::Error;
    fn bindings(&self, agent_id: i64) -> io::Result<Vec<Binding>> {
        if agent_id != 7 {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(vec![Binding {
            id: 12,
            name: "demo".into(),
            transport: "stdio".into(),
            revision: 3,
            profile_key: "key".into(),
            catalog: Catalog::from([(
                NAME.into(),
                ToolGrant {
                    original: "list".into(),
                    connection: "saved".into(),
                    enabled: true,
                    discovered: true,
                },
            )]),
        }])
    }
    fn save_binding(
        &self,
        _agent_id: i64,
        _id: Option<i64>,
        _name: &str,
        _transport: &str,
        _catalog: &Catalog,
        _profile: Option<&str>,
    ) -> io::Result<(i64, i64, String)> {
        panic!("过期授权不能写回")
    }
    fn remove_binding(&self, _agent_id: i64, _id: i64) -> io::Result<bool> {
        Ok(false)
    }
}

#[tokio::test]
async fn saved_permissions_cannot_start_a_connection() {
    assert!(McpClient::load(6, Saved).is_err());
    let client = McpClient::load(7, Saved).unwrap();
    client.recover().await;
    let servers = client.servers().await;
    assert_eq!(servers[0]["connected"], false);
    assert_eq!(servers[0]["enabled_tools"][0], NAME);
    let snapshot = client.with_authorized_tools(|s| s).await;
    assert_eq!(snapshot.definitions().count(), 0);
    assert!(!client.authorized(NAME, &snapshot).await);
    assert!(snapshot.permit(NAME).await.is_err());
}

#[tokio::test]
async fn stale_revision_and_unknown_id_do_not_update_grants() {
    let client = McpClient::load(7, Saved).unwrap();
    assert!(
        !client
            .set_grants(12, 2, [(NAME.into(), false)].into())
            .await
            .unwrap()
    );
    let error = client.disconnect(77).await.unwrap_err();
    assert!(error.is::<MissingBinding>());
    assert_eq!(client.servers().await[0]["revision"], 3);
}
