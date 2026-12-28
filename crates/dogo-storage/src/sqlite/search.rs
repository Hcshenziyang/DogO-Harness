//! 只把可搜的正文片段投影为小写文本。每段一行，避免跨段拼接制造虚假命中。
//! 回填和触发器共用一个视图，分支复制、停止片段替换和级联删除均在原事务中同步。
use rusqlite::{Connection, Result};

pub(super) fn install(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE message_search(
            conversation_id INTEGER NOT NULL,
            message_id INTEGER NOT NULL,
            part INTEGER NOT NULL,
            body TEXT NOT NULL,
            PRIMARY KEY(conversation_id,message_id,part)
        ) WITHOUT ROWID;
        CREATE VIEW visible_message_parts AS
            SELECT m.conversation_id, m.id message_id, coalesce(p.key,0) part,
                lower(CASE
                    WHEN p.key IS NULL AND p.type='text' THEN p.value
                    WHEN typeof(p.key)='integer' AND p.type='object' THEN
                        CASE WHEN json_extract(p.value,'$.type') IN ('output_text','refusal')
                             THEN coalesce(json_extract(p.value,'$.text'),json_extract(p.value,'$.refusal')) END
                END) body
            FROM messages m, json_each(CASE WHEN json_valid(m.payload) THEN m.payload END,'$.content') p
            WHERE CASE WHEN json_valid(m.payload) THEN
                json_extract(m.payload,'$.role') IN ('user','assistant')
                AND coalesce(json_extract(m.payload,'$.type'),'message')='message'
            END AND body IS NOT NULL;
        INSERT INTO message_search SELECT * FROM visible_message_parts;
        CREATE TRIGGER search_insert AFTER INSERT ON messages BEGIN
            INSERT INTO message_search SELECT * FROM visible_message_parts WHERE message_id=NEW.id;
        END;
        CREATE TRIGGER search_remove AFTER DELETE ON messages BEGIN
            DELETE FROM message_search WHERE conversation_id=OLD.conversation_id AND message_id=OLD.id;
        END;
        CREATE TRIGGER search_change AFTER UPDATE OF payload,conversation_id,id ON messages BEGIN
            DELETE FROM message_search WHERE conversation_id=OLD.conversation_id AND message_id=OLD.id;
            INSERT INTO message_search SELECT * FROM visible_message_parts WHERE message_id=NEW.id;
        END;
        CREATE INDEX conversations_sidebar ON conversations(archived,pinned DESC,updated_at DESC,id DESC)
            WHERE parent_conversation_id IS NULL;
        CREATE INDEX messages_questions ON messages(conversation_id,position DESC)
            WHERE json_valid(payload) AND json_extract(payload,'$.role')='user' AND json_extract(payload,'$.dogo_steer') IS NULL;
        CREATE INDEX messages_stopped ON messages(stopped_run) WHERE stopped_run IS NOT NULL;"
    )
}
