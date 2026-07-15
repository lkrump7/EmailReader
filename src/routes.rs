use crate::{app::AppState, content, db, gmail::GmailLabel, sync};
use askama::Template;
use axum::{
    Router,
    extract::{Form, Path, Query, State},
    http::StatusCode,
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;
use std::sync::Arc;
use tower_http::services::ServeDir;

type SharedState = Arc<AppState>;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .nest_service("/static", ServeDir::new("static"))
        .route("/", get(index))
        .route("/auth/google", get(auth_google))
        .route("/auth/credentials", post(save_credentials))
        .route("/auth/disconnect", post(disconnect_google))
        .route("/oauth/callback", get(oauth_callback))
        .route("/settings", get(settings).post(update_labels))
        .route("/settings/source/{id}", post(update_source))
        .route("/sync/run", post(run_sync))
        .route("/items/{id}", get(item_partial))
        .route("/items/{id}/read", post(mark_read))
        .route("/items/{id}/extract", post(extract_item))
        .with_state(state)
}

#[derive(Debug, Deserialize)]
struct IndexQuery {
    source: Option<i64>,
    q: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OAuthQuery {
    code: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LabelsForm {
    #[serde(default)]
    labels: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct SourceForm {
    query: Option<String>,
    extract_links: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CredentialsForm {
    client_id: String,
    client_secret: String,
}

#[derive(Debug, Clone)]
struct SourceView {
    id: i64,
    label_name: String,
    query: String,
    enabled: bool,
    extract_links: bool,
    selected: bool,
    last_synced_at: Option<String>,
}

#[derive(Debug, Clone)]
struct LabelView {
    id: String,
    name: String,
    enabled: bool,
}

#[derive(Template)]
#[template(path = "index.html")]
struct IndexTemplate {
    connected: bool,
    sources: Vec<SourceView>,
    items: Vec<db::Item>,
    selected_source: Option<i64>,
    query: String,
}

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsTemplate {
    connected: bool,
    credentials_configured: bool,
    client_id_hint: Option<String>,
    labels: Vec<LabelView>,
    sources: Vec<SourceView>,
    error: Option<String>,
}

#[derive(Template)]
#[template(path = "item.html")]
struct ItemTemplate {
    item: db::Item,
    links: Vec<db::ItemLink>,
}

async fn index(
    State(state): State<SharedState>,
    Query(query): Query<IndexQuery>,
) -> Result<Response, AppError> {
    let sources = source_views(&state, query.source).await?;
    let q = query.q.unwrap_or_default();
    let items = db::items(&state.db, query.source, Some(&q)).await?;
    render(IndexTemplate {
        connected: state.gmail.is_connected(),
        sources,
        items,
        selected_source: query.source,
        query: q,
    })
}

async fn settings(State(state): State<SharedState>) -> Result<Response, AppError> {
    render_settings(state, None).await
}

async fn auth_google(State(state): State<SharedState>) -> Result<Redirect, AppError> {
    let (url, _state) = state.gmail.auth_url()?;
    Ok(Redirect::to(&url))
}

async fn save_credentials(
    State(state): State<SharedState>,
    Form(form): Form<CredentialsForm>,
) -> Result<Redirect, AppError> {
    state
        .gmail
        .save_credentials(&form.client_id, &form.client_secret)?;
    Ok(Redirect::to("/settings"))
}

async fn oauth_callback(
    State(state): State<SharedState>,
    Query(query): Query<OAuthQuery>,
) -> Result<Redirect, AppError> {
    if let Some(error) = query.error {
        return Err(AppError::bad_request(format!(
            "Google OAuth error: {error}"
        )));
    }
    let code = query
        .code
        .ok_or_else(|| AppError::bad_request("Missing OAuth code"))?;
    state.gmail.exchange_code(&code).await?;
    Ok(Redirect::to("/settings"))
}

async fn disconnect_google(State(state): State<SharedState>) -> Result<Redirect, AppError> {
    state.gmail.disconnect()?;
    Ok(Redirect::to("/settings"))
}

async fn update_labels(
    State(state): State<SharedState>,
    Form(form): Form<LabelsForm>,
) -> Result<Redirect, AppError> {
    let labels = state.gmail.labels().await?;
    db::disable_all_sources(&state.db).await?;
    for label in labels {
        if form.labels.iter().any(|selected| selected == &label.id) {
            db::upsert_source(&state.db, &label.id, &label.name, true).await?;
        }
    }
    Ok(Redirect::to("/settings"))
}

async fn update_source(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
    Form(form): Form<SourceForm>,
) -> Result<Redirect, AppError> {
    db::update_source_options(
        &state.db,
        id,
        form.query.as_deref().unwrap_or_default(),
        form.extract_links.is_some(),
    )
    .await?;
    Ok(Redirect::to("/settings"))
}

async fn run_sync(State(state): State<SharedState>) -> Result<Redirect, AppError> {
    sync::sync_all(state).await?;
    Ok(Redirect::to("/"))
}

async fn item_partial(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
) -> Result<Response, AppError> {
    let item = db::item(&state.db, id).await?;
    let links = db::item_links(&state.db, id).await?;
    render(ItemTemplate { item, links })
}

async fn mark_read(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
) -> Result<Response, AppError> {
    let item = db::item(&state.db, id).await?;
    db::mark_read(&state.db, id, item.read == 0).await?;
    item_partial(State(state), Path(id)).await
}

async fn extract_item(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
) -> Result<Response, AppError> {
    let links = db::item_links(&state.db, id).await?;
    let first = links
        .first()
        .ok_or_else(|| AppError::bad_request("This item has no links to extract"))?;
    let article = content::extract_article(&state.http, &first.url).await?;
    db::store_extracted_article(&state.db, id, &article.url, &article.title, &article.html).await?;
    item_partial(State(state), Path(id)).await
}

async fn render_settings(state: SharedState, error: Option<String>) -> Result<Response, AppError> {
    let sources = db::sources(&state.db).await?;
    let labels = if state.gmail.is_connected() {
        match state.gmail.labels().await {
            Ok(labels) => labels_to_views(labels, &sources),
            Err(err) => {
                return render(SettingsTemplate {
                    connected: false,
                    credentials_configured: state.gmail.has_credentials(),
                    client_id_hint: state.gmail.configured_client_id(),
                    labels: Vec::new(),
                    sources: source_views_from_sources(sources, None),
                    error: Some(err.to_string()),
                });
            }
        }
    } else {
        Vec::new()
    };
    render(SettingsTemplate {
        connected: state.gmail.is_connected(),
        credentials_configured: state.gmail.has_credentials(),
        client_id_hint: state.gmail.configured_client_id(),
        labels,
        sources: source_views_from_sources(sources, None),
        error,
    })
}

fn labels_to_views(labels: Vec<GmailLabel>, sources: &[db::Source]) -> Vec<LabelView> {
    labels
        .into_iter()
        .filter(|label| {
            label.label_type.as_deref() != Some("system") || label.id.starts_with("CATEGORY_")
        })
        .map(|label| {
            let enabled = sources
                .iter()
                .any(|source| source.label_id == label.id && source.enabled == 1);
            LabelView {
                id: label.id,
                name: label.name,
                enabled,
            }
        })
        .collect()
}

async fn source_views(
    state: &AppState,
    selected: Option<i64>,
) -> Result<Vec<SourceView>, AppError> {
    let sources = db::sources(&state.db).await?;
    Ok(source_views_from_sources(sources, selected))
}

fn source_views_from_sources(sources: Vec<db::Source>, selected: Option<i64>) -> Vec<SourceView> {
    sources
        .into_iter()
        .map(|source| SourceView {
            id: source.id,
            label_name: source.label_name,
            query: source.query,
            enabled: source.enabled == 1,
            extract_links: source.extract_links == 1,
            selected: selected == Some(source.id),
            last_synced_at: source.last_synced_at,
        })
        .collect()
}

fn render<T: Template>(template: T) -> Result<Response, AppError> {
    let body = template.render()?;
    Ok(Html(body).into_response())
}

#[derive(Debug)]
struct AppError {
    status: StatusCode,
    message: String,
}

impl AppError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (
            self.status,
            Html(format!("<h1>Error</h1><p>{}</p>", self.message)),
        )
            .into_response()
    }
}

impl<E> From<E> for AppError
where
    E: Into<anyhow::Error>,
{
    fn from(error: E) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: format!("{:#}", error.into()),
        }
    }
}
