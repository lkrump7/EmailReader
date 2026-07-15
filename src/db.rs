use anyhow::{Context, Result};
use chrono::Utc;
use sqlx::{FromRow, SqlitePool, sqlite::SqliteConnectOptions};
use std::{path::Path, str::FromStr};

pub async fn connect(database_url: &str) -> Result<SqlitePool> {
    if let Some(path) = database_url.strip_prefix("sqlite:")
        && path != ":memory:"
        && let Some(parent) = Path::new(path).parent()
    {
        tokio::fs::create_dir_all(parent).await?;
    }

    let options = SqliteConnectOptions::from_str(database_url)
        .context("invalid DATABASE_URL")?
        .create_if_missing(true);
    SqlitePool::connect_with(options)
        .await
        .context("connect sqlite")
}

pub async fn migrate(pool: &SqlitePool) -> Result<()> {
    for statement in SCHEMA.split(";").map(str::trim).filter(|s| !s.is_empty()) {
        sqlx::query(statement).execute(pool).await?;
    }
    Ok(())
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS accounts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    email TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS sources (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    label_id TEXT NOT NULL UNIQUE,
    label_name TEXT NOT NULL,
    query TEXT NOT NULL DEFAULT '',
    enabled INTEGER NOT NULL DEFAULT 1,
    extract_links INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    last_synced_at TEXT
);

CREATE TABLE IF NOT EXISTS items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id INTEGER NOT NULL,
    gmail_message_id TEXT NOT NULL UNIQUE,
    thread_id TEXT NOT NULL,
    title TEXT NOT NULL,
    sender TEXT NOT NULL,
    sent_at TEXT,
    snippet TEXT NOT NULL DEFAULT '',
    content_html TEXT NOT NULL DEFAULT '',
    content_text TEXT NOT NULL DEFAULT '',
    extracted_url TEXT,
    extracted_title TEXT,
    extracted_html TEXT,
    read INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    FOREIGN KEY(source_id) REFERENCES sources(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS item_links (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item_id INTEGER NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE(item_id, url),
    FOREIGN KEY(item_id) REFERENCES items(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS sync_state (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id INTEGER NOT NULL UNIQUE,
    last_synced_at TEXT,
    last_error TEXT,
    FOREIGN KEY(source_id) REFERENCES sources(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS extraction_jobs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item_id INTEGER NOT NULL,
    status TEXT NOT NULL,
    error TEXT,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    FOREIGN KEY(item_id) REFERENCES items(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_items_source_created ON items(source_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_items_read ON items(read);
"#;

#[derive(Debug, Clone, FromRow)]
pub struct Source {
    pub id: i64,
    pub label_id: String,
    pub label_name: String,
    pub query: String,
    pub enabled: i64,
    pub extract_links: i64,
    pub last_synced_at: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
#[allow(dead_code)]
pub struct Item {
    pub id: i64,
    pub source_id: i64,
    pub gmail_message_id: String,
    pub thread_id: String,
    pub title: String,
    pub sender: String,
    pub sent_at: Option<String>,
    pub snippet: String,
    pub content_html: String,
    pub content_text: String,
    pub extracted_url: Option<String>,
    pub extracted_title: Option<String>,
    pub extracted_html: Option<String>,
    pub read: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, FromRow)]
#[allow(dead_code)]
pub struct ItemLink {
    pub id: i64,
    pub item_id: i64,
    pub url: String,
    pub title: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{ParsedLink, ParsedMessage};

    #[tokio::test]
    async fn store_item_dedupes_by_gmail_message_id() {
        let pool = connect("sqlite::memory:").await.unwrap();
        migrate(&pool).await.unwrap();
        upsert_source(&pool, "Label_1", "News", true).await.unwrap();
        let source = sources(&pool).await.unwrap().remove(0);
        let parsed = ParsedMessage {
            gmail_message_id: "gmail-1".to_string(),
            thread_id: "thread-1".to_string(),
            title: "Morning brief".to_string(),
            sender: "News <news@example.com>".to_string(),
            sent_at: None,
            snippet: "A concise update".to_string(),
            content_html: "<p>Hello</p>".to_string(),
            content_text: "Hello".to_string(),
            links: vec![ParsedLink {
                url: "https://example.com/story".to_string(),
                title: "Story".to_string(),
            }],
        };

        assert!(store_item(&pool, source.id, &parsed).await.unwrap());
        assert!(!store_item(&pool, source.id, &parsed).await.unwrap());
        assert_eq!(items(&pool, None, None).await.unwrap().len(), 1);
        assert_eq!(item_links(&pool, 1).await.unwrap().len(), 1);
    }
}

pub async fn sources(pool: &SqlitePool) -> Result<Vec<Source>> {
    sqlx::query_as::<_, Source>(
        "SELECT id, label_id, label_name, query, enabled, extract_links, last_synced_at
         FROM sources ORDER BY label_name",
    )
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

pub async fn enabled_sources(pool: &SqlitePool) -> Result<Vec<Source>> {
    sqlx::query_as::<_, Source>(
        "SELECT id, label_id, label_name, query, enabled, extract_links, last_synced_at
         FROM sources WHERE enabled = 1 ORDER BY label_name",
    )
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

pub async fn items(
    pool: &SqlitePool,
    source_id: Option<i64>,
    search: Option<&str>,
) -> Result<Vec<Item>> {
    let pattern = search
        .map(|s| format!("%{}%", s.trim()))
        .unwrap_or_default();
    match (source_id, search.filter(|s| !s.trim().is_empty())) {
        (Some(source_id), Some(_)) => sqlx::query_as::<_, Item>(
            "SELECT id, source_id, gmail_message_id, thread_id, title, sender, sent_at, snippet,
                    content_html, content_text, extracted_url, extracted_title, extracted_html, read, created_at
             FROM items
             WHERE source_id = ? AND (title LIKE ? OR sender LIKE ? OR content_text LIKE ?)
             ORDER BY COALESCE(sent_at, created_at) DESC LIMIT 200",
        )
        .bind(source_id)
        .bind(&pattern)
        .bind(&pattern)
        .bind(&pattern)
        .fetch_all(pool)
        .await
        .map_err(Into::into),
        (Some(source_id), None) => sqlx::query_as::<_, Item>(
            "SELECT id, source_id, gmail_message_id, thread_id, title, sender, sent_at, snippet,
                    content_html, content_text, extracted_url, extracted_title, extracted_html, read, created_at
             FROM items WHERE source_id = ?
             ORDER BY COALESCE(sent_at, created_at) DESC LIMIT 200",
        )
        .bind(source_id)
        .fetch_all(pool)
        .await
        .map_err(Into::into),
        (None, Some(_)) => sqlx::query_as::<_, Item>(
            "SELECT id, source_id, gmail_message_id, thread_id, title, sender, sent_at, snippet,
                    content_html, content_text, extracted_url, extracted_title, extracted_html, read, created_at
             FROM items
             WHERE title LIKE ? OR sender LIKE ? OR content_text LIKE ?
             ORDER BY COALESCE(sent_at, created_at) DESC LIMIT 200",
        )
        .bind(&pattern)
        .bind(&pattern)
        .bind(&pattern)
        .fetch_all(pool)
        .await
        .map_err(Into::into),
        (None, None) => sqlx::query_as::<_, Item>(
            "SELECT id, source_id, gmail_message_id, thread_id, title, sender, sent_at, snippet,
                    content_html, content_text, extracted_url, extracted_title, extracted_html, read, created_at
             FROM items ORDER BY COALESCE(sent_at, created_at) DESC LIMIT 200",
        )
        .fetch_all(pool)
        .await
        .map_err(Into::into),
    }
}

pub async fn item(pool: &SqlitePool, id: i64) -> Result<Item> {
    sqlx::query_as::<_, Item>(
        "SELECT id, source_id, gmail_message_id, thread_id, title, sender, sent_at, snippet,
                content_html, content_text, extracted_url, extracted_title, extracted_html, read, created_at
         FROM items WHERE id = ?",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

pub async fn item_by_gmail_id(pool: &SqlitePool, gmail_message_id: &str) -> Result<Item> {
    sqlx::query_as::<_, Item>(
        "SELECT id, source_id, gmail_message_id, thread_id, title, sender, sent_at, snippet,
                content_html, content_text, extracted_url, extracted_title, extracted_html, read, created_at
         FROM items WHERE gmail_message_id = ?",
    )
    .bind(gmail_message_id)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

pub async fn item_links(pool: &SqlitePool, item_id: i64) -> Result<Vec<ItemLink>> {
    sqlx::query_as::<_, ItemLink>(
        "SELECT id, item_id, url, title FROM item_links WHERE item_id = ? ORDER BY id LIMIT 20",
    )
    .bind(item_id)
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

pub async fn mark_read(pool: &SqlitePool, id: i64, read: bool) -> Result<()> {
    sqlx::query("UPDATE items SET read = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?")
        .bind(read as i64)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn upsert_source(
    pool: &SqlitePool,
    label_id: &str,
    label_name: &str,
    enabled: bool,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO sources (label_id, label_name, enabled)
         VALUES (?, ?, ?)
         ON CONFLICT(label_id) DO UPDATE SET
            label_name = excluded.label_name,
            enabled = excluded.enabled,
            updated_at = CURRENT_TIMESTAMP",
    )
    .bind(label_id)
    .bind(label_name)
    .bind(enabled as i64)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn update_source_options(
    pool: &SqlitePool,
    id: i64,
    query: &str,
    extract_links: bool,
) -> Result<()> {
    sqlx::query(
        "UPDATE sources SET query = ?, extract_links = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
    )
    .bind(query.trim())
    .bind(extract_links as i64)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn disable_all_sources(pool: &SqlitePool) -> Result<()> {
    sqlx::query("UPDATE sources SET enabled = 0, updated_at = CURRENT_TIMESTAMP")
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn store_item(
    pool: &SqlitePool,
    source_id: i64,
    parsed: &crate::content::ParsedMessage,
) -> Result<bool> {
    let result = sqlx::query(
        "INSERT OR IGNORE INTO items
         (source_id, gmail_message_id, thread_id, title, sender, sent_at, snippet, content_html, content_text)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(source_id)
    .bind(&parsed.gmail_message_id)
    .bind(&parsed.thread_id)
    .bind(&parsed.title)
    .bind(&parsed.sender)
    .bind(parsed.sent_at.map(|dt| dt.to_rfc3339()))
    .bind(&parsed.snippet)
    .bind(&parsed.content_html)
    .bind(&parsed.content_text)
    .execute(pool)
    .await?;

    if result.rows_affected() > 0 {
        let id: (i64,) = sqlx::query_as("SELECT id FROM items WHERE gmail_message_id = ?")
            .bind(&parsed.gmail_message_id)
            .fetch_one(pool)
            .await?;
        for link in &parsed.links {
            sqlx::query("INSERT OR IGNORE INTO item_links (item_id, url, title) VALUES (?, ?, ?)")
                .bind(id.0)
                .bind(&link.url)
                .bind(&link.title)
                .execute(pool)
                .await?;
        }
        Ok(true)
    } else {
        Ok(false)
    }
}

pub async fn update_sync_success(pool: &SqlitePool, source_id: i64) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO sync_state (source_id, last_synced_at, last_error)
         VALUES (?, ?, NULL)
         ON CONFLICT(source_id) DO UPDATE SET last_synced_at = excluded.last_synced_at, last_error = NULL",
    )
    .bind(source_id)
    .bind(&now)
    .execute(pool)
    .await?;
    sqlx::query("UPDATE sources SET last_synced_at = ? WHERE id = ?")
        .bind(now)
        .bind(source_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn update_sync_error(pool: &SqlitePool, source_id: i64, error: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO sync_state (source_id, last_error)
         VALUES (?, ?)
         ON CONFLICT(source_id) DO UPDATE SET last_error = excluded.last_error",
    )
    .bind(source_id)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn store_extracted_article(
    pool: &SqlitePool,
    item_id: i64,
    url: &str,
    title: &str,
    html: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE items SET extracted_url = ?, extracted_title = ?, extracted_html = ?, updated_at = CURRENT_TIMESTAMP
         WHERE id = ?",
    )
    .bind(url)
    .bind(title)
    .bind(html)
    .bind(item_id)
    .execute(pool)
    .await?;
    sqlx::query("INSERT INTO extraction_jobs (item_id, status) VALUES (?, 'complete')")
        .bind(item_id)
        .execute(pool)
        .await?;
    Ok(())
}
