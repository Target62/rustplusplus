// `sqlx::migrate!` embeds services/api/migrations at compile time. Without this, adding a
// migration file does not trigger a rebuild, so an incremental build (dev, tests, or a cached CI
// target) can run with the previous set of migrations (found in T2.78).
fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
