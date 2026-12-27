# Configuration

All settings are environment variables. Put them in `.env` (manual install) or in the env file the Podman
unit reads (`~/.config/nzbforge/nzbforge.env` rootless, `/etc/nzbforge/nzbforge.env` rootful), one `KEY=value` per line.
In the Podman env file, don't put quotes or comments after a value. After a change, restart nzbforge
(`systemctl --user restart nzbforge`, or without `--user` for rootful).

## General
| Option | Default | What it does |
|---|---|---|
| `DATABASE_URL` | `sqlite:///nzbforge.db` (container: `sqlite:////data/nzbforge.db`) | The SQLite database, see [Database](database.md). |
| `ADMIN_KEY` | random | API key of the `admin` user. Only used on the very first start, when there are no users yet. At least 12 characters, and not the `change-me...` placeholder of the example files (the app refuses to start with that). A key you set yourself is not written to the log; a generated one is printed once. Changing it later has no effect: to get a new key for a user run `nzbforge rotate-key NAME` ([Command line](cli.md)). |
| `SCANNER` | `auto` | Header scanner inside the web process. `auto`: on when `NNTP_HOST` is set. `1`: always on. `0`: off (pulling by hand from the Admin tab still works). |
| `LOW_MEMORY` | `auto` | `1`: use as little memory as possible, for a small computer (about 57 MB instead of 165 MB in our test). `auto`: on when the computer or container has 1 GB or less. `0`: off. See [below](#running-on-a-small-computer). |
| `DB_CACHE_MB` | `32` | Memory SQLite may use as a cache, for each database connection (at most 10 of them, see `DB_MAX_CONNECTIONS`). |

## Running on a small computer
In the test below nzbforge did all its work inside a hard limit of 100 MB, so a small computer is enough. With `LOW_MEMORY=1` (or by itself, on
a computer or container with 1 GB or less) these defaults change. A setting you set yourself always wins, so
**remove these lines from your env file** if they are there:

| Option | Normally | Low memory |
|---|---|---|
| `NNTP_CONNECTIONS` | `8` | `2` |
| `SCAN_BATCH` | `10000` | `2000` |
| `NNTP_MAX_RESPONSE_MB` | `512` | `32` |
| `NFO_PER_PASS` | `100` | `25` |
| `ENRICH_PER_PASS` | `1000` | `200` |
| `ENRICH_WORKERS` | `8` | `2` |
| `DB_CACHE_MB` | `32` | `4` |
| `DB_MAX_CONNECTIONS` | `10` | `3` |
| `NZB_MAX_SEGMENTS` | `1000000` | `250000` |

Large sorts also go to a temporary file instead of memory. With a slow connection to your news server a pull takes longer,
because fewer headers are asked for at the same time.

Measured with 510,000 headers (29,145 releases, some of 15,000 parts), then four lists of 100 releases opened at once:

| | After the pull | With the lists open |
|---|---|---|
| Before | 172 MB | 827 MB |
| Now | about 145 MB | 165 MB |
| Now, `LOW_MEMORY=1` | 57 MB | 57 MB |

While it waits for the next pull it uses about 22 MB and practically no processor time. To make sure it never takes more than
you want to give it, set a limit on the container, for example `PodmanArgs=--memory=192m` under `[Container]` in the
Podman unit, or `docker run --memory=192m`. With such a limit, `LOW_MEMORY=auto` switches itself on.

## Usenet server
| Option | Default | What it does |
|---|---|---|
| `NNTP_HOST` | – | Your provider's news server, e.g. `news.example.com`. Without it nothing is pulled. |
| `NNTP_PORT` | `563` | Port. Usually 563 with SSL, 119 without. |
| `NNTP_SSL` | `1` | `1` = SSL/TLS, `0` = plain text. |
| `NNTP_USER` / `NNTP_PASS` | – | Your provider login. |
| `NNTP_CONNECTIONS` | `8` | Parallel connections for headers and NFOs. Keep the total of nzbforge **plus your downloader** under your provider's connection limit. |
| `NNTP_TIMEOUT` | `60` | Seconds a connection may stay silent before the request is retried on a fresh connection. A header range that times out twice is fetched again in smaller pieces. |
| `NNTP_RETRIES` | `4` | Tries per request before a group is skipped for this pull. From the third try on, a brand-new connection is used. |
| `NNTP_MAX_RESPONSE_MB` | `512` | Most one NNTP reply may take in memory, after decompression. A larger reply (a hostile or broken server) is dropped and not retried. Raise it only if you set `SCAN_BATCH` far above the default. |
| `NNTP_IDLE_CHECK` | `20` | A connection that sat idle this many seconds is checked (`DATE`) before reuse; providers close idle connections, and reusing a dead one gave `EOFError: connection closed`. |
| `NNTP_CONNECT_TIMEOUT` | `30` | Seconds to connect and get the server's greeting. A refused connection (e.g. *502 too many connections*) makes nzbforge continue with the connections it already has. |
| `NNTP_COMPRESS` | `1` | Ask for compressed headers (`XFEATURE COMPRESS GZIP`). Providers without it are detected automatically, and if compressed replies can't be decoded it is switched off for the rest of the pull (a dropped connection or timeout doesn't count). Set `0` to switch it off. |

