use crate::config::Config;
use anyhow::{Context, Result, anyhow};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, TimeZone, Utc};
use keyring::Entry;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

const GMAIL_SCOPE: &str = "https://www.googleapis.com/auth/gmail.readonly";
const TOKEN_SERVICE: &str = "email-reader.gmail";
const TOKEN_ACCOUNT: &str = "default";
const CLIENT_ID_ACCOUNT: &str = "google-client-id";
const CLIENT_SECRET_ACCOUNT: &str = "google-client-secret";

#[derive(Clone)]
pub struct GmailClient {
    config: Config,
    http: Client,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GmailLabel {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub label_type: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GmailMessageRef {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GmailMessageList {
    pub messages: Option<Vec<GmailMessageRef>>,
    #[serde(rename = "nextPageToken")]
    pub next_page_token: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GmailMessage {
    pub id: String,
    #[serde(rename = "threadId")]
    pub thread_id: String,
    pub snippet: Option<String>,
    pub payload: Option<GmailPayload>,
    #[serde(rename = "internalDate")]
    pub internal_date: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GmailPayload {
    #[serde(rename = "mimeType")]
    pub mime_type: Option<String>,
    pub headers: Option<Vec<GmailHeader>>,
    pub body: Option<GmailBody>,
    pub parts: Option<Vec<GmailPayload>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GmailHeader {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GmailBody {
    pub data: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct TokenResponse {
    pub access_token: String,
    pub expires_in: Option<i64>,
    pub refresh_token: Option<String>,
    pub scope: Option<String>,
    pub token_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LabelListResponse {
    labels: Vec<GmailLabel>,
}

impl GmailClient {
    pub fn new(config: Config, http: Client) -> Self {
        Self { config, http }
    }

    pub fn auth_url(&self) -> Result<(String, String)> {
        let (client_id, _) = self.credentials()?;
        let state = Uuid::new_v4().to_string();
        let mut url = Url::parse("https://accounts.google.com/o/oauth2/v2/auth")?;
        url.query_pairs_mut()
            .append_pair("client_id", &client_id)
            .append_pair("redirect_uri", &self.config.oauth_redirect_uri())
            .append_pair("response_type", "code")
            .append_pair("scope", GMAIL_SCOPE)
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent")
            .append_pair("state", &state);
        Ok((url.to_string(), state))
    }

    pub async fn exchange_code(&self, code: &str) -> Result<TokenResponse> {
        let (client_id, client_secret) = self.credentials()?;
        let token = self
            .http
            .post("https://oauth2.googleapis.com/token")
            .form(&[
                ("client_id", client_id.as_str()),
                ("client_secret", client_secret.as_str()),
                ("code", code),
                ("grant_type", "authorization_code"),
                ("redirect_uri", self.config.oauth_redirect_uri().as_str()),
            ])
            .send()
            .await?
            .error_for_status()?
            .json::<TokenResponse>()
            .await?;

        if let Some(refresh_token) = &token.refresh_token {
            self.store_refresh_token(refresh_token)?;
        }
        Ok(token)
    }

    pub fn is_connected(&self) -> bool {
        self.has_credentials() && self.refresh_token().is_ok()
    }

    pub fn has_credentials(&self) -> bool {
        self.credentials().is_ok()
    }

    pub fn configured_client_id(&self) -> Option<String> {
        self.client_id().ok()
    }

    pub fn save_credentials(&self, client_id: &str, client_secret: &str) -> Result<()> {
        let client_id = client_id.trim();
        let client_secret = client_secret.trim();
        if client_id.is_empty() || client_secret.is_empty() {
            anyhow::bail!("Both Google client ID and client secret are required");
        }
        credential_entry(CLIENT_ID_ACCOUNT)?.set_password(client_id)?;
        credential_entry(CLIENT_SECRET_ACCOUNT)?.set_password(client_secret)?;
        Ok(())
    }

    pub fn disconnect(&self) -> Result<()> {
        match token_entry()?.delete_credential() {
            Ok(()) => Ok(()),
            Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    pub async fn access_token(&self) -> Result<String> {
        let (client_id, client_secret) = self.credentials()?;
        let refresh_token = self.refresh_token()?;
        let token = self
            .http
            .post("https://oauth2.googleapis.com/token")
            .form(&[
                ("client_id", client_id.as_str()),
                ("client_secret", client_secret.as_str()),
                ("refresh_token", refresh_token.as_str()),
                ("grant_type", "refresh_token"),
            ])
            .send()
            .await?
            .error_for_status()?
            .json::<TokenResponse>()
            .await?;
        Ok(token.access_token)
    }

    pub async fn labels(&self) -> Result<Vec<GmailLabel>> {
        let token = self.access_token().await?;
        let response = self
            .http
            .get("https://gmail.googleapis.com/gmail/v1/users/me/labels")
            .bearer_auth(token)
            .send()
            .await?
            .error_for_status()?
            .json::<LabelListResponse>()
            .await?;
        Ok(response.labels)
    }

    pub async fn message_ids(
        &self,
        label_id: &str,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<GmailMessageRef>> {
        let token = self.access_token().await?;
        let mut page_token: Option<String> = None;
        let mut messages = Vec::new();

        loop {
            let mut request = self
                .http
                .get("https://gmail.googleapis.com/gmail/v1/users/me/messages")
                .bearer_auth(&token)
                .query(&[
                    ("labelIds", label_id),
                    ("maxResults", "25"),
                    ("includeSpamTrash", "false"),
                ]);
            if !query.trim().is_empty() {
                request = request.query(&[("q", query.trim())]);
            }
            if let Some(page_token) = &page_token {
                request = request.query(&[("pageToken", page_token)]);
            }

            let page = request
                .send()
                .await?
                .error_for_status()?
                .json::<GmailMessageList>()
                .await?;

            if let Some(mut page_messages) = page.messages {
                messages.append(&mut page_messages);
            }
            if messages.len() >= max_results {
                messages.truncate(max_results);
                break;
            }
            match page.next_page_token {
                Some(next) => page_token = Some(next),
                None => break,
            }
        }

        Ok(messages)
    }

    pub async fn message(&self, id: &str) -> Result<GmailMessage> {
        let token = self.access_token().await?;
        self.http
            .get(format!(
                "https://gmail.googleapis.com/gmail/v1/users/me/messages/{id}"
            ))
            .bearer_auth(token)
            .query(&[("format", "full")])
            .send()
            .await?
            .error_for_status()?
            .json::<GmailMessage>()
            .await
            .map_err(Into::into)
    }

    fn refresh_token(&self) -> Result<String> {
        token_entry()?
            .get_password()
            .context("Gmail is not connected; visit Settings and connect Gmail")
    }

    fn store_refresh_token(&self, refresh_token: &str) -> Result<()> {
        token_entry()?.set_password(refresh_token)?;
        Ok(())
    }

    fn credentials(&self) -> Result<(String, String)> {
        let client_id = self.client_id()?;
        let client_secret = credential_entry(CLIENT_SECRET_ACCOUNT)?
            .get_password()
            .ok()
            .or_else(|| self.config.google_client_secret.clone())
            .context("Save a Google client secret in Settings first")?;
        Ok((client_id, client_secret))
    }

    fn client_id(&self) -> Result<String> {
        credential_entry(CLIENT_ID_ACCOUNT)?
            .get_password()
            .ok()
            .or_else(|| self.config.google_client_id.clone())
            .context("Save a Google client ID in Settings first")
    }
}

fn token_entry() -> Result<Entry> {
    Entry::new(TOKEN_SERVICE, TOKEN_ACCOUNT).map_err(Into::into)
}

fn credential_entry(account: &str) -> Result<Entry> {
    Entry::new(TOKEN_SERVICE, account).map_err(Into::into)
}

impl GmailPayload {
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers.as_ref()?.iter().find_map(|header| {
            header
                .name
                .eq_ignore_ascii_case(name)
                .then(|| header.value.clone())
        })
    }

    pub fn best_body(&self) -> Result<(String, String)> {
        if let Some(html) = self.find_part("text/html")? {
            let text = html2text::from_read(html.as_bytes(), 80)?;
            return Ok((html, text));
        }
        if let Some(text) = self.find_part("text/plain")? {
            let html = format!("<pre>{}</pre>", ammonia::clean_text(&text));
            return Ok((html, text));
        }
        Ok(("<p>No readable body found.</p>".to_string(), String::new()))
    }

    fn find_part(&self, mime_type: &str) -> Result<Option<String>> {
        if self
            .mime_type
            .as_deref()
            .is_some_and(|part_type| part_type.eq_ignore_ascii_case(mime_type))
            && let Some(data) = self.body.as_ref().and_then(|body| body.data.as_ref())
        {
            return decode_body(data).map(Some);
        }

        if let Some(parts) = &self.parts {
            for part in parts {
                if let Some(found) = part.find_part(mime_type)? {
                    return Ok(Some(found));
                }
            }
        }
        Ok(None)
    }
}

pub fn decode_body(data: &str) -> Result<String> {
    let bytes = URL_SAFE_NO_PAD
        .decode(data)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(data))
        .map_err(|err| anyhow!("invalid Gmail base64 body: {err}"))?;
    String::from_utf8(bytes).context("Gmail body was not UTF-8")
}

pub fn internal_date(value: Option<&str>) -> Option<DateTime<Utc>> {
    let millis = value?.parse::<i64>().ok()?;
    Utc.timestamp_millis_opt(millis).single()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_gmail_url_safe_body() {
        let encoded = URL_SAFE_NO_PAD.encode("hello world");
        assert_eq!(decode_body(&encoded).unwrap(), "hello world");
    }

    #[test]
    fn parses_internal_date_millis() {
        let dt = internal_date(Some("1700000000000")).unwrap();
        assert_eq!(dt.timestamp(), 1_700_000_000);
    }
}
