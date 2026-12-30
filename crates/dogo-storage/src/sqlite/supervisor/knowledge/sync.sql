-- 仅元数据。连接地址和设备令牌由同步插件单独保管。
CREATE TABLE IF NOT EXISTS sync_state(
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    device_id TEXT NOT NULL,
    active INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    projects TEXT NOT NULL DEFAULT '{}' CHECK(json_type(projects)='object'),
    cursor INTEGER NOT NULL DEFAULT 0,
    last_sync INTEGER
) STRICT;

-- 不缓存待上传正文。发送前重新按来源、权限、期限和项目映射核对。
CREATE TABLE IF NOT EXISTS sync_exports(
    knowledge_id INTEGER PRIMARY KEY,
    key TEXT NOT NULL UNIQUE,
    version INTEGER NOT NULL DEFAULT 1,
    ack INTEGER NOT NULL DEFAULT 0,
    share TEXT CHECK(share IN ('project','global')),
    project TEXT
) STRICT;
CREATE INDEX IF NOT EXISTS pending_exports ON sync_exports(knowledge_id) WHERE ack<version;
CREATE TRIGGER IF NOT EXISTS withdraw_shared_knowledge AFTER DELETE ON supervisor_knowledge BEGIN
    UPDATE sync_exports SET share=NULL, project=NULL,version=version+1
      WHERE knowledge_id=OLD.id AND share IS NOT NULL;
END;

-- 跨设备条目没有本地任务外键。只读投影独立编号，避免伪造来源、相互转发。
CREATE TABLE IF NOT EXISTS sync_received(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    device_id TEXT NOT NULL,
    key TEXT NOT NULL,
    version INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    body TEXT CHECK(body IS NULL OR json_type(body)='object'),
    UNIQUE(device_id,key)
) STRICT;
INSERT INTO sqlite_sequence(name,seq) SELECT 'sync_received',4000000000
 WHERE NOT EXISTS(SELECT 1 FROM sqlite_sequence WHERE name='sync_received');
CREATE TABLE IF NOT EXISTS sync_terms(
    knowledge_id INTEGER NOT NULL REFERENCES sync_received(id) ON DELETE CASCADE,
    term TEXT NOT NULL,
    PRIMARY KEY(term, knowledge_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS sync_terms_id ON sync_terms(knowledge_id);


-- 本地提议编号使用负号命名空间。只投影已发布且来源仍有效的摘要。
CREATE TRIGGER IF NOT EXISTS withdraw_shared_proposal AFTER DELETE ON supervisor_proposals BEGIN
    UPDATE sync_exports SET share=NULL, project=NULL,version=version+1
      WHERE knowledge_id=-OLD.id AND share IS NOT NULL;
END;
CREATE VIEW IF NOT EXISTS sync_visible AS
    SELECT k.id,k.source_run,k.kind,k.topic,k.content,k.tags,k.expires_at
      FROM supervisor_visible_knowledge k WHERE k.task_id IS NULL
    UNION ALL
    SELECT -p.id,p.source_run,p.kind,p.topic,p.content,'[]',NULL
      FROM supervisor_proposals p JOIN supervisor_knowledge_runs r ON r.id=p.source_run
      WHERE r.scope=p.scope AND NOT r.corrected AND r.status IN ('succeeded','failed');

-- 字段白名单由发送和查看共用。配对标识、会话、运行 ID、原始工作目录都不进入 body。
CREATE VIEW IF NOT EXISTS sync_payloads AS
    SELECT x.key,x.version,x.ack,x.knowledge_id,
      CASE WHEN x.share IS NULL OR k.id IS NULL THEN NULL
       WHEN k.id<0 THEN json_object('scope',x.share,'project',x.project,'record_type','proposal',
           'kind',k.kind,'topic',k.topic,'content',k.content,'tags',json_array(),'expires_at',NULL)
       ELSE json_object('scope',x.share,'project',x.project,
           'kind',k.kind,'topic',k.topic,'content',k.content,'tags',json(k.tags),'expires_at',k.expires_at)
      END AS body
      FROM sync_exports x LEFT JOIN sync_visible k ON k.id=x.knowledge_id;
