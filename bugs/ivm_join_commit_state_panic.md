# Bug: "Invalid join commit state" panic in IVM with multiple materialized views

## Summary

When multiple materialized views with JOINs exist and CDC callbacks are active, inserting data can trigger a panic with "Invalid join commit state" in the JoinOperator during IVM (Incremental View Maintenance).

## Stack Trace

```
thread 'tokio-runtime-worker' panicked at core/incremental/join_operator.rs:730:21:
Invalid join commit state
stack backtrace:
   ...
   2: <turso_core::incremental::join_operator::JoinOperator as turso_core::incremental::operator::IncrementalOperator>::commit
   3: turso_core::incremental::compiler::DbspNode::process_node
   4: turso_core::incremental::compiler::DbspCircuit::execute_node
   ...
   7: turso_core::incremental::compiler::DbspCircuit::commit
   8: turso_core::incremental::view::IncrementalView::merge_delta
   9: turso_core::vdbe::Program::apply_view_deltas
  10: turso_core::vdbe::Program::commit_txn
```

Sometimes preceded by:
```
assertion failed: self.current_page >= 0
```
at `core/storage/btree.rs:6373`

## Root Cause Analysis

The panic originates from the state machine pattern in `join_operator.rs`:

```rust
// Line 607
let mut state = std::mem::replace(&mut self.commit_state, JoinCommitState::Invalid);
match &mut state {
    // ... process state ...
    JoinCommitState::Invalid => {
        panic!("Invalid join commit state");  // Line 730
    }
}
```

If an error/panic occurs during state processing (e.g., btree cursor assertion failure), the `commit_state` remains `Invalid`. On subsequent calls or retries, it hits the Invalid branch and panics.

The underlying issue appears to be in the btree cursor state becoming corrupted (`current_page < 0`), which then cascades into the JoinOperator state corruption.

## Reproduction Steps

### Minimal SQL Schema

```sql
-- Table 1: navigation_history
CREATE TABLE navigation_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    region TEXT NOT NULL,
    block_id TEXT,
    timestamp TEXT DEFAULT (datetime('now'))
);

-- Table 2: navigation_cursor
CREATE TABLE navigation_cursor (
    region TEXT PRIMARY KEY,
    history_id INTEGER REFERENCES navigation_history(id)
);

-- Initialize cursor
INSERT INTO navigation_cursor (region, history_id) VALUES ('main', NULL);

-- Materialized view WITH JOIN
CREATE MATERIALIZED VIEW current_focus AS
SELECT nc.region, nh.block_id, nh.timestamp
FROM navigation_cursor nc
JOIN navigation_history nh ON nc.history_id = nh.id;

-- Table 3: blocks
CREATE TABLE blocks (
    id TEXT PRIMARY KEY,
    parent_id TEXT NOT NULL,
    content TEXT DEFAULT ''
);

-- Materialized view with recursive CTE and JOIN
CREATE MATERIALIZED VIEW blocks_with_paths AS
WITH RECURSIVE paths AS (
    SELECT id, parent_id, content, '/' || id as path
    FROM blocks
    WHERE parent_id LIKE 'holon-doc://%'

    UNION ALL

    SELECT b.id, b.parent_id, b.content, p.path || '/' || b.id as path
    FROM blocks b
    INNER JOIN paths p ON b.parent_id = p.id
)
SELECT * FROM paths;
```

### Trigger Sequence

```sql
-- 1. Insert initial data
INSERT INTO blocks (id, parent_id, content) VALUES ('root-1', 'holon-doc://test.org', 'Root');
INSERT INTO blocks (id, parent_id, content) VALUES ('child-1', 'root-1', 'Child');

-- 2. Set up navigation (populates the JOIN view)
INSERT INTO navigation_history (region, block_id) VALUES ('main', 'root-1');
UPDATE navigation_cursor SET history_id = 1 WHERE region = 'main';

-- 3. Query navigation (triggers the bug)
SELECT history_id FROM navigation_cursor WHERE region = 'main';
```

### Rust Reproducer

See `examples/turso_ivm_recursive_cte_join_repro.rs` for a complete Rust reproducer.

Run with:
```bash
cargo run --example turso_ivm_recursive_cte_join_repro
```

## Conditions

The bug appears to require:
1. Multiple materialized views with JOINs
2. At least one recursive CTE materialized view with INNER JOIN
3. CDC callbacks active via `set_view_change_callback()`
4. Sequential operations that modify base tables

## Potential Fix

The `JoinCommitState::Invalid` pattern could be made more resilient:

1. Instead of panicking on `Invalid`, restore to `Idle` state and retry
2. Or use `Option<JoinCommitState>` with `take()` instead of `mem::replace` with Invalid sentinel
3. Fix the underlying btree cursor state corruption that triggers the cascade

## Environment

- Turso version: (local build from main branch)
- OS: macOS Darwin 25.3.0
- Reproduction rate: Consistent when conditions are met
