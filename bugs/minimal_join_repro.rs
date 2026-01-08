//! Minimal reproducer for "Invalid join commit state" panic
//!
//! Run: cargo run --example minimal_join_repro
//!
//! Expected: Panic with "Invalid join commit state" or "self.current_page >= 0"

use std::path::Path;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let db_path = "/tmp/turso-minimal-join-repro.db";

    // Clean up
    let _ = std::fs::remove_file(db_path);
    let _ = std::fs::remove_file(format!("{}-wal", db_path));
    let _ = std::fs::remove_file(format!("{}-shm", db_path));

    let db = turso::Builder::new_local(db_path)
        .with_views(true)
        .build()
        .await?;
    let conn = db.connect()?;

    // === Schema ===

    // Table pair for JOIN matview
    conn.execute(
        "CREATE TABLE nav_history (id INTEGER PRIMARY KEY AUTOINCREMENT, region TEXT, block_id TEXT)",
        (),
    ).await?;

    conn.execute(
        "CREATE TABLE nav_cursor (region TEXT PRIMARY KEY, history_id INTEGER)",
        (),
    )
    .await?;

    conn.execute(
        "INSERT INTO nav_cursor (region, history_id) VALUES ('main', NULL)",
        (),
    )
    .await?;

    // Matview with JOIN
    conn.execute(
        r#"CREATE MATERIALIZED VIEW current_focus AS
           SELECT nc.region, nh.block_id
           FROM nav_cursor nc
           JOIN nav_history nh ON nc.history_id = nh.id"#,
        (),
    )
    .await?;

    // Table for recursive CTE matview
    conn.execute(
        "CREATE TABLE blocks (id TEXT PRIMARY KEY, parent_id TEXT, content TEXT)",
        (),
    )
    .await?;

    // Recursive CTE matview with JOIN
    conn.execute(
        r#"CREATE MATERIALIZED VIEW block_paths AS
           WITH RECURSIVE paths AS (
               SELECT id, parent_id, content, '/' || id as path
               FROM blocks WHERE parent_id = '__root__'
               UNION ALL
               SELECT b.id, b.parent_id, b.content, p.path || '/' || b.id
               FROM blocks b INNER JOIN paths p ON b.parent_id = p.id
           )
           SELECT * FROM paths"#,
        (),
    )
    .await?;

    // === Enable CDC ===
    conn.set_view_change_callback(|e| {
        println!("CDC: {} on {}", e.changes.len(), e.relation_name);
    })?;

    // === Trigger sequence ===

    // 1. Populate blocks
    conn.execute("INSERT INTO blocks VALUES ('r1', '__root__', 'root')", ())
        .await?;

    conn.execute("INSERT INTO blocks VALUES ('c1', 'r1', 'child')", ())
        .await?;

    // 2. Set up navigation (populates JOIN view)
    conn.execute(
        "INSERT INTO nav_history (region, block_id) VALUES ('main', 'r1')",
        (),
    )
    .await?;

    conn.execute(
        "UPDATE nav_cursor SET history_id = 1 WHERE region = 'main'",
        (),
    )
    .await?;

    // 3. Query - this often triggers the bug
    println!("Querying nav_cursor...");
    let mut rows = conn
        .query(
            "SELECT history_id FROM nav_cursor WHERE region = 'main'",
            (),
        )
        .await?;

    while let Some(row) = rows.next().await? {
        let id: i64 = row.get(0)?;
        println!("  history_id = {}", id);
    }

    // 4. More inserts to stress IVM
    for i in 2..=5 {
        conn.execute(
            &format!("INSERT INTO blocks VALUES ('c{}', 'r1', 'child{}')", i, i),
            (),
        )
        .await?;
    }

    println!("SUCCESS - bug did not manifest");
    Ok(())
}
