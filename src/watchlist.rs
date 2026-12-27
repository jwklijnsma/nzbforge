//! Searches a user follows: a list on the web page and one feed with everything that matches.

use laravel::db::{self, col, values};

use crate::releases::{self, Release, Search};
use crate::scanner::stored;

/// Most searches one user can follow: each is a part of the feed's query.
pub const MAX: u64 = 100;
/// Characters of a search that are kept.
pub const MAX_LENGTH: usize = 200;

#[derive(db::FromRow)]
pub struct Watch {
    pub id: i64,
    pub q: String,
    pub cat: Option<i64>,
}

impl Watch {
    pub fn search(&self) -> Search {
        Search {
            q: Some(self.q.clone()),
            cat: self.cat.map(|cat| cat.to_string()),
            ..Search::default()
        }
    }
}

pub async fn of(user_id: i64) -> laravel::Result<Vec<Watch>> {
    db::table("watches")
        .select(["id", "q", "cat"])
        .filter(col("user_id").eq(user_id))
        .order_by(col("q").asc())
        .order_by(col("id").asc())
        .get()
        .await
}

/// False when the user follows this search already.
pub async fn add(user_id: i64, q: &str, cat: Option<i64>) -> laravel::Result<bool> {
    let known = of(user_id)
        .await?
        .iter()
        .any(|w| w.cat == cat && w.q.to_lowercase() == q.to_lowercase());
    if known {
        return Ok(false);
    }
    let now = stored(laravel::time::Timestamp::now().as_second());
    db::table("watches")
        .insert(values! { user_id: user_id, q: q, cat: cat, added: now })
        .await?;
    Ok(true)
}

/// False when the user has no such search.
pub async fn remove(user_id: i64, id: i64) -> laravel::Result<bool> {
    let gone = db::table("watches")
        .filter(col("id").eq(id))
        .filter(col("user_id").eq(user_id))
        .delete()
        .await?;
    Ok(gone > 0)
}

/// Newest first: releases that match any of the user's searches, and how many there are.
pub async fn feed(user_id: i64, limit: u64, offset: u64) -> laravel::Result<(Vec<Release>, u64)> {
    let mut any = Vec::new();
    for watch in of(user_id).await? {
        any.push(releases::query(&watch.search()).await?.select(["id"]));
    }
    if any.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let matches = db::any(any.into_iter().map(|query| col("id").is_in(query)));
    releases::page(db::table("releases").filter(matches), limit, offset).await
}
