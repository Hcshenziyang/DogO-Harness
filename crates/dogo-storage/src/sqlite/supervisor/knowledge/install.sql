-- 经验库只存经过处理的文字和关系。不同版本的效果只由实际调度事件统计。
CREATE TABLE IF NOT EXISTS supervisor_knowledge(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    version INTEGER NOT NULL CHECK(version>0),
    scope TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(length(kind) BETWEEN 1 AND 64 AND lower(trim(kind)) NOT IN ('new_tool','builtin_tool','harness_core')),
    topic TEXT NOT NULL, content TEXT NOT NULL,
    tags TEXT NOT NULL CHECK(json_type(tags)='array'),
    related TEXT NOT NULL CHECK(json_type(related)='array'),
    source_run INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    task_id INTEGER REFERENCES runs(id) ON DELETE CASCADE,
    expires_at INTEGER
) STRICT;
CREATE INDEX IF NOT EXISTS knowledge_recent ON supervisor_knowledge(scope,source_run DESC,id DESC);
CREATE INDEX IF NOT EXISTS knowledge_expiry ON supervisor_knowledge(expires_at) WHERE expires_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS supervisor_knowledge_terms(
    knowledge_id INTEGER NOT NULL REFERENCES supervisor_knowledge(id) ON DELETE CASCADE,
    term TEXT NOT NULL,
    weight INTEGER NOT NULL CHECK(weight IN (1,3)),
    PRIMARY KEY(knowledge_id,term)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS knowledge_term ON supervisor_knowledge_terms(term,knowledge_id);
CREATE TABLE IF NOT EXISTS supervisor_knowledge_history(
    knowledge_id INTEGER NOT NULL, version INTEGER NOT NULL, op TEXT NOT NULL, kind TEXT NOT NULL,
    source_run INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    topic TEXT, content TEXT, tags TEXT, related TEXT, task_id INTEGER, expires_at INTEGER,
    origin TEXT NOT NULL DEFAULT 'reflection',
    PRIMARY KEY(knowledge_id,version)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS knowledge_history_run ON supervisor_knowledge_history(source_run);
CREATE INDEX IF NOT EXISTS knowledge_history_expiry ON supervisor_knowledge_history(expires_at) WHERE expires_at IS NOT NULL AND content IS NOT NULL;

-- 在交付同一事务提交，取消、改口或版本冲突时整批撤销，不覆盖其他任务已生效的决定。
CREATE TABLE IF NOT EXISTS supervisor_knowledge_pending(
    run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL, revision INTEGER NOT NULL, scope TEXT NOT NULL,
    created_at INTEGER NOT NULL, expires_at INTEGER,
    changes TEXT NOT NULL CHECK(json_valid(changes)),
    ids TEXT NOT NULL CHECK(json_valid(ids)), dependencies TEXT NOT NULL CHECK(json_valid(dependencies)),
    PRIMARY KEY(run_id,ordinal)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS pending_expiry ON supervisor_knowledge_pending(expires_at) WHERE expires_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS supervisor_knowledge_publication(
    run_id INTEGER PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
    status TEXT NOT NULL CHECK(status IN ('pending','published','discarded'))
) STRICT;
CREATE TRIGGER IF NOT EXISTS knowledge_pending_revoked AFTER UPDATE OF status,detached ON runs
WHEN NEW.detached OR NEW.status IN ('failed','cancelled','interrupted') BEGIN
    DELETE FROM supervisor_knowledge_pending WHERE run_id=NEW.id;
    UPDATE supervisor_knowledge_publication SET status='discarded' WHERE run_id=NEW.id AND status='pending';
END;
CREATE TRIGGER IF NOT EXISTS knowledge_pending_steered AFTER INSERT ON run_steering BEGIN
    DELETE FROM supervisor_knowledge_pending WHERE run_id=NEW.run_id;
    UPDATE supervisor_knowledge_publication SET status='discarded' WHERE run_id=NEW.run_id AND status='pending';
END;
CREATE TRIGGER IF NOT EXISTS knowledge_pending_access AFTER UPDATE OF preferences,deleted ON agents
WHEN NEW.deleted OR coalesce(json_extract(NEW.preferences,'$.history_mode'),'same')<>'same' BEGIN
    UPDATE supervisor_knowledge_publication SET status='discarded' WHERE status='pending'
        AND run_id IN (SELECT id FROM runs WHERE agent_id=NEW.id);
    DELETE FROM supervisor_knowledge_pending WHERE run_id IN (SELECT id FROM runs WHERE agent_id=NEW.id);
END;

-- 修订、合并都继承全部来源。任意来源的可见性变化即对整条经验生效。
CREATE TABLE IF NOT EXISTS supervisor_knowledge_sources(
    knowledge_id INTEGER NOT NULL REFERENCES supervisor_knowledge(id) ON DELETE CASCADE,
    source_run INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    PRIMARY KEY(knowledge_id,source_run)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS knowledge_sources_run ON supervisor_knowledge_sources(source_run);

-- 独立收件箱，不设执行状态、工作计划、工具参数或可调用的动作。
CREATE TABLE IF NOT EXISTS supervisor_proposals(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL CHECK(kind IN ('new_tool','builtin_tool','harness_core')),
    topic TEXT NOT NULL, content TEXT NOT NULL,
    source_run INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    scope TEXT NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS proposals_run ON supervisor_proposals(source_run);
CREATE INDEX IF NOT EXISTS knowledge_applied ON supervisor_events(run_id)
    WHERE json_array_length(event,'$.applied_knowledge')>0;

CREATE VIEW IF NOT EXISTS supervisor_knowledge_runs AS
SELECT r.id, r.status, t.task_id,
       json_array(t.scope, c.project_id, r.workspace_id, r.agent_id, json_extract(s.state,'$.policy.version')) AS scope,
       json_extract(t.receipt,'$.verification.status') IS 'passed' AS verified,
       EXISTS(SELECT 1 FROM task_rounds f JOIN run_requests q ON q.run_id=f.run_id
              JOIN runs n ON n.id=f.run_id
              WHERE f.task_id=t.task_id AND f.ordinal=t.ordinal+1 AND NOT n.detached
              AND json_extract(q.payload,'$.correction')=1) AS corrected
FROM runs r JOIN task_rounds t ON t.run_id=r.id
JOIN conversations c ON c.id=r.conversation_id
JOIN agents a ON a.id=r.agent_id
JOIN supervisor_states s ON s.run_id=r.id
WHERE NOT r.detached AND NOT a.deleted AND length(t.scope)>0
  AND coalesce(json_extract(a.preferences,'$.history_mode'),'same')='same'
  AND json_extract(s.state,'$.policy.enabled')=1 AND json_extract(s.state,'$.policy.reflection')=1
  AND length(json_extract(s.state,'$.policy.version'))>0
  AND NOT EXISTS(SELECT 1 FROM run_steps x WHERE x.run_id=r.id
                 AND (x.status='unknown' OR x.name='supervisor_experiment'));

CREATE VIEW IF NOT EXISTS supervisor_visible_knowledge AS
SELECT k.* FROM supervisor_knowledge k
WHERE (k.expires_at IS NULL OR k.expires_at>unixepoch())
AND EXISTS(SELECT 1 FROM supervisor_knowledge_sources s
             WHERE s.knowledge_id=k.id AND s.source_run=k.source_run)
AND NOT EXISTS(
    SELECT 1 FROM supervisor_knowledge_sources s
    LEFT JOIN supervisor_knowledge_runs r ON r.id=s.source_run
    WHERE s.knowledge_id=k.id AND
       (r.scope IS NOT k.scope OR r.corrected OR
        (r.status NOT IN ('succeeded','failed') AND NOT
         (r.status='running' AND EXISTS (SELECT 1 FROM supervisor_knowledge_pending p WHERE p.run_id=r.id))))
);

-- 遗忘只保留操作、版本和来源编号，连旧版本的正文一并清除。
CREATE TRIGGER IF NOT EXISTS knowledge_erased AFTER DELETE ON supervisor_knowledge BEGIN
    UPDATE supervisor_knowledge_history SET topic=NULL, content=NULL, tags=NULL, related=NULL, kind=''
    WHERE knowledge_id=OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS knowledge_run_deleted BEFORE DELETE ON runs BEGIN
    DELETE FROM supervisor_knowledge WHERE id IN
       (SELECT knowledge_id FROM supervisor_knowledge_sources WHERE source_run=OLD.id);
END;
CREATE TRIGGER IF NOT EXISTS knowledge_run_revoked AFTER UPDATE OF status,detached ON runs
WHEN (NEW.detached AND NOT OLD.detached)
     OR (OLD.status IN ('succeeded','failed') AND NEW.status NOT IN ('succeeded','failed')) BEGIN
    DELETE FROM supervisor_knowledge WHERE id IN
       (SELECT knowledge_id FROM supervisor_knowledge_sources WHERE source_run=OLD.id);
    DELETE FROM supervisor_proposals WHERE source_run=OLD.id;
    DELETE FROM supervisor_knowledge_history WHERE source_run=OLD.id;
END;
