# Bug: `json_group_array multiset went negative` after MatchCounter fix

## Summary

`AggregateOperator::process_row` panics in `aggregate_operator.rs:1470`:

```
json_group_array multiset went negative for col 3 val Text(...) — delta
consolidation invariant violated
```

The aggregator maintains a `(value -> count)` multiset for each
`json_group_array(...)` column. When a delete delta arrives for a value
the aggregator never inserted, the count goes below zero and the
assertion fires.

## Discovered by

The `test_match_counter_uninitialized_dual_left_cdc_burst` test (now
`#[ignore]`'d). With the MatchCounter I/O re-entry bug fixed, the LEFT
JOIN now emits the *correct* delta sequence to the downstream
aggregator — and this surfaces a previously-masked invariant break in
`json_group_array`.

## Trigger shape

- LEFT OUTER JOIN matview with `json_group_array(...)` aggregation
- File-backed DB
- Burst of `DELETE`s on the R-side junction table that drives the
  per-key R_COUNT across zero (the same trigger that originally fired
  the MatchCounter panic)
- The matview must have rows that toggle between matched and
  null-padded LEFT JOIN states

## Hypothesis

When a key transitions from "has matches" to "has no matches", the
LEFT JOIN emits a delete for the previously-emitted matched row(s) and
inserts a null-padded row. The `json_group_array` aggregator sees a
delete for a tag value (e.g. `'extra'`) that originated from an L row
whose tag column was already at count 0 in the aggregator's multiset.

This is likely a delta-consolidation issue: the aggregator's view of
the multiset diverges from what the upstream LEFT JOIN believes is
in-flight. Could be a mismatch between Phase B (`EmitRTransitions`,
emits null-pads from existing L_PRESENCE rows when R_COUNT crosses
zero) and the aggregator's expectation that those rows already had
their tag values aggregated.

## Reproducer

`tests/integration/query_processing/test_match_counter_uninitialized_repro.rs::
test_match_counter_uninitialized_dual_left_cdc_burst` (currently
`#[ignore]`'d). To trigger, remove the `#[ignore]` attribute and run
that test.

## Suggested investigation path

1. Add `tracing::debug!` to the LEFT JOIN delta emission and the
   aggregator's multiset updates to see exactly which value goes
   negative and what delta caused it.
2. Compare with the equivalent SQLite VIEW result to see what the
   aggregator's expected multiset state should be at that point.
3. Likely either:
   - `MatchCounterOperator` is double-emitting a delete (Phase B + Phase C)
   - Or the aggregator is missing an insert that should have been
     processed earlier.

## Related

- Original bug: `match_counter_uninitialized.md` (FIXED in this branch)
- LEFT JOIN matviews use `MatchCounter ⊎ Inner ⨉ MergeOperator(UnionMode::All)`
