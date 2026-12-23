//! Signing in: single-use codes and access tokens. Only hashes are stored, so a stolen database does not give access.
use crate::api::{Refusal, refuse};
use crate::board::{Board, Who, clip};
use crate::types::{Role, now_ms};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const DAY: i64 = 24 * 60 * 60 * 1000;

fn random() -> Result<String> {
    let mut b = [0u8; 24];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
    Ok(hex::encode(b))
}

fn hash(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

pub fn ensure_local(board: &Board, who: &Who) -> Result<()> {
    board.tx(|tx| {
        tx.execute("INSERT INTO members VALUES(?1, ?2, 'owner', ?3, NULL) ON CONFLICT(id) DO UPDATE SET name=excluded.name", params![who.member, who.name, now_ms()])?;
        Ok(())
    })
}

/// A single-use code. `member` signs an existing person in on another device; otherwise it invites someone new.
pub fn new_code(board: &Board, role: Role, member: Option<&str>) -> Result<String> {
    let code = random()?;
    let life = if member.is_some() { 15 * 60 * 1000 } else { 7 * DAY };
    board.tx(|tx| {
        tx.execute("DELETE FROM codes WHERE expires_at<?1", [now_ms()])?;
        tx.execute("INSERT INTO codes VALUES(?1, ?2, ?3, ?4)", params![hash(&code), role.as_str(), member, now_ms() + life])?;
        Ok(())
    })?;
    Ok(code)
}

/// Turns a code into an access token.
pub fn redeem(board: &Board, code: &str, name: &str, device: &str) -> Result<Value> {
    let token = random()?;
    let name = clip(name.trim(), 80);
    let now = now_ms();
    board.tx(|tx| {
        let found = tx.query_row("SELECT role, member FROM codes WHERE hash=?1 AND expires_at>?2", params![hash(code), now], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))).optional()?;
        let Some((role, member)) = found else { return refuse("This link has expired or was already used. Ask for a new one.") };
        let member = match member {
            Some(m) => m,
            None if name.is_empty() => return refuse("Please enter your name."),
            None => {
                let id = random()?;
                tx.execute("INSERT INTO members VALUES(?1, ?2, ?3, ?4, NULL)", params![id, name, role, now])?;
                id
            }
        };
        tx.execute("DELETE FROM codes WHERE hash=?1", [hash(code)])?;
        tx.execute("INSERT INTO tokens VALUES(?1, ?2, ?3, ?4, ?4)", params![hash(&token), member, clip(device, 80), now])?;
        let (name, role) = tx.query_row("SELECT name, role FROM members WHERE id=?1 AND removed_at IS NULL", [&member], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional()?.ok_or_else(|| Refusal("This person was removed.".into()))?;
        Ok(json!({"token": token, "name": name, "role": role}))
    })
}

/// Tokens that are not used for 90 days stop working.
pub fn sign_in(board: &Board, token: &str) -> Result<Option<Who>> {
    let now = now_ms();
    board.tx(|tx| {
        let who = tx
            .query_row("SELECT m.id, m.name, m.role FROM tokens t JOIN members m ON m.id=t.member WHERE t.hash=?1 AND m.removed_at IS NULL AND t.used_at>?2", params![hash(token), now - 90 * DAY], |r| {
                Ok(Who { member: r.get(0)?, name: r.get(1)?, role: Role::parse(&r.get::<_, String>(2)?).unwrap_or_default() })
            })
            .optional()?;
        if who.is_some() {
            tx.execute("UPDATE tokens SET used_at=?2 WHERE hash=?1 AND used_at<?2-3600000", params![hash(token), now])?;
        }
        Ok(who)
    })
}

pub fn sign_out(board: &Board, token: &str) -> Result<()> {
    board.tx(|tx| Ok(tx.execute("DELETE FROM tokens WHERE hash=?1", [hash(token)]).map(drop)?))
}
