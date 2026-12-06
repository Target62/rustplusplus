//! `/admin` static SPA serving from `CSL_ADMIN_DIR` (temp dir fixture).
mod common;

use common::*;
use std::path::PathBuf;

fn fixture() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("csl-a08a-spa-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(
        dir.join("index.html"),
        "<!doctype html><title>CSL admin</title><script type=module src=/admin/assets/app-1a2b3c.js></script>",
    )
    .unwrap();
    std::fs::write(dir.join("assets/app-1a2b3c.js"), "console.log('hi')").unwrap();
    std::fs::write(dir.join("assets/app-1a2b3c.css"), "body{}").unwrap();
    std::fs::write(
        dir.join("favicon.svg"),
        "<svg xmlns='http://www.w3.org/2000/svg'/>",
    )
    .unwrap();
    // must never be reachable
    std::fs::write(dir.join("../csl-a08a-secret.txt"), "top secret").unwrap();
    dir
}

#[tokio::test]
async fn admin_spa_is_served_with_security_headers() {
    let dir = fixture();
    let d = dir.clone();
    let app = TestApp::spawn_with(move |c| c.admin_dir = Some(d)).await;
    let get = |p: &'static str| {
        let c = app.client.clone();
        let url = app.url(p);
        async move { c.get(url).send().await.unwrap() }
    };

    // shell + deep links -> index.html, never cached
    for p in ["/admin", "/admin/", "/admin/clips/abc-123", "/admin/queue"] {
        let r = get(p).await;
        assert_eq!(r.status(), 200, "{p}");
        assert_eq!(r.headers()["cache-control"], "no-cache", "{p}");
        assert!(
            r.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with("text/html"),
            "{p}"
        );
        assert!(r.text().await.unwrap().contains("CSL admin"), "{p}");
    }

    // hashed assets: immutable
    let r = get("/admin/assets/app-1a2b3c.js").await;
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.headers()["cache-control"],
        "public, max-age=31536000, immutable"
    );
    assert!(
        r.headers()["content-type"]
            .to_str()
            .unwrap()
            .contains("javascript")
    );
    let r = get("/admin/assets/app-1a2b3c.css").await;
    assert_eq!(r.status(), 200);
    assert!(
        r.headers()["content-type"]
            .to_str()
            .unwrap()
            .contains("text/css")
    );

    // top-level file
    let r = get("/admin/favicon.svg").await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["cache-control"], "no-cache");

    // missing assets / files are real 404s, not index.html, and never cached
    for p in [
        "/admin/assets/nope.js",
        "/admin/missing.png",
        "/admin/assets/",
    ] {
        let r = get(p).await;
        assert_eq!(r.status(), 404, "{p}");
        assert_eq!(r.headers()["cache-control"], "no-store", "{p}");
        assert!(!r.text().await.unwrap().contains("CSL admin"), "{p}");
    }

    // path traversal is refused
    for p in [
        "/admin/%2e%2e/csl-a08a-secret.txt",
        "/admin/assets/%2e%2e/%2e%2e/csl-a08a-secret.txt",
        "/admin/..%2fcsl-a08a-secret.txt",
    ] {
        let r = get(p).await;
        let body = r.text().await.unwrap();
        assert!(!body.contains("top secret"), "{p}: leaked");
    }

    // security headers on every /admin response
    let r = get("/admin/clips/x").await;
    let h = r.headers();
    let csp = h["content-security-policy"].to_str().unwrap();
    for needle in [
        "default-src 'none'",
        "script-src 'self'",
        "frame-ancestors 'none'",
        "object-src 'none'",
        "base-uri 'none'",
        "connect-src 'self'",
    ] {
        assert!(csp.contains(needle), "CSP lacks {needle}: {csp}");
    }
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert_eq!(h["referrer-policy"], "no-referrer");
    assert_eq!(h["x-frame-options"], "DENY");

    // the API is untouched
    assert_eq!(get("/v1/time").await.status(), 200);
    assert_eq!(get("/health").await.status(), 200);
    let r = get("/v1/nope").await;
    assert_eq!(r.status(), 404);
    assert!(r.headers().get("content-security-policy").is_none());

    // non-GET on /admin is not a way to reach files
    let r = app
        .client
        .post(app.url("/admin/clips/x"))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_client_error());

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(std::env::temp_dir().join("csl-a08a-secret.txt"));
}

#[tokio::test]
async fn admin_spa_is_off_without_admin_dir() {
    let app = TestApp::spawn().await;
    let r = app.client.get(app.url("/admin")).send().await.unwrap();
    assert_eq!(r.status(), 404);
}
