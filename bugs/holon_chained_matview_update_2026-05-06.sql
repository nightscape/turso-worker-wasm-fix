-- Chained-matview UPDATE preflight (regression test for the
-- MatchCounter I/O re-entry fix in commit b17265d3).
--
-- Holon split_block hits this shape: UPDATE block_raw.content for an
-- existing row, where block_raw is the source of a dual-LEFT-OUTER +
-- json_group_array + GROUP BY matview (block_mv), and a second matview
-- (focus_roots) JOINs block_mv against an unrelated table.
--
-- Status: as of 2026-05-06 this passes on @ (b17265d3) and FAILS
-- functionally on holon's then-pinned 81cef68c (manifests as
-- "MatchCounterOperator::eval called with Uninitialized state" which
-- the holon TursoBackend actor swallows via catch_unwind, leaving
-- the IVM state corrupt; downstream symptom is rows disappearing
-- from focus_roots — see holon memory note
-- pbt_focus_roots_split_block_ivm_drop.md).
--
-- Run with:  tursodb --experimental-views /tmp/holon_split_repro.db
--   < bugs/holon_chained_matview_update_2026-05-06.sql

CREATE TABLE block_raw (
  id TEXT PRIMARY KEY,
  parent_id TEXT,
  content TEXT NOT NULL DEFAULT '',
  sort_key TEXT NOT NULL DEFAULT 'A0'
);
CREATE TABLE block_tags (
  block_id TEXT NOT NULL,
  tag      TEXT NOT NULL,
  PRIMARY KEY (block_id, tag)
);
CREATE TABLE task_blockers (
  blocked_id TEXT NOT NULL,
  blocker_id TEXT NOT NULL,
  PRIMARY KEY (blocked_id, blocker_id)
);
CREATE TABLE nav (region TEXT NOT NULL, doc_id TEXT NOT NULL, PRIMARY KEY (region));

INSERT INTO block_raw (id, parent_id, content, sort_key) VALUES
  ('block:doc', '',          'Doc',      'A0'),
  ('block:1-4', 'block:doc', 'aaaa',     'B0'),
  ('block:tay', 'block:doc', 'tau yota', 'C0');
INSERT INTO block_tags (block_id, tag) VALUES ('block:1-4', 'urgent');
INSERT INTO nav (region, doc_id) VALUES ('main', 'block:doc');

-- L1: holon's `block` matview shape (the case2b_two_left_agg from
-- holon_block_hydration_repro.sql, with sort_key projected).
CREATE MATERIALIZED VIEW block_mv AS
SELECT b.id, b.parent_id, b.content, b.sort_key,
  COALESCE(json_group_array(bt.tag)        FILTER (WHERE bt.tag        IS NOT NULL), '[]') AS tags,
  COALESCE(json_group_array(tb.blocker_id) FILTER (WHERE tb.blocker_id IS NOT NULL), '[]') AS blocked_by
FROM block_raw b
LEFT OUTER JOIN block_tags    bt ON bt.block_id   = b.id
LEFT OUTER JOIN task_blockers tb ON tb.blocked_id = b.id
GROUP BY b.id, b.parent_id, b.content, b.sort_key;

-- L2: holon's focus_roots matview shape (matview JOIN base table).
CREATE MATERIALIZED VIEW focus_roots AS
SELECT n.region, b.id AS root_id
FROM nav n
JOIN block_mv b ON b.parent_id = n.doc_id;

SELECT '--- INITIAL focus_roots (expect 2 rows: 1-4, tay) ---' AS marker;
SELECT region, root_id FROM focus_roots ORDER BY root_id;

-- Repeated split_block shape: each split = INSERT new + UPDATE original.
-- Mirrors the holon PBT chain (4 SplitBlocks that produced the
-- focus_roots row drop on the pinned commit).
INSERT INTO block_raw (id, parent_id, content, sort_key) VALUES ('block:s1', 'block:doc', 'aaa', 'B5');
UPDATE block_raw SET content = 'a' WHERE id = 'block:1-4';

SELECT '--- After SPLIT #1 (expect 3 rows incl. block:1-4) ---' AS marker;
SELECT region, root_id FROM focus_roots ORDER BY root_id;

INSERT INTO block_raw (id, parent_id, content, sort_key) VALUES ('block:s2', 'block:doc', 'a', 'B7');
UPDATE block_raw SET content = '' WHERE id = 'block:1-4';

SELECT '--- After SPLIT #2 (expect 4 rows incl. block:1-4) ---' AS marker;
SELECT region, root_id FROM focus_roots ORDER BY root_id;

INSERT INTO block_raw (id, parent_id, content, sort_key) VALUES ('block:s3', 'block:doc', 'aa', 'B6');
UPDATE block_raw SET content = '' WHERE id = 'block:s1';

SELECT '--- After SPLIT #3 (expect 5 rows incl. block:1-4 and block:s1) ---' AS marker;
SELECT region, root_id FROM focus_roots ORDER BY root_id;

INSERT INTO block_raw (id, parent_id, content, sort_key) VALUES ('block:s4', 'block:doc', 'final', 'B8');
UPDATE block_raw SET content = 'fff' WHERE id = 'block:1-4';

SELECT '--- After SPLIT #4 (expect 6 rows: 1-4, tay, s1, s2, s3, s4) ---' AS marker;
SELECT region, root_id FROM focus_roots ORDER BY root_id;
