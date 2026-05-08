//! Reproducer for: first SELECT against a freshly-built materialized view
//! returns a partial subset of rows; second identical SELECT returns the
//! full result.
//!
//! Setup:
//!   - Two base tables `t_main` (1000 rows) and `t_tags` (sparse junction).
//!   - One materialized view `v` defined as `t_main LEFT JOIN t_tags`
//!     + `json_group_array(...) FILTER (...)` + `GROUP BY` over all
//!     `t_main` columns. (This is the shape that holon hit in production.)
//!
//! Observed bug: when the read happens on a *fresh* connection (one that
//! didn't perform the writes), the first `SELECT COUNT(*) FROM v;`
//! returns ~83 rows (a stable partial subset). The second identical
//! SELECT returns 1000. No writes occur between the two SELECTs.
//!
//! The bug reproduces:
//!   - whether the matview is created BEFORE or AFTER the inserts;
//!   - on `:memory:` and on a file-backed DB.
//!
//! It does NOT reproduce when the same connection performs both the
//! writes and the reads — that connection sees 1000 rows on the first
//! read. Holon hits the bug on every read because its connection
//! wrapper (turso_sdk_kit) appears to take a code path equivalent to
//! a fresh connection.
//!
//! Using `LIMIT 1` in a warmup query does NOT recover full results on
//! the next query (the limit short-circuits before the matview's
//! incremental state is fully realised). A full-scan warmup
//! (`COUNT(*)`) does. This is consistent with the bug being in the
//! cursor's first-open path, where the cursor returns a snapshot of
//! whatever incremental state has been computed so far rather than
//! draining the still-pending DBSP delta.
//!
//! Adjacent fix `7cf0a2e68a3a` covered the analogous case inside an
//! open transaction (`MaterializedViewCursor::ensure_tx_changes_computed`
//! walking upstream matview deltas). The autocommit cursor open path
//! has not been similarly patched.
//!
//! Run with:
//!     cargo run --example matview_first_open_partial -p turso

use turso::Builder;

const NUM_ROWS: usize = 1000;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    println!("=== Turso matview first-open partial-result reproducer ===\n");

    run_scenario("A: matview-first, single-conn", true, false).await?;
    run_scenario("B: matview-first, fresh-conn-for-reads", true, true).await?;
    run_scenario("C: matview-after-inserts, single-conn", false, false).await?;
    run_scenario(
        "D: matview-after-inserts, fresh-conn-for-reads",
        false,
        true,
    )
    .await?;

    println!("\nIf any scenario shows BUG, the materialized-view cursor's");
    println!("first-open path is returning partial results.");
    Ok(())
}

async fn run_scenario(
    label: &str,
    matview_before_inserts: bool,
    fresh_conn_for_reads: bool,
) -> anyhow::Result<()> {
    println!(
        "----- {label} (matview_before_inserts={matview_before_inserts}, \
         fresh_conn_for_reads={fresh_conn_for_reads}) -----"
    );

    // Each scenario gets its own DB so they can't influence each other.
    let db = Builder::new_local(":memory:")
        .experimental_materialized_views(true)
        .build()
        .await?;
    let conn = db.connect()?;

    create_base_tables(&conn).await?;

    if matview_before_inserts {
        create_matview(&conn).await?;
    }

    insert_rows(&conn).await?;

    if !matview_before_inserts {
        create_matview(&conn).await?;
    }

    let read_conn = if fresh_conn_for_reads {
        db.connect()?
    } else {
        conn.clone()
    };

    let base = count(&read_conn, "SELECT COUNT(*) FROM t_main").await?;
    let first = count(&read_conn, "SELECT COUNT(*) FROM v").await?;
    let second = count(&read_conn, "SELECT COUNT(*) FROM v").await?;

    println!("    base={base}  matview_first_read={first}  matview_second_read={second}");

    if first != second {
        println!(
            "    *** BUG: first SELECT returned {} rows, second returned {} \
             (expected {} both times)",
            first, second, base
        );
    } else if first != base as i64 {
        println!(
            "    *** SUSPICIOUS: matview reads stable but disagree with base \
             ({} vs {})",
            first, base
        );
    } else {
        println!("    [ok] consistent count across reads");
    }
    println!();
    Ok(())
}

async fn create_base_tables(conn: &turso::Connection) -> anyhow::Result<()> {
    conn.execute(
        "CREATE TABLE t_main (
            id TEXT PRIMARY KEY,
            payload TEXT NOT NULL DEFAULT '',
            properties TEXT
        )",
        (),
    )
    .await?;
    conn.execute(
        "CREATE TABLE t_tags (
            row_id TEXT NOT NULL,
            tag TEXT NOT NULL,
            PRIMARY KEY (row_id, tag)
        )",
        (),
    )
    .await?;
    Ok(())
}

async fn create_matview(conn: &turso::Connection) -> anyhow::Result<()> {
    // dual LEFT JOIN + json_group_array + GROUP BY: same shape that
    // holon's `block` matview uses. The bug also reproduces with a
    // single LEFT JOIN, but this matches the production case.
    conn.execute(
        "CREATE MATERIALIZED VIEW v AS
            SELECT
                m.id, m.payload, m.properties,
                COALESCE(json_group_array(t.tag) FILTER (WHERE t.tag IS NOT NULL), '[]') AS tags
            FROM t_main m
            LEFT OUTER JOIN t_tags t ON t.row_id = m.id
            GROUP BY m.id, m.payload, m.properties",
        (),
    )
    .await?;
    Ok(())
}

async fn insert_rows(conn: &turso::Connection) -> anyhow::Result<()> {
    for i in 0..NUM_ROWS {
        let id = format!("row-{:05}", i);
        let props = format!(r#"{{"k":{}}}"#, i);
        conn.execute(
            "INSERT INTO t_main (id, payload, properties) VALUES (?1, ?2, ?3)",
            turso::params![id.clone(), format!("p{}", i), props],
        )
        .await?;
        if i % 4 == 0 {
            conn.execute(
                "INSERT INTO t_tags (row_id, tag) VALUES (?1, ?2)",
                turso::params![id, "tag-a"],
            )
            .await?;
        }
    }
    Ok(())
}

async fn count(conn: &turso::Connection, sql: &str) -> anyhow::Result<i64> {
    let mut rows = conn.query(sql, ()).await?;
    let row = rows
        .next()
        .await?
        .ok_or_else(|| anyhow::anyhow!("`{sql}` returned no rows for COUNT(*)"))?;
    let n: i64 = row.get(0)?;
    Ok(n)
}
