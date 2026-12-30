//! 每次事务内重新认证。设备标识和所属库只能取自服务端授权记录。
use crate::protocol::Request;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use uuid::Uuid;

#[derive(Debug)]
pub enum Error {
    Unauthorized,
    Invalid,
    Conflict,
    Unavailable,
}

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Unavailable
    }
}

type Result<T> = std::result::Result<T, Error>;

pub fn open(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(3))?;
    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON;")?;
    Ok(conn)
}

pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch(include_str!("schema.sql"))?;
    Ok(())
}

fn random_secret() -> Result<String> {
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| Error::Unavailable)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn hash(raw: &str) -> digest::Digest {
    digest::digest(&digest::SHA256, raw.as_bytes())
}

pub fn pair_code(db: &Connection, vault: &str, label: &str) -> Result<String> {
    let code = random_secret()?;
    db.execute("DELETE FROM pairing WHERE expires_at<=unixepoch()", [])?;
    db.execute(
        "INSERT INTO pairing VALUES(?1,?2,?3,unixepoch()+600)",
        params![hash(&code).as_ref(), vault, label],
    )?;
    Ok(code)
}

pub fn devices(db: &Connection, vault: &str) -> Result<Value> {
    let mut stmt = db.prepare(
        "SELECT id,label,digest IS NULL FROM devices WHERE vault=?1 ORDER BY added_at,id",
    )?;
    let rows = stmt
        .query_map([vault], |row| {
            Ok(json!({
                "device_id":row.get::<_,String>(0)?,
                "label":row.get::<_,String>(1)?,
                "revoked":row.get::<_,bool>(2)?
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Value::Array(rows))
}

pub fn revoke(db: &Connection, id: &str) -> Result<()> {
    if db.execute("UPDATE devices SET digest=NULL WHERE id=?1", [id])? == 0 {
        return Err(Error::Invalid);
    }
    Ok(())
}

pub fn purge(db: &mut Connection, vault: &str) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("DELETE FROM pairing WHERE vault=?1", [vault])?;
    tx.execute("DELETE FROM devices WHERE vault=?1", [vault])?;
    tx.commit()?;
    Ok(())
}

pub fn pair(db: &mut Connection, code: &str) -> Result<Value> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (vault, label): (String, String) = tx
        .query_row(
            "DELETE FROM pairing WHERE digest=?1 AND expires_at>unixepoch() RETURNING vault,label",
            [hash(code).as_ref()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(Error::Unauthorized)?;
    let device = Uuid::new_v4().to_string();
    let token = random_secret()?;
    tx.execute(
        "INSERT INTO devices(id,vault,label,digest) VALUES(?1,?2,?3,?4)",
        params![device, vault, label, hash(&token).as_ref()],
    )?;
    tx.commit()?;
    Ok(json!({"device_id":device,"vault_id":vault,"token":token}))
}

pub fn sync(db: &mut Connection, token: &str, request: Request) -> Result<Value> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (device, vault): (String, String) = tx
        .query_row(
            "SELECT id,vault FROM devices WHERE digest=?1",
            [hash(token).as_ref()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(Error::Unauthorized)?;
    if !request.valid(token) {
        return Err(Error::Invalid);
    }
    let now: i64 = tx.query_row("SELECT unixepoch()", [], |r| r.get(0))?;
    let mut seq: i64 = tx.query_row(
        "SELECT coalesce(max(seq),0) FROM records WHERE vault=?1",
        [&vault],
        |r| r.get(0),
    )?;
    if request.cursor > seq {
        return Err(Error::Conflict);
    }
    tx.execute(
        "UPDATE records SET body=NULL,expires_at=NULL WHERE vault=?1 AND expires_at<=?2",
        params![vault, now],
    )?;
    for change in request.changes {
        let key = change.key.to_string();
        let body = change
            .body
            .filter(|entry| entry.expires_at.is_none_or(|t| t > now));
        let expires = body.as_ref().and_then(|k| k.expires_at);
        let text = body
            .map(|k| serde_json::to_string(&k))
            .transpose()
            .map_err(|_| Error::Invalid)?;
        let previous: Option<(i64, Option<String>)> = tx
            .query_row(
                "SELECT version,body FROM records WHERE device=?1 AND key=?2",
                params![device, key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((version, old)) = previous {
            if change.version == version && text != old {
                return Err(Error::Conflict);
            }
            if change.version <= version {
                continue;
            }
        }
        seq = seq.checked_add(1).ok_or(Error::Unavailable)?;
        tx.execute("INSERT INTO records(vault,device,key,version,seq,body,expires_at) VALUES(?1,?2,?3,?4,?5,?6,?7)
            ON CONFLICT(device,key) DO UPDATE SET version=excluded.version,seq=excluded.seq,body=excluded.body,expires_at=excluded.expires_at",
            params![vault,device,key,change.version,seq,text,expires])?;
    }
    let mut cursor = request.cursor;
    let mut events = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT seq,device,key,version,body FROM records
            WHERE vault=?1 AND seq>?2 ORDER BY seq LIMIT 64",
        )?;
        let mut rows = stmt.query(params![vault, cursor])?;
        while let Some(r) = rows.next()? {
            cursor = r.get(0)?;
            let body: Option<String> = r.get(4)?;
            let body: Option<Value> = body
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(|_| Error::Unavailable)?;
            events.push(json!({"seq":cursor,"device_id":r.get::<_,String>(1)?,
                               "key":r.get::<_,String>(2)?,"version":r.get::<_,i64>(3)?,"body":body}));
        }
    }
    tx.commit()?;
    Ok(json!({"events":events,"cursor":cursor,"more":cursor<seq}))
}
