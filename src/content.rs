use crate::gmail::{GmailMessage, internal_date};
use ammonia::{Builder, UrlRelative};
use anyhow::{Result, anyhow};
use chrono::{DateTime, Utc};
use once_cell::sync::Lazy;
use reqwest::Client;
use scraper::{Html, Selector};
use std::collections::HashSet;
use url::Url;

static LINK_SELECTOR: Lazy<Selector> = Lazy::new(|| Selector::parse("a[href]").unwrap());
static TITLE_SELECTOR: Lazy<Selector> = Lazy::new(|| Selector::parse("title").unwrap());
static ARTICLE_SELECTOR: Lazy<Selector> =
    Lazy::new(|| Selector::parse("article, main, .post, .entry-content").unwrap());
static BODY_SELECTOR: Lazy<Selector> = Lazy::new(|| Selector::parse("body").unwrap());

#[derive(Debug, Clone)]
pub struct ParsedMessage {
    pub gmail_message_id: String,
    pub thread_id: String,
    pub title: String,
    pub sender: String,
    pub sent_at: Option<DateTime<Utc>>,
    pub snippet: String,
    pub content_html: String,
    pub content_text: String,
    pub links: Vec<ParsedLink>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLink {
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone)]
pub struct ExtractedArticle {
    pub url: String,
    pub title: String,
    pub html: String,
}

pub fn parse_gmail_message(message: GmailMessage) -> Result<ParsedMessage> {
    let payload = message
        .payload
        .ok_or_else(|| anyhow!("message {} had no payload", message.id))?;
    let title = payload
        .header("Subject")
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "Untitled".to_string());
    let sender = payload
        .header("From")
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "Unknown sender".to_string());
    let (raw_html, content_text) = payload.best_body()?;
    let content_html = sanitize_html(&raw_html);
    let links = extract_links(&content_html);

    Ok(ParsedMessage {
        gmail_message_id: message.id,
        thread_id: message.thread_id,
        title,
        sender,
        sent_at: internal_date(message.internal_date.as_deref()),
        snippet: message.snippet.unwrap_or_default(),
        content_html,
        content_text,
        links,
    })
}

pub fn sanitize_html(html: &str) -> String {
    Builder::default()
        .url_relative(UrlRelative::Deny)
        .add_tags(["article", "main", "section", "figure", "figcaption"])
        .add_generic_attributes(["class"])
        .clean(html)
        .to_string()
}

pub fn extract_links(html: &str) -> Vec<ParsedLink> {
    let document = Html::parse_fragment(html);
    let mut seen = HashSet::new();
    let mut links = Vec::new();

    for element in document.select(&LINK_SELECTOR) {
        let Some(href) = element.value().attr("href") else {
            continue;
        };
        if !href.starts_with("http://") && !href.starts_with("https://") {
            continue;
        }
        if !seen.insert(href.to_string()) {
            continue;
        }
        let title = element.text().collect::<Vec<_>>().join(" ");
        links.push(ParsedLink {
            url: href.to_string(),
            title: title.split_whitespace().collect::<Vec<_>>().join(" "),
        });
        if links.len() >= 20 {
            break;
        }
    }

    links
}

pub async fn extract_article(http: &Client, url: &str) -> Result<ExtractedArticle> {
    let parsed = Url::parse(url)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(anyhow!("only HTTP(S) links can be extracted"));
    }

    let html = http
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let document = Html::parse_document(&html);
    let title = document
        .select(&TITLE_SELECTOR)
        .next()
        .map(|node| node.text().collect::<Vec<_>>().join(" "))
        .unwrap_or_else(|| url.to_string());

    let mut body = document
        .select(&ARTICLE_SELECTOR)
        .next()
        .or_else(|| document.select(&BODY_SELECTOR).next())
        .map(|node| node.inner_html())
        .unwrap_or(html);

    body = sanitize_html(&body);
    Ok(ExtractedArticle {
        url: url.to_string(),
        title: title.split_whitespace().collect::<Vec<_>>().join(" "),
        html: body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_removes_script_but_keeps_article() {
        let cleaned = sanitize_html("<article><h1>Hello</h1><script>alert(1)</script></article>");
        assert!(cleaned.contains("<article>"));
        assert!(cleaned.contains("Hello"));
        assert!(!cleaned.contains("script"));
    }

    #[test]
    fn extracts_unique_http_links() {
        let links = extract_links(
            r#"<a href="https://example.com/a">A story</a><a href="/local">No</a><a href="https://example.com/a">Again</a>"#,
        );
        assert_eq!(
            links,
            vec![ParsedLink {
                url: "https://example.com/a".to_string(),
                title: "A story".to_string()
            }]
        );
    }
}
