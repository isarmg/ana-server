//! Gallery routes and their SQLite-backed operations.

pub(crate) mod assets;
mod collections;
mod queries;
pub(crate) mod reclamation;
mod summaries;
mod sync;

use axum::{
    Router,
    routing::{get, post, put},
};

use crate::routes::AppState;

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/sync/head", get(sync::sync_head))
        .route("/library/snapshot", get(sync::snapshot))
        .route("/devices", get(queries::devices))
        .route("/timeline", get(queries::timeline))
        .route("/sync", get(sync::sync_changes))
        .route(
            "/assets/{id}",
            get(assets::get_asset)
                .patch(assets::update_asset)
                .delete(assets::delete_asset_permanently),
        )
        .route("/assets/{id}/trash", post(assets::trash_asset))
        .route("/assets/{id}/restore", post(assets::restore_asset))
        .route(
            "/albums",
            get(collections::list_albums).post(collections::sync_album),
        )
        .route(
            "/tags",
            get(collections::list_tags).post(collections::create_tag),
        )
        .route("/tags/{id}/assets", put(collections::set_tag_assets))
        .route(
            "/tags/{tag_id}/assets/{asset_id}",
            post(collections::add_tag_asset).delete(collections::remove_tag_asset),
        )
        .route("/duplicates", get(queries::duplicate_groups))
}
