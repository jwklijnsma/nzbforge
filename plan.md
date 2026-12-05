# Plan: a better nzbforge, with lessons from Spottarr

*December 2026. Based on nzbforge `main` (up to PR #53) and Spottarr's code and README (commit of 22 Nov 2026).*

## Where we are

nzbforge does more than Spottarr: it indexes alt.binaries groups itself, reads Spotnet (spots, NZBs, comments,
spam reports), has a Spotweb-style web interface, fetches metadata (TVmaze, Cinemeta, TMDB) and sends NZBs to
NZBGet/SABnzbd. The cost shows on node04:

| Measured on node04 (4–5 Dec) | Value |
|---|---|
| Database | 133 GB on a 148 GB disk (93% full), write-ahead log 4.3 GB |
| Collections created since the backfill started | 168 million, for 2.37 million releases |
| Releases in *Other*, mostly random (obfuscated) hex names | 2.07 million of 2.36 million |
| RAM of the container / nzbforge process | 6.5 GB / 1.6 GB |
| Pull speed | ~33,000 headers/s, limited by disk reads, not CPU or line |

Spottarr reads **only Spotnet**, and keeps that small: a start date found by binary search, a retention that
deletes old spots, a cleanup job that runs `VACUUM`/`ANALYZE`, a 200 MB memory limit, and maintenance endpoints
to re-parse or re-read spots. nzbforge already has the date start (`INITIAL_DAYS`, `SPOTNET_DAYS`,
`CATCH_UP_DAYS`) and full-text search (#50). The rest below is what to take over, plus what node04 showed.

## What to take from Spottarr

| Spottarr | nzbforge today | Take over as |
|---|---|---|
| `RETENTIONDAYS`: old spots are deleted | releases are never deleted | Phase 1: `RETENTION_DAYS` |
| Cleanup job with `VACUUM` + `ANALYZE` | none | Phase 1: maintenance job |
| `IMPORTADULTCONTENT=false` skips adult spots | everything is imported | Phase 2: `IMPORT_ADULT` |
| Spotnet-only, so a small database | binaries + Spotnet | Phase 2: a Spotnet-first profile |
| Reindex: parse titles again after a parser change | only new releases get the new parser | Phase 3: reindex |
| Reimport: read a spot from Usenet again | none | Phase 3: reimport for spots |
| Separate admin API key, OpenAPI docs at `/scalar` | one key per user; FastAPI docs at `/docs` | Phase 3: admin API documented |
| 200 MB memory limit | 1.6 GB | Phase 4: memory budget |
| Postgres (experimental) | SQLite, Postgres possible | Phase 4: Postgres for big installs |

Not to take over: Spottarr's Newznab API is open without a key by default (nzbforge always asks for one), and
Spottarr leaves browsing to the *arr apps (nzbforge's web interface is one of its strengths).

## Phase 1 — Disk and retention (first: node04 is at 93%)

**1.1 `RETENTION_DAYS` for releases** (default `0` = keep everything)
- A cleanup round deletes releases whose posting date is older than the retention, in chunks of 10,000, with
  their full-text index entries (the delete trigger does that) and grabs history.
- Also a cap on collections: `COLLECTION_MAX_DAYS` drops any collection older than that, complete or not, so
  the table can never grow unbounded again.
- Done when: with `RETENTION_DAYS=90` on a test database of 500,000 releases, the cleanup deletes the old ones in
  under a minute without blocking the scanner for more than a few seconds at a time.

**1.2 Drop junk releases** (`SKIP_OBFUSCATED=1`)
- Releases named only with a random hex string, without an NFO, par2 or Spotnet title to give them a real name,
  can't be found by Sonarr/Radarr or by searching. Don't create them, or keep them for `OBFUSCATED_DAYS` (e.g. 3)
  so a later NFO/par2 rename still has a chance.
- On node04 most of the 2.07 million *Other* releases look like this, each with its whole part list.
- Done when: a test group with obfuscated posts gives no *Other* releases with hex names, and posts that get a
  real name from their NFO still do.

**1.3 Maintenance job** (like Spottarr's `CleanUpSpotsJob`), daily at `MAINTENANCE_AT` (default 04:30)
- `PRAGMA optimize` and `ANALYZE` (with `analysis_limit`), a WAL checkpoint with truncate.
- New databases are created with `auto_vacuum=INCREMENTAL`; the job then runs `PRAGMA incremental_vacuum(N)` to
  give freed pages back to the disk a bit at a time.
- Full `VACUUM` only when there is enough free disk (it needs about the database's size again); otherwise log
  how much space it would free and why it is skipped.
- Done when: after deleting half the releases of a test database, the file shrinks within a few maintenance runs.

**1.4 Rescue node04** (one-off, after 1.1–1.3 are released)
1. Set `COLLECTION_MAX_DAYS=3`, `SKIP_OBFUSCATED=1`, `RETENTION_DAYS=` (your choice, e.g. 180).
2. Let cleanup run until the collections table is small (watch the `finalize:` log lines).
3. Free the space: `VACUUM INTO` a database on another disk with room (NFS or a fresh volume), stop nzbforge, swap
   the files, start. Or start over with a fresh database and `INITIAL_DAYS=7`: with the filters, catch-up and
   Spotnet that is back to a usable index within hours.
- Done when: the database is under 30 GB and the disk under 50%.

## Phase 2 — A Spotnet-first profile (Spotweb-like and light)

**2.1 `PROFILE=spotnet`**: one setting that means Spotnet on, binary groups off, `SPOTNET_DAYS=365`,
retention 365 days. That's the Spottarr/Spotweb footprint (one group, a few GB) with nzbforge's interface,
comments, spam reports and metadata. `PROFILE=full` is today's behaviour; individual settings still override.

**2.2 `IMPORT_ADULT`** (default `1` to keep today's behaviour): `0` skips adult spots and the 6000 category
when building releases, like Spottarr's `IMPORTADULTCONTENT=false`.

**2.3 Spotnet spots first in search**: when a Spotnet spot and an alt.binaries release are the same release, show
one result with the spot's title, description, image and comments, and the binary release's NZB as a fallback.

- Done when: a fresh install with `PROFILE=spotnet` imports 30 days of spots in minutes, uses under 300 MB RAM
  and under 5 GB of disk.

## Phase 3 — Maintenance tools (from Spottarr's reindex/reimport)

**3.1 Reindex**: `python -m app.cli reindex [--since DATE] [--category N]` and an admin endpoint. It runs the
current parser (title, year, season/episode, category, resolution, source, language) over existing releases in
chunks, and marks them for a fresh metadata lookup. Needed after every parser improvement; today only new
releases benefit.

**3.2 Reimport a spot**: read one spot again from Usenet (Spottarr: one request per spot), e.g. when the full
spot or its image failed the first time. Admin page button and CLI.

**3.3 Admin API, documented**: the admin endpoints (groups, import, reindex, reimport, jobs, maintenance) only for
admin keys, listed in FastAPI's OpenAPI page at `/docs`, which is itself only shown to admins.

- Done when: changing a parser rule and running `reindex` updates the category of existing releases, with a test.

## Phase 4 — Resources and scale

**4.1 Memory budget**: Spottarr runs in 200 MB; nzbforge used 1.6 GB. Limit what's in flight
(`connections × 2` batches of `SCAN_BATCH` headers), cap the in-memory caches (metadata, dates, base names), and
show the process's memory on the Stats page. Target: under 500 MB with the default settings.

**4.2 Postgres for big installs**: indexing thousands of groups means hundreds of millions of rows, which is past
what SQLite on one disk does comfortably. Make Postgres a tested option (CI runs the tests on both), with full-text
search via `tsvector` (as Spottarr does on Postgres), and a `python -m app.cli migrate-to-postgres` that copies an
existing SQLite database.

**4.3 Scheduling**: Spottarr runs import and cleanup on cron schedules. nzbforge's intervals are fine for the pull;
add `MAINTENANCE_AT` (1.3) and optionally `SCAN_HOURS` (e.g. `1-7`) to pull only at night.

## Phase 5 — Keep what makes nzbforge better

These stay, and get small improvements rather than rewrites: the web interface (Spotweb-style browsing, filters,
admin), Spotnet comments and spam reports (Spottarr has settings for them but doesn't import them yet), metadata
(TVmaze/Cinemeta/TMDB), **Send** to NZBGet/SABnzbd, users with their own API keys, and the group filters
(popular groups, dead/junk groups, date start, catch-up).

## Order and size

| # | Work | Size | Why this order |
|---|---|---|---|
| 1 | 1.1 retention + collection cap | M | node04 disk |
| 2 | 1.2 skip obfuscated junk | M | most of node04's releases |
| 3 | 1.3 maintenance job | S | gives space back |
| 4 | 1.4 rescue node04 | S (one-off) | needs 1–3 |
| 5 | 2.1 + 2.2 Spotnet profile, adult toggle | S | the light, Spotweb-like setup |
| 6 | 3.1 reindex | M | every parser fix pays off for old releases |
| 7 | 4.1 memory budget | M | |
| 8 | 3.2 + 3.3 reimport, admin API | S | |
| 9 | 2.3 spot + binary merged results | M | |
| 10 | 4.2 Postgres as first-class option | L | only if binary indexing at node04's scale stays |
| 11 | 4.3 scan hours | S | |

Each item is one PR with tests and docs, merged once CI is green, and released to node04 by the image's
automatic update.

## Decisions for you

- **Retention on node04**: how many days of releases to keep (Spottarr's example is 365; 90–180 is plenty for
  Sonarr/Radarr).
- **Binary indexing**: keep indexing alt.binaries (then Phase 4.2 matters), or go Spotnet-first with only the
  popular groups next to it.
- **Rescue route for node04**: `VACUUM INTO` another disk and keep the index, or start a fresh database.
