-- 记录版本真正落库的时间。预演随保存点回滚，过期和遗忘仍沿用原有历史清理。
CREATE TRIGGER IF NOT EXISTS knowledge_recorded_at
AFTER INSERT ON supervisor_knowledge_history
WHEN NEW.updated_at IS NULL BEGIN
    UPDATE supervisor_knowledge_history SET updated_at=unixepoch()
      WHERE knowledge_id=NEW.knowledge_id AND version=NEW.version;
END;
