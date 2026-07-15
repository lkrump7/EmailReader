use anyhow::Result;
use std::{env, time::Duration};

#[derive(Clone, Debug)]
pub struct Config {
    pub google_client_id: Option<String>,
    pub google_client_secret: Option<String>,
    pub app_base_url: String,
    pub database_url: String,
    pub listen_addr: String,
    pub poll_interval: Duration,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let app_base_url =
            env::var("APP_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:3000".to_string());
        let database_url =
            env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite:data/email_reader.sqlite".into());
        let poll_seconds = env::var("POLL_INTERVAL_SECONDS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(300);

        Ok(Self {
            google_client_id: env::var("GOOGLE_CLIENT_ID").ok().filter(|v| !v.is_empty()),
            google_client_secret: env::var("GOOGLE_CLIENT_SECRET")
                .ok()
                .filter(|v| !v.is_empty()),
            app_base_url,
            database_url,
            listen_addr: env::var("APP_LISTEN_ADDR")
                .unwrap_or_else(|_| "127.0.0.1:3000".to_string()),
            poll_interval: Duration::from_secs(poll_seconds.max(30)),
        })
    }

    pub fn oauth_redirect_uri(&self) -> String {
        format!("{}/oauth/callback", self.app_base_url.trim_end_matches('/'))
    }
}
