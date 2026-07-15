use crate::{app::AppState, content, db};
use anyhow::Result;
use std::sync::Arc;
use tokio::time::MissedTickBehavior;

pub fn spawn_poller(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(state.config.poll_interval);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            if !state.gmail.is_connected() {
                continue;
            }
            if let Err(err) = sync_all(state.clone()).await {
                tracing::warn!("background sync failed: {err:#}");
            }
        }
    });
}

pub async fn sync_all(state: Arc<AppState>) -> Result<usize> {
    let sources = db::enabled_sources(&state.db).await?;
    let mut inserted = 0;
    for source in sources {
        match sync_source(state.clone(), source.clone()).await {
            Ok(count) => {
                inserted += count;
                db::update_sync_success(&state.db, source.id).await?;
            }
            Err(err) => {
                db::update_sync_error(&state.db, source.id, &err.to_string()).await?;
                tracing::warn!(source = source.label_name, "source sync failed: {err:#}");
            }
        }
    }
    Ok(inserted)
}

async fn sync_source(state: Arc<AppState>, source: db::Source) -> Result<usize> {
    let refs = state
        .gmail
        .message_ids(&source.label_id, &source.query, 50)
        .await?;
    let mut inserted = 0;

    for message_ref in refs {
        let message = state.gmail.message(&message_ref.id).await?;
        let parsed = content::parse_gmail_message(message)?;
        if db::store_item(&state.db, source.id, &parsed).await? {
            inserted += 1;
            if source.extract_links == 1
                && let Some(link) = parsed.links.first()
            {
                match content::extract_article(&state.http, &link.url).await {
                    Ok(article) => {
                        let item =
                            db::item_by_gmail_id(&state.db, &parsed.gmail_message_id).await?;
                        db::store_extracted_article(
                            &state.db,
                            item.id,
                            &article.url,
                            &article.title,
                            &article.html,
                        )
                        .await?;
                    }
                    Err(err) => {
                        tracing::warn!(url = link.url, "article extraction failed: {err:#}")
                    }
                }
            }
        }
    }

    Ok(inserted)
}
