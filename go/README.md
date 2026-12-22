# nzbforge in Go (first stage)

The indexer core and the Newznab API, rewritten in Go. It reads and writes the same SQLite tables as the Python
version in [`backend/`](../backend), which this does not change or replace.

## What works

| Part | State |
|---|---|
| Header scanning (NNTP, TLS, compressed XOVER, parallel connections) | yes |
| Building releases, classifying them, NZB download | yes |
| Newznab API: `caps`, `search`, `tvsearch`, `movie`, `details`, `get` | yes |
| API key and IP allowlist | yes |
| Spotnet | no: a spot whose NZB was never fetched can't be downloaded |
| Web UI and its API, single sign-on | no |
| Posters and metadata, NFO files | no |
| Cleanup and retention | no: the database only grows |
| `INITIAL_DAYS`, catch-up, skipping stale or junk groups | no (`INITIAL_ARTICLES` works) |
| PostgreSQL, MariaDB | no: SQLite only |

## Run it

```bash
docker build -t nzbforge-go go
docker run -d --name nzbforge-go -p 8000:8000 -v nzbforge-go:/data \
  -e NNTP_HOST=news.example.com -e NNTP_USER=me -e NNTP_PASS=secret nzbforge-go
docker logs nzbforge-go                                    # shows the generated admin API key
docker exec nzbforge-go nzbforge add-group alt.binaries.example
```

Or from `go/`, with Go 1.26 or newer and a C compiler. The `sqlite_fts5` tag is required:

```bash
go mod tidy
go build -tags sqlite_fts5 ./cmd/nzbforge
./nzbforge serve            # also: scan [--once], add-group NAME...
```

## Using an existing database

Use a **copy** of a database made by the current Python version, and don't point both scanners at the same file.
Users, API keys, groups and releases carry over. The listen address is `LISTEN` (default `:8000`).

## Settings

Same names and defaults as the Python version: `DATABASE_URL` (SQLite), `ADMIN_KEY`, `NNTP_HOST`, `NNTP_PORT`,
`NNTP_USER`, `NNTP_PASS`, `NNTP_SSL`, `NNTP_COMPRESS`, `NNTP_CONNECTIONS`, `NNTP_CONNECT_TIMEOUT`, `NNTP_TIMEOUT`,
`SCANNER`, `SCAN_INTERVAL`, `SCAN_BATCH`, `INITIAL_ARTICLES`, `MIN_COMPLETION`, `EXPIRE_DAYS`,
`EXPIRE_BEHIND_HOURS`, `COLLECTION_MAX_DAYS`, `IMPORT_ADULT`, `NZBFORGE_API_ALLOWED_IPS`,
`NZBFORGE_API_TRUST_PROXY`.
