//! The `csl-api` binary: `--version`, `migrate`, `CSL_AUTO_MIGRATE`, production-mode R2 checks.
use sqlx::postgres::PgPoolOptions;
use std::process::{Command, Output};

const PG_ADMIN_URL: &str = "postgres://postgres:postgres@127.0.0.1:5432";
const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_csl-api"));
    for k in [
        "CSL_DATABASE_URL",
        "CSL_PUBLIC_BASE_URL",
        "CSL_SECRET_KEY",
        "CSL_AUTO_MIGRATE",
        "CSL_R2_ENDPOINT",
        "CSL_R2_BUCKET",
        "CSL_R2_ACCESS_KEY_ID",
        "CSL_R2_SECRET_ACCESS_KEY",
        "CSL_R2_ACCOUNT_ID",
        "CSL_DEV_MEMORY_STORE",
        "CSL_BIND_ADDR",
        "CSL_TRUSTED_PROXIES",
        "CSL_CLIENT_IP_HEADER",
        "CSL_QUOTA_PLAYER_BYTES",
        "CSL_RETENTION_AUDIT_DAYS",
        "CSL_MAINT_RETENTION_INTERVAL_S",
        "CSL_CLUSTER_MODE",
        "CSL_DATABASE_SESSION_URL",
        "CSL_WS_REVALIDATE_S",
    ] {
        c.env_remove(k);
    }
    c
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

async fn fresh_db() -> (String, String) {
    let name = format!("csl_a08_{}", uuid::Uuid::new_v4().simple());
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&format!("{PG_ADMIN_URL}/postgres"))
        .await
        .expect("postgres reachable");
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await
        .unwrap();
    (name.clone(), format!("{PG_ADMIN_URL}/{name}"))
}

async fn drop_db(name: &str) {
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&format!("{PG_ADMIN_URL}/postgres"))
        .await
        .unwrap();
    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
        .execute(&admin)
        .await;
}

#[test]
fn version_and_help_need_no_environment() {
    let o = bin().arg("--version").output().unwrap();
    assert!(o.status.success());
    assert!(text(&o).starts_with(&format!("csl-api {}", env!("CARGO_PKG_VERSION"))));
    let o = bin().arg("--help").output().unwrap();
    assert!(o.status.success());
    assert!(text(&o).contains("migrate"));
    let o = bin().arg("frobnicate").output().unwrap();
    assert!(!o.status.success());
}

#[tokio::test]
async fn migrate_subcommand_applies_migrations_and_exits() {
    let (name, url) = fresh_db().await;
    // needs only the database URL
    let o = bin()
        .arg("migrate")
        .env("CSL_DATABASE_URL", &url)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o));
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    assert_eq!(csl_api::db::pending_migrations(&pool).await.unwrap(), 0);
    let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(applied >= 2, "{applied}");
    // idempotent
    let o = bin()
        .arg("migrate")
        .env("CSL_DATABASE_URL", &url)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("0 applied"), "{}", text(&o));
    // without a database URL: clear failure
    let o = bin().arg("migrate").output().unwrap();
    assert!(!o.status.success());
    assert!(text(&o).contains("CSL_DATABASE_URL"));
    pool.close().await;
    drop_db(&name).await;
}

fn serve_env(c: &mut Command, url: &str) {
    c.env("CSL_DATABASE_URL", url)
        .env("CSL_PUBLIC_BASE_URL", "http://127.0.0.1:1")
        .env("CSL_SECRET_KEY", KEY)
        .env("CSL_BIND_ADDR", "127.0.0.1:0");
}

#[tokio::test]
async fn serve_fails_fast_without_object_storage_and_with_pending_migrations() {
    let (name, url) = fresh_db().await;

    // production mode: no R2 configuration -> refuses to start, naming the variables
    let mut c = bin();
    serve_env(&mut c, &url);
    let o = c.output().unwrap();
    assert!(!o.status.success());
    let t = text(&o);
    assert!(
        t.contains("CSL_R2_BUCKET") && t.contains("CSL_R2_SECRET_ACCESS_KEY"),
        "{t}"
    );

    // half-configured R2 -> names what is missing
    let mut c = bin();
    serve_env(&mut c, &url);
    c.env("CSL_R2_BUCKET", "b");
    let o = c.output().unwrap();
    assert!(!o.status.success());
    assert!(text(&o).contains("CSL_R2_ACCESS_KEY_ID"), "{}", text(&o));

    // CSL_AUTO_MIGRATE=false with an unmigrated database -> refuses to start
    let mut c = bin();
    serve_env(&mut c, &url);
    c.env("CSL_AUTO_MIGRATE", "false")
        .env("CSL_R2_ENDPOINT", "http://127.0.0.1:1")
        .env("CSL_R2_BUCKET", "b")
        .env("CSL_R2_ACCESS_KEY_ID", "k")
        .env("CSL_R2_SECRET_ACCESS_KEY", "s");
    let o = c.output().unwrap();
    assert!(!o.status.success());
    assert!(text(&o).contains("csl-api migrate"), "{}", text(&o));
    drop_db(&name).await;
}

