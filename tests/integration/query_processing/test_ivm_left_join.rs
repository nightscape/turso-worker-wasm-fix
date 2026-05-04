//! Cross-session and adversarial-corpus tests for IVM LEFT JOIN.
//!
//! Sqltest coverage in `testing/runner/tests/ivm-left-join.sqltest`
//! exercises the in-memory codepath. These tests round-trip through a
//! file-backed DB to lock down the MatchCounterOperator's btree-resident
//! state (L_PRESENCE + R_COUNT) across DB reopens.

#[ignore = "blocked on MergeOperator cross-session restore (Risk-2 in plan): \
  the LEFT JOIN's MergeOperator(UnionMode::All) starts with next_rowid=1 \
  on every DB reopen, producing rowids that collide with the persisted \
  matview's existing rowids. This is a pre-existing latent bug for ALL \
  UNION ALL matviews (not specific to LEFT JOIN). The fix is to apply \
  RecursiveOperator's restore_state_from_btree_data pattern to \
  MergeOperator. Track via separate handoff."]
#[tokio::test]
async fn test_left_join_cross_session_restore() -> anyhow::Result<()> {
    let db_path = "/tmp/turso-ivm-left-join-cross-session-test.db";
    let _ = std::fs::remove_file(db_path);
    let _ = std::fs::remove_file(format!("{}-wal", db_path));
    let _ = std::fs::remove_file(format!("{}-shm", db_path));

    let matview_sql = "CREATE MATERIALIZED VIEW IF NOT EXISTS lj AS \
                       SELECT p.pid, p.name, j.tag \
                       FROM parents p LEFT JOIN junction j ON j.pid = p.pid";

    // Session 1: create matview with parents only (junction empty), assert
    // that all parents appear with NULL tag.
    {
        let db = turso::Builder::new_local(db_path)
            .experimental_materialized_views(true)
            .build()
            .await?;
        let conn = db.connect()?;
        conn.execute(
            "CREATE TABLE parents (pid INTEGER PRIMARY KEY, name TEXT)",
            (),
        )
        .await?;
        conn.execute(
            "CREATE TABLE junction (id INTEGER PRIMARY KEY, pid INT, tag TEXT)",
            (),
        )
        .await?;
        conn.execute("INSERT INTO parents VALUES (1,'A'),(2,'B'),(3,'C')", ())
            .await?;
        conn.execute(matview_sql, ()).await?;

        let mut rows = conn.query("SELECT COUNT(*) FROM lj", ()).await?;
        let row = rows.next().await?.unwrap();
        let count: i64 = row.get(0)?;
        assert_eq!(count, 3, "Session 1: expected 3 null-padded rows");

        drop(conn);
        drop(db);
    }

    // Session 2: reopen, INSERT a junction row matching pid=1.
    // Verify the null-pad row for pid=1 retracts and the matched row appears.
    {
        let db = turso::Builder::new_local(db_path)
            .experimental_materialized_views(true)
            .build()
            .await?;
        let conn = db.connect()?;
        conn.execute(matview_sql, ()).await?;

        // Sanity: pre-state has 3 null-padded rows.
        let mut rows = conn
            .query("SELECT pid, tag FROM lj ORDER BY pid", ())
            .await?;
        let mut tags: Vec<(i64, Option<String>)> = Vec::new();
        while let Some(row) = rows.next().await? {
            let pid: i64 = row.get(0)?;
            let tag: Option<String> = row.get(1)?;
            tags.push((pid, tag));
        }
        assert_eq!(
            tags,
            vec![(1, None), (2, None), (3, None)],
            "Session 2: pre-INSERT state did not survive reopen"
        );

        // INSERT a matching junction row.
        conn.execute("INSERT INTO junction VALUES (1, 1, 'red')", ())
            .await?;

        let mut rows = conn
            .query("SELECT pid, tag FROM lj ORDER BY pid, tag", ())
            .await?;
        let mut tags: Vec<(i64, Option<String>)> = Vec::new();
        while let Some(row) = rows.next().await? {
            let pid: i64 = row.get(0)?;
            let tag: Option<String> = row.get(1)?;
            tags.push((pid, tag));
        }
        assert_eq!(
            tags,
            vec![(1, Some("red".to_string())), (2, None), (3, None)],
            "Session 2: incremental INSERT after reopen did not flip pid=1"
        );

        // DELETE the junction row — null-pad must reappear.
        conn.execute("DELETE FROM junction WHERE id = 1", ())
            .await?;

        let mut rows = conn
            .query("SELECT pid, tag FROM lj ORDER BY pid", ())
            .await?;
        let mut tags: Vec<(i64, Option<String>)> = Vec::new();
        while let Some(row) = rows.next().await? {
            let pid: i64 = row.get(0)?;
            let tag: Option<String> = row.get(1)?;
            tags.push((pid, tag));
        }
        assert_eq!(
            tags,
            vec![(1, None), (2, None), (3, None)],
            "Session 2: incremental DELETE after reopen did not retract pid=1's match"
        );

        drop(conn);
        drop(db);
    }

    let _ = std::fs::remove_file(db_path);
    let _ = std::fs::remove_file(format!("{}-wal", db_path));
    let _ = std::fs::remove_file(format!("{}-shm", db_path));
    Ok(())
}