## Scanning
| Option | Default | What it does |
|---|---|---|
| `SCAN_INTERVAL` | `300` | Seconds between automatic pulls. "Pull now" in the Admin tab doesn't wait for this. |
| `INITIAL_ARTICLES` | `200000` | How far back to start in a group that has never been pulled (number of headers). Lower it (e.g. `20000`) when you import many groups. |
| `INITIAL_DAYS` | `0` | Like Spotweb's *retrieve newer than*: a group never pulled starts at its first article of this many days ago (e.g. `7`), found with about 20 tiny requests (a binary search on article numbers) instead of reading millions of headers. With `INITIAL_ARTICLES` as well, the nearer start wins. `0` = off. |
| `CATCH_UP_DAYS` | `0` | A group already pulled but far behind (its next header older than this many days, and at least 100,000 headers to go) jumps ahead to that date instead of reading everything it missed, as Spotweb keeps only its retention. The headers in between are not read. `0` = off. |
| `SCAN_BATCH` | `10000` | Headers per XOVER request. |
| `POSTPROCESS_EVERY` | `300` | During long pulls, build releases and fetch NFOs every N seconds, so new spots appear before the pull is done. |
| `ENRICH_EVERY` | `60` | During a pull, metadata (TVmaze/TMDB/Cinemeta) is looked up on its own thread every N seconds, so the rate-limited lookups never pause the header download. |
| `MIN_COMPLETION` | `0.90` | A post becomes a release when it is complete, or at least this complete (0-1) and has had no new parts for 2 hours. |
| `EXPIRE_DAYS` | `3` | Unfinished posts older than this are dropped. |
| `NFO_PER_PASS` | `100` | NFO files downloaded per processing round. |
| `SKIP_STALE_DAYS` | `30` | A group that was never pulled and has had no new post in this many days is switched off instead of backfilled (*Skipped* in the group list). `0` = off. |
| `SKIP_JUNK_AFTER` | `50000` | After this many headers of a group, it is switched off when fewer than `SKIP_JUNK_RATIO` of them are binary posts (talk, spam, subjects nzbforge can't read). `0` = off. |
| `SKIP_JUNK_RATIO` | `0.01` | Share of binary posts below which a group counts as junk (1%). |

## Metadata (posters, descriptions, genres, ratings)
| Option | Default | What it does |
|---|---|---|
| `TMDB_API_KEY` | – | Optional. TMDB API key (free at themoviedb.org); when set, movies are looked up on TMDB first. Without it movies still get metadata from Cinemeta. |
| `CINEMETA` | `1` | Free, keyless metadata from Cinemeta (Stremio's public IMDb-based catalogue): IMDb id, poster, plot, genres, IMDb rating. Used for **movies** (or after TMDB when a key is set) and for **shows TVmaze doesn't know**. `0` = off. |
| `CINEMETA_URL` | `https://v3-cinemeta.strem.io` | Cinemeta address, e.g. for a self-hosted copy. |
| `ENRICH_PER_PASS` | `1000` | Releases looked up per processing round. |
| `ENRICH_WORKERS` | `8` | Parallel lookups. Each site's rate limit is respected anyway (TVmaze 2/s, TMDB 20/s, Cinemeta 5/s). |

## Security
| Option | Default | What it does |
|---|---|---|
| `NZB_MAX_SEGMENTS` | `1000000` | Most segments one generated NZB may hold (about 100 MB of XML). A release with more is refused with an error. |
| `NNTP_MAX_RESPONSE_MB` | `512` | See [Usenet server](#usenet-server). |

See [Security review](security-review.md) for the threat model and what each limit protects against.

## Single sign-on (OIDC)
With an OpenID Connect provider such as authentik or Keycloak, the web UI gets a "Sign in with single sign-on" button
(and the API-key box is hidden). Create an OAuth2/OIDC application (confidential client, redirect URI `<public URL>/auth/callback`,
scopes `openid profile email`, plus a `groups` claim if you use the group options) and set:

| Option | Default | What it does |
|---|---|---|
| `OIDC_ISSUER` | – | Issuer URL, e.g. `https://auth.example.com/application/o/nzbforge/`. SSO is off while this is empty. |
| `OIDC_CLIENT_ID` | – | Client ID. |
| `OIDC_CLIENT_SECRET` | – | Client secret, or `OIDC_CLIENT_SECRET_FILE` with a path to a file that holds it. |
| `PUBLIC_URL` | – | The URL users open, e.g. `https://nzbforge.example.com`. Needed for the redirect URI. |
| `OIDC_ALLOWED_GROUPS` | – | Optional, comma-separated: only members of these groups (`groups` claim) may log in. |
| `OIDC_ADMIN_GROUPS` | – | Optional, comma-separated: members are admin. Set again on every login, so removing someone from the group also removes admin. |
| `OIDC_SESSION_HOURS` | `12` | How long a login lasts. |

(In the env file the names carry the `NZBFORGE_` prefix, e.g. `NZBFORGE_OIDC_ISSUER`. The app refuses to start
SSO when the issuer is set but one of the required values is missing.)

- After the login the UI fetches the user's own API key (`/web/sso-key`), so search, the Admin tab and the NZB links work as before.
  API keys keep working for Prowlarr, Sonarr, Radarr and scripts.
- While SSO is on, the web login page shows only the single sign-on button: the API-key box is hidden. The server still accepts keys on `/api` and `X-Api-Key` (limit them with `API_ALLOWED_IPS`).
- A user is created on the first login under their `preferred_username`. Signing out also ends the provider session.
- The login is the authorization code flow with PKCE, `state` and `nonce`; issuer, audience, expiry and nonce of the ID token are checked.
- Sessions live in memory: after a restart users log in again (one click while the provider session lasts).
- **Account linking:** an SSO user is matched to a local user by name. A provider account called `admin` would get the local
  admin's API key. Use a provider where user names cannot be chosen or changed, keep `admin` reserved there, and set
  `OIDC_ALLOWED_GROUPS`. See finding O-02 in the [security review](security-review.md).

## API key IP allowlist
By default an API key works from anywhere. To limit keys to known clients (Prowlarr, Sonarr, Radarr, scripts, your LAN):

| Option | Default | What it does |
|---|---|---|
| `API_ALLOWED_IPS` | – | Comma-separated IP addresses and networks, e.g. `192.168.1.10, 10.0.0.0/8, fd00::/8`. While it is empty there is no limit. When set, a request with an API key (`/api?apikey=...` or the `X-Api-Key` header) from any other address is refused. An entry that is not an address or network is ignored and logged; a list with only such entries lets nobody in. |
| `API_TRUST_PROXY` | `0` | Set to `1` behind a reverse proxy: the client address is then the **last** `X-Forwarded-For` entry (the one your proxy added). Only set it when every request passes through such a proxy, otherwise clients could forge it. |

- A browser with a live single sign-on session is not checked (it signed in at the provider); the list is for the keys.
- Without SSO the web UI also signs in with an API key, so the list applies to the people using it too.

## Spotnet
Real Spotnet spots, comments and spam reports; see [Spotnet](spotnet.md) for what each does.

| Option | Default | What it does |
|---|---|---|
| `SPOTNET` | `0` | `1` = read Spotnet on every full scan pass (needs `NNTP_HOST`). |
| `SPOTNET_DAYS` | `30` | First pull of each Spotnet group starts this many days back. `0` = `INITIAL_ARTICLES` back. |
| `SPOTNET_FULL_PER_PASS` | `500` | Full spots (description, image, NZB ids) read per pass. |
| `SPOTNET_COMMENTS_PER_PASS` | `500` | Comments read and checked per pass. `0` = no comments. |
| `SPOTNET_REPORT_LIMIT` | `2` | Remove a spot once this many different posters reported it. `0` = never. |
| `SPOTNET_SPOT_GROUP` | `free.pt` | Spots. |
| `SPOTNET_NZB_GROUP` | `alt.binaries.ftd` | NZBs. |
| `SPOTNET_COMMENT_GROUP` | `free.usenet` | Comments. |
| `SPOTNET_REPORT_GROUP` | `free.willey` | Spam reports. |


## Retention and cleanup
Keep the database in check, like Spottarr's cleanup job. See [Maintenance](maintenance.md).

| Option | Default | What it does |
|---|---|---|
| `PROFILE` | `full` | `spotnet`: a light, Spotweb-like setup: Spotnet on, no alt.binaries pulling, a year of spots (`SPOTNET=1`, `BINARIES=0`, `SPOTNET_DAYS=365`, `RETENTION_DAYS=365`). Settings you set yourself win. |
| `BINARIES` | `1` | `0`: don't pull alt.binaries groups in a full pass (Spotnet only). A group pulled by hand still works. |
| `RETENTION_DAYS` | `0` | Delete releases (and Spotnet comments and reports) posted longer ago than this. `0` = keep everything. |
| `SKIP_OBFUSCATED` | `0` | `1`: no releases whose whole name is a random string (Sonarr/Radarr and search can't find them); the cleanup also removes those already there. Spots are never affected. |
| `IMPORT_ADULT` | `1` | `0`: skip adult (6000) releases and spots, like Spottarr's `IMPORTADULTCONTENT=false`; the cleanup also removes those already there (with their Spotnet comments and reports). |
| `COLLECTION_MAX_DAYS` | `0` | Drop any collection older than this, complete or not, so the collections table can't grow without end. `0` = off. |
| `MAINTENANCE_AT` | `04:30` | Daily (server time): retention, junk removal, `ANALYZE`, WAL checkpoint, and freed space back to the disk where possible. Empty = off. |
| `MAINTENANCE_VACUUM` | `0` | `1`: also a full `VACUUM` when there is enough free disk (about the database's size). It blocks writes while it runs. |

## Send to downloader (NZBGet / SABnzbd)
Shows a **Send** button in the spot list and spot view.

| Option | Default | What it does |
|---|---|---|
| `DOWNLOADER` | – | `nzbget` or `sabnzbd`. Empty = no Send button. |
| `DOWNLOADER_URL` | – | e.g. `http://nzbget:6789` or `http://sabnzbd:8080`. |
| `DOWNLOADER_USER` / `DOWNLOADER_PASS` | – | NZBGet control username/password. |
| `DOWNLOADER_APIKEY` | – | SABnzbd API key. |
| `DOWNLOADER_CATEGORIES` | NZBGet: `Movies`, `Series`, `Music`, `Software`; SABnzbd: `movies`, `tv`, `audio`, `software` | Newznab category to downloader category, e.g. `2000=Movies,5000=Series,3000=Music`. A subcategory (`2045`) falls back to its parent (`2000`). |
| `DOWNLOADER_PRIORITY` | `normal` | Priority of NZBs sent with **Send**: `low`, `normal`, `high`, `veryhigh` or `force` (starts at once, even when the queue is paused). |

## Web server
| Option | Default | What it does |
|---|---|---|
| `APP_URL` | – | The address the server is used on, e.g. `http://192.168.1.10:8000`. When set, only that host (and its subdomains) is answered; when empty, any name is. |
| `NZBFORGE_TRUSTED_HOSTS` | – | More host names or addresses to answer, comma-separated (for example the one Prowlarr uses). |
| `FORWARDED_ALLOW_IPS` | `127.0.0.1,::1` | Reverse proxies whose `X-Forwarded-*` headers are used, so NZB links get the right host and scheme. `*` trusts whoever connects. |
| `APP_KEY` | container: made on first start, kept in `/data/app.key` | Signs cookies. |
| `PORT` | `8000` | Container only: where it listens. On a manual install use `serve --host ... --port ...`. |

Run one server: every server starts its own scanner.

## Example
```ini
DATABASE_URL=sqlite:////data/nzbforge.db
NNTP_HOST=news.example.com
NNTP_PORT=563
NNTP_SSL=1
NNTP_USER=me
NNTP_PASS=secret
NNTP_CONNECTIONS=8
INITIAL_ARTICLES=20000
TMDB_API_KEY=0123456789abcdef
DOWNLOADER=nzbget
DOWNLOADER_URL=http://192.168.1.10:6789
DOWNLOADER_USER=nzbget
DOWNLOADER_PASS=tegbzn6789
```