/// F-25: lazily read policies (trusted proxies, quotas, retention) and the maintenance
/// schedule are validated at startup; a bad value stops `serve` before it touches the database
/// or object storage, naming the variable.
#[test]
fn serve_fails_fast_on_invalid_policy_environment() {
    for (k, v) in [
        ("CSL_TRUSTED_PROXIES", "10.0.0.0/8,not-a-cidr"),
        ("CSL_CLIENT_IP_HEADER", "bad header"),
        ("CSL_QUOTA_PLAYER_BYTES", "lots"),
        ("CSL_RETENTION_AUDIT_DAYS", "forever"),
        ("CSL_MAINT_RETENTION_INTERVAL_S", "hourly"),
    ] {
        let mut c = bin();
        // An unreachable database: validation must fail before any connection attempt.
        serve_env(&mut c, "postgres://postgres:postgres@127.0.0.1:1/none");
        c.env(k, v);
        let o = c.output().unwrap();
        assert!(!o.status.success(), "{k}");
        let t = text(&o);
        assert!(t.contains("invalid configuration"), "{k}: {t}");
        assert!(
            t.contains(k) || (k == "CSL_TRUSTED_PROXIES" && t.contains("not-a-cidr")),
            "{k}: {t}"
        );
        assert!(!t.contains("database connection failed"), "{k}: {t}");
    }
}

/// ADR-0018: the cluster settings are validated at startup, before any connection is opened.
/// Phase 2b lifted the refusal of `postgres` mode: with a valid configuration it goes on to
/// connect (here: the missing object storage stops it, not the mode).
#[test]
fn serve_validates_the_cluster_mode_and_no_longer_refuses_postgres() {
    let unreachable = "postgres://postgres:postgres@127.0.0.1:1/none";
    let run = |env: &[(&str, &str)]| {
        let mut c = bin();
        serve_env(&mut c, unreachable);
        for (k, v) in env {
            c.env(k, v);
        }
        let o = c.output().unwrap();
        assert!(!o.status.success(), "{env:?}");
        text(&o)
    };
    let t = run(&[("CSL_CLUSTER_MODE", "postgres")]);
    assert!(!t.contains("not implemented"), "{t}");
    // The mode passed validation: the next thing that stops it is the missing object storage.
    assert!(t.contains("object storage is not configured"), "{t}");
    let t = run(&[("CSL_CLUSTER_MODE", "cluster")]);
    assert!(t.contains("CSL_CLUSTER_MODE must be"), "{t}");
    let t = run(&[
        ("CSL_CLUSTER_MODE", "postgres"),
        ("CSL_WS_REVALIDATE_S", "600"),
    ]);
    assert!(t.contains("CSL_WS_REVALIDATE_S must be at most 60"), "{t}");
    let t = run(&[("CSL_DATABASE_SESSION_URL", "nonsense")]);
    assert!(t.contains("CSL_DATABASE_SESSION_URL"), "{t}");
    assert!(!t.contains("database connection failed"), "{t}");
}

/// F-67: `recheck-file-audio [LIMIT]` needs only the database, validates LIMIT, and is
/// idempotent (nothing eligible on a fresh database).
#[tokio::test]
async fn recheck_file_audio_subcommand_marks_in_bounded_batches() {
    let (name, url) = fresh_db().await;
    let o = bin()
        .arg("migrate")
        .env("CSL_DATABASE_URL", &url)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o));
    for args in [&["recheck-file-audio"][..], &["recheck-file-audio", "25"]] {
        let o = bin()
            .args(args)
            .env("CSL_DATABASE_URL", &url)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", text(&o));
        assert!(text(&o).contains("marked 0 clip(s)"), "{}", text(&o));
    }
    // R-04: an empty backlog says it is done; the flag is accepted before or after LIMIT.
    for args in [
        &["recheck-file-audio", "--include-failed"][..],
        &["recheck-file-audio", "--include-failed", "5"],
        &["recheck-file-audio", "5", "--include-failed"],
    ] {
        let o = bin()
            .args(args)
            .env("CSL_DATABASE_URL", &url)
            .output()
            .unwrap();
        assert!(o.status.success(), "{args:?}: {}", text(&o));
        assert!(text(&o).contains("done: "), "{}", text(&o));
    }
    let o = bin()
        .args(["recheck-file-audio", "1", "2"])
        .env("CSL_DATABASE_URL", &url)
        .output()
        .unwrap();
    assert!(!o.status.success());
    for bad in ["0", "10001", "many"] {
        let o = bin()
            .args(["recheck-file-audio", bad])
            .env("CSL_DATABASE_URL", &url)
            .output()
            .unwrap();
        assert!(!o.status.success(), "{bad}");
        assert!(text(&o).contains("LIMIT"), "{}", text(&o));
    }
    let o = bin().arg("recheck-file-audio").output().unwrap();
    assert!(!o.status.success());
    assert!(text(&o).contains("CSL_DATABASE_URL"));
    drop_db(&name).await;
}
