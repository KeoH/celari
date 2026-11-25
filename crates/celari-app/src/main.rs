//! Celari App: desktop GUI entry point.

fn main() {
    tracing::info!(
        "Celari starting (format v{})",
        celari_model::Project::CURRENT_FORMAT_VERSION
    );
}
