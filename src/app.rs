use crate::{config::Config, gmail::GmailClient};
use reqwest::Client;
use sqlx::SqlitePool;

#[derive(Clone)]
pub struct AppState {
    pub config: Config,
    pub db: SqlitePool,
    pub http: Client,
    pub gmail: GmailClient,
}

impl AppState {
    pub fn new(config: Config, db: SqlitePool) -> Self {
        let http = Client::builder()
            .user_agent("email-reader/0.1")
            .build()
            .expect("reqwest client can be built");
        let gmail = GmailClient::new(config.clone(), http.clone());
        Self {
            config,
            db,
            http,
            gmail,
        }
    }
}
