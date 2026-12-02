//! The Vercel function: the whole API (`/api/...`) served by the Rust server. Vercel serves the
//! built UI (`frontend/dist`) itself; see vercel.json.

use soilboring_server::app;
use tower::ServiceBuilder;
use vercel_runtime::axum::VercelLayer;
use vercel_runtime::Error;

#[tokio::main]
async fn main() -> Result<(), Error> {
    let level = std::env::var("LOG_LEVEL")
        .unwrap_or_else(|_| "info".into())
        .to_lowercase();
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_new(level)
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .try_init();
    app::startup()
        .await
        .map_err(|e| Error::from(e.to_string()))?;
    let router = app::build(app::AppState::from_env());
    let service = ServiceBuilder::new()
        .layer(VercelLayer::new())
        .service(router);
    vercel_runtime::run(service).await
}
