# 0006 — In-memory search with explicit Polish folding, not FTS5

Status: Accepted (2026-11-15)

## Context
Search by songbook number, title or lyric fragment must ignore Polish diacritics. `ł` (U+0142)
has no Unicode canonical decomposition, so NFD-based folding (and SQLite FTS5
`remove_diacritics`) does not turn it into `l`.

## Decision
`sursum-core::search` keeps an in-memory index of normalized text (NFKD, strip combining marks,
lowercase, explicit table `ł→l`, `đ→d`, `ø→o`, `ß→ss`, `æ→ae`, `œ→oe`, …) with simple ranking
(exact number > title prefix > word prefix > first line > phrase > all words).

## Consequences
Pure, testable code without FTS schema. A few thousand songs fit easily in memory; target
p95 < 30 ms on the Pi for 5000 songs. FTS5 stays an option if libraries grow.

Measured with `search_speed_with_5000_songs` (5000 synthetic songs of 40 lines, six queries that
cover every rank path; release build, laptop with an Intel Core Ultra 7 258V, busy with other builds,
so rough; 2026-11-30): mean ≈ 5 ms, p95 ≈ 9 ms per query. ⚠ Not yet measured on the Pi.