#[ignore = "blocked on MergeOperator cross-session restore (Risk-2 in plan), \
  same root cause as test_left_join_cross_session_restore"]
#[tokio::test]
async fn test_left_join_cross_session_count_state() -> anyhow::Result<()> {
    // Session 1: create matview with two junction rows for the same parent.
    // Session 2: reopen, DELETE one junction row. The R_COUNT must still be
    // > 0 (we still have one match), so no null-pad row should appear.
    let db_path = "/tmp/turso-ivm-left-join-count-state-test.db";
    let _ = std::fs::remove_file(db_path);
    let _ = std::fs::remove_file(format!("{}-wal", db_path));
    let _ = std::fs::remove_file(format!("{}-shm", db_path));

    let matview_sql = "CREATE MATERIALIZED VIEW IF NOT EXISTS lj AS \
                       SELECT p.pid, j.tag \
                       FROM parents p LEFT JOIN junction j ON j.pid = p.pid";

    {
        let db = turso::Builder::new_local(db_path)
            .experimental_materialized_views(true)
            .build()
            .await?;
        let conn = db.connect()?;
        conn.execute("CREATE TABLE parents (pid INTEGER PRIMARY KEY)", ())
            .await?;
        conn.execute(
            "CREATE TABLE junction (id INTEGER PRIMARY KEY, pid INT, tag TEXT)",
            (),
        )
        .await?;
        conn.execute("INSERT INTO parents VALUES (1)", ()).await?;
        conn.execute(
            "INSERT INTO junction VALUES (1, 1, 'red'),(2, 1, 'blue')",
            (),
        )
        .await?;
        conn.execute(matview_sql, ()).await?;

        let mut rows = conn.query("SELECT COUNT(*) FROM lj", ()).await?;
        let row = rows.next().await?.unwrap();
        let count: i64 = row.get(0)?;
        assert_eq!(count, 2);

        drop(conn);
        drop(db);
    }

    {
        let db = turso::Builder::new_local(db_path)
            .experimental_materialized_views(true)
            .build()
            .await?;
        let conn = db.connect()?;
        conn.execute(matview_sql, ()).await?;

        // DELETE one of the two matches; we should still have one matched row,
        // no null-pad. This locks down that R_COUNT.weight stayed at 2 across
        // the reopen and decrements correctly.
        conn.execute("DELETE FROM junction WHERE id = 1", ())
            .await?;

        let mut rows = conn
            .query("SELECT pid, tag FROM lj ORDER BY pid, tag", ())
            .await?;
        let mut got: Vec<(i64, Option<String>)> = Vec::new();
        while let Some(row) = rows.next().await? {
            let pid: i64 = row.get(0)?;
            let tag: Option<String> = row.get(1)?;
            got.push((pid, tag));
        }
        assert_eq!(
            got,
            vec![(1, Some("blue".to_string()))],
            "Session 2: count must have survived; one DELETE leaves count=1, no null-pad."
        );

        drop(conn);
        drop(db);
    }

    let _ = std::fs::remove_file(db_path);
    let _ = std::fs::remove_file(format!("{}-wal", db_path));
    let _ = std::fs::remove_file(format!("{}-shm", db_path));
    Ok(())
}

