# Speed

- **Parallel connections** (`NNTP_CONNECTIONS`, default 8): header batches are fetched on several connections at once
  and ahead of time, while the previous batch is being saved. This runs across groups: the next groups' `GROUP` and
  `XOVER` requests are already on the wire while the current one is saved, so thousands of small groups don't each
  wait for their own round trips. Keep it below your provider's connection limit
  (and leave room for your downloader).
- **Compressed headers** (`NNTP_COMPRESS=1`): providers that support `XFEATURE COMPRESS GZIP` (Highwinds/Giganews
  based ones, among others) send headers zlib-compressed, usually 5-10x less data. Others are detected and read as plain text.
- **SQLite in WAL mode**: the scanner writes while the web UI keeps reading, and commits are much cheaper.
- **Releases during long pulls**: every `POSTPROCESS_EVERY` seconds (default 300), so new spots show up without
  waiting for the last group. NFOs are fetched in parallel. Metadata lookups run on a separate thread and never
  stop the pull (before, a pull stood still for minutes while TVmaze's 2 requests/s limit was waited out, and the
  provider dropped the idle connections in the meantime).
- **Bulk inserts**: new collections (nearly every post in obfuscated groups) are written with one bulk `INSERT` per batch.
- **Self-healing connections**: idle connections are checked before reuse and dead ones replaced; slow header ranges
  are split instead of failing the group.
- **Metadata**: titles that already have metadata (earlier episodes) are copied without a web lookup, lookups are cached
  for 12 hours, and run in parallel (`ENRICH_WORKERS`) within TVmaze's and TMDB's rate limits.

On a test server with 0.4 s latency per 10,000 headers: 18,000 headers/s before, 56,000 headers/s with 8 connections.
Simulated pull of 300 mixed-size groups (40 ms round trip, 16 connections): 11,700 headers/s before the cross-group
pipeline, 38,000 headers/s after. Past that the limit is CPU (parsing + saving run in one Python process), not your line.

## Searching the web interface

With millions of releases, the web interface stays quick because:

- **A word index** (SQLite FTS5, like Spotweb's full-text search) answers searches. Before, a search read every
  release (`LIKE '%word%'`), and with a release's whole part list stored in its row that took 20-40 seconds on a big
  database. A word matches whole words and words starting with it: `matr` finds *Matrix*, `atrix` does not.
  On an existing database the index is built once in the background at start, in chunks so the scanner keeps going;
  until it is done, search works the old way. Postgres/MariaDB keep the old search.
- **Counts stop at 10,000** (shown as *10,000+*); counting every match was most of the time of each list. The total and
  the category counts in the sidebar are counted once a minute.
- **Sorting** by size, grabs and rating uses indexes; a category holding most releases (often *Other*) is read in date
  order instead of being sorted as a whole.

On a test database of 500,000 releases: a search without matches 699 ms → 6 ms, sorting by size 496 ms → 8 ms,
the *Other* category 1,979 ms → 13 ms. On a database on a busy disk (a scanner writing at the same time) the old
numbers were 20-40 seconds and more.
