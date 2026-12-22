# Maintenance

nzbforge keeps its database in check with a daily maintenance round (at `MAINTENANCE_AT`, default 04:30 server
time), like Spottarr's cleanup job:

1. **Retention** (`RETENTION_DAYS`): releases posted longer ago are deleted, 10,000 at a time, so the scanner
   keeps going in between. Spotnet comments of that age and reports of deleted spots go too.
2. **Junk** (`SKIP_OBFUSCATED=1`): releases whose whole name is a random string, such as
   `5210df1a68b45a897c91a71c6678a8ab`, are deleted, and no new ones are made. Sonarr, Radarr and search can't find
   them, and each one carries its whole part list. Spots are never touched.
3. **Database tidying** (SQLite): `ANALYZE`/`PRAGMA optimize`, a WAL checkpoint, and freed space given back to the
   disk. Databases created by this version do that a bit every day (`auto_vacuum=INCREMENTAL`). An older database
   only shrinks with a full `VACUUM`, which needs about the database's size in free disk and blocks writes while
   it runs; set `MAINTENANCE_VACUUM=1` to let maintenance do that when there is room. If there isn't, the log says
   how much it would free.

Run it now from the Admin API or the command line:

```bash
php artisan nzbforge:cleanup                    # retention, junk, tidying
php artisan nzbforge:reindex                    # current parser over existing releases
php artisan nzbforge:reindex --since 2026-11-01 --category 7000
```

API (admin key): `POST /web/maintenance/cleanup`, `POST /web/maintenance/reindex?since=…&category=…`,
`GET /web/maintenance` for what's running, the last result, and how many releases are past the retention.

## Reindex

After a parser improvement only new releases benefit. **Reindex** (from Spottarr) runs the current parser over
existing ones: category, season/episode, title/year and the Spotweb details (resolution, source, language).
Releases whose title changes get a fresh metadata lookup. Spots keep the category Spotnet gave them.

## A database that outgrew its disk

1. Set `COLLECTION_MAX_DAYS=3`, `SKIP_OBFUSCATED=1` and a `RETENTION_DAYS`, and let a few maintenance rounds run
   (or `php artisan nzbforge:cleanup`). The space inside the file is then reused, so it stops growing.
2. To make the file itself smaller, it needs a `VACUUM`. With too little free disk, copy it compacted to another
   disk: `sqlite3 /data/nzbforge.db "VACUUM INTO '/other/disk/nzbforge.db'"` with nzbforge stopped, then put the
   copy back in place.
3. Or start fresh: a new database with `INITIAL_DAYS=7` and the group filters is back to a useful index in hours.
