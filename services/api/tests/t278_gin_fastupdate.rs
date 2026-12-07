//! T2.78 (F-84): the admin-queue trigram GIN indexes have `fastupdate = off` after migrations.

mod common;

use common::*;

#[tokio::test]
async fn trigram_indexes_have_fastupdate_off() {
    let app = TestApp::spawn().await;
    for name in [
        "clips_tournament_name_trgm_idx",
        "clips_team_names_trgm_idx",
        "users_display_name_trgm_idx",
    ] {
        let opts: Option<Vec<String>> =
            sqlx::query_scalar("SELECT reloptions FROM pg_class WHERE relname = $1")
                .bind(name)
                .fetch_one(&app.db)
                .await
                .unwrap();
        let opts = opts.unwrap_or_default();
        assert!(
            opts.iter().any(|o| o == "fastupdate=off"),
            "{name}: reloptions = {opts:?}"
        );
    }
}
