# Security review

> This review was of the earlier **Python** version. The server has since been rewritten in Rust: the file and test
> names below no longer exist, and the Rust code has not had a review of its own.

Result of a security review of nzbforge, done from the written plan in `PLAN.md` (Phase 0, the inventory, plus
fixes for the issues it verified). It states what was looked at, what was found, what changed, and what is
left. It is **not** a claim that nzbforge is secure or fully audited.

## 1. Summary

- **Overall:** no unauthenticated remote code execution, SQL injection, arbitrary file access or secret
  disclosure was found. The verified problems were denial-of-service and robustness issues reachable by
  anyone who can post to Usenet (the data nzbforge indexes is attacker-controlled), plus several hardening gaps.
- **Fixed in this change:** 17 findings (F-01 to F-17 below), each with a regression test in
  `tests/test_security.py`.
- **Open, needs a maintainer decision:** two findings about Spotnet spam reports and SSO account linking
  (O-01, O-02). Neither is changed here because the fix changes behaviour.
- **Not covered:** logging and audit trail (SEC-12) and data lifecycle races (SEC-13) were not reviewed in depth;
  there was no Podman, Postgres or MariaDB in the review environment.

## 2. Scope

| | |
|---|---|
| Repository | `jwklijnsma/nzbforge` |
| Base commit | `4090bf5` (`main`, merge of #79) |
| Reviewed | `backend/app/*`, `frontend/src/App.jsx` and build output, `Dockerfile`, `deploy/podman/*`, `.github/workflows/*`, `renovate.json`, dependency manifests, docs that describe behaviour |
| Method | Reading the code, tracing untrusted input from ingress to storage and output, and small probes that reproduce a suspected problem before it was counted as a finding |
| Date | 2026-12-20 |

## 3. Architecture and trust boundaries

Confirmed against the source:

```
 Usenet provider ──NNTP/TLS──▶ scanner (thread) ──▶ SQLAlchemy ──▶ SQLite / Postgres
   (headers, bodies,             parse.py, spotnet.py                │
    Spotnet groups)                                                  ▼
 Prowlarr/Sonarr/Radarr ──/api (apikey in query)──▶ newznab.py / nzb.py (XML out)
 Browser ──/web/* (X-Api-Key header)──▶ main.py ──▶ downloader.py ──▶ NZBGet / SABnzbd
 Browser ──/auth/* (cookie, optional OIDC)         enrich.py ──▶ TVmaze / TMDB / Cinemeta
```

| Boundary | Untrusted input | Where it is handled |
|---|---|---|
| Public/LAN HTTP | API key, query string, JSON bodies | `main.py`, `newznab.py` |
| NNTP provider | subjects, message ids, bodies, compressed replies | `scanner.py` (`Reader`, `NNTP`), `parse.py` |
| Spotnet groups | signed spots, comments, reports, NZBs | `spotnet.py` |
| NZB / RSS output | everything a poster chose (names, subjects, message ids) | `nzb.py`, `newznab.py` |
| Metadata sites | JSON answers | `enrich.py` |
| Downloader | operator-set URL and credentials | `downloader.py` |
| Browser | provider-controlled text, links, images | `frontend/src/App.jsx` |
| Container / CI | image, dependencies, workflows | `Dockerfile`, `deploy/podman`, `.github/workflows` |

### Route inventory

Every route has an explicit policy, and `tests/test_security.py::test_every_route_has_an_access_policy` fails
when a route is added without one.

| Policy | Routes |
|---|---|
| Public by design | `GET /healthz`, `GET /web/sso`, `GET /auth/login`, `GET /auth/callback`, `GET /auth/logout` |
| Own check | `GET /api` (`t=caps` is public; everything else needs a valid `apikey`), `GET /web/sso-key` (needs the SSO session cookie) |
| Any valid API key | `GET /web/me`, `/web/search`, `/web/categories`, `/web/release/{guid}`, `/web/stats`, `/web/jobs`; `POST /web/release/{guid}/send` |
| Admin only | `GET/POST /web/groups`, `PATCH/DELETE /web/groups/{name}`, `POST /web/groups/import`, `POST /web/pull`, `GET /web/spotnet`, `GET /web/maintenance`, `POST /web/maintenance/reindex`, `POST /web/maintenance/cleanup` |

`/docs`, `/redoc` and `/openapi.json` were public; they are now off unless `API_DOCS=1` (F-10).

## 4. Work package status

| Package | Status | Notes |
|---|---|---|
| SEC-01 Authentication | **Verified** (fixed: F-08, F-09; open: O-02, O-03, O-04) | Every `/web` route needs a key, admin routes check `is_admin` server side (tested). Keys are random 128-bit values. |
| SEC-02 NNTP | **Verified** (fixed: F-03, F-04; open: O-09) | TLS uses `ssl.create_default_context()` (certificate and host name verified, TLS 1.2+), and there is no plaintext fallback: `NNTP_SSL=0` is an explicit setting. |
| SEC-03 SQL | **Not present** | All values are bound parameters; sort columns come from an allow-list (`SORTS`); the only `text()` calls are fixed PRAGMAs and constants, and the full-text query binds `:m`. Page sizes are capped (100 on `/api`, 200 on `/web/search`). Tests send injection payloads to every search parameter. |
| SEC-04 NZB XML | **Verified** (fixed: F-01, F-02) | |
| SEC-05 SSRF / outbound HTTP | **Verified** (fixed: F-11, F-12) | Metadata hosts are fixed (TVmaze, TMDB; Cinemeta is operator-configurable). No user input reaches a URL. The downloader URL is operator configuration. |
| SEC-06 Web UI | **Not present** for XSS; hardening fixed (F-10, F-12) | No `dangerouslySetInnerHTML` or HTML rendering; NFO, descriptions and comments are Preact text nodes. Authentication is a header, not a cookie, so no CSRF on `/web` (the SSO cookie is `HttpOnly`, `SameSite=Lax`, `Secure` on https). No CORS middleware: same-origin only. |
| SEC-07 Spotnet | **Verified** (fixed: F-05; open: O-01) | Spots, comments and moderator/author deletes are accepted only with a valid signature (or hashcash for self-signed spots). Reports are not signed (O-01). |
| SEC-08 Resource limits | **Partially verified** (fixed: F-04, F-14; open: O-09) | Imports and maintenance already refuse to run twice at once (409). No load tests were run. |
| SEC-09 Container | **Partially reviewed** (fixed: F-17 below; open: O-07) | Already non-root, `NoNewPrivileges`. Nothing was run under Podman here. |
| SEC-10 Secrets | **Verified** (fixed: F-08) | Example files hold placeholders only. `git grep` found no credentials in the tree; the history was not scanned (shallow clone); the new `security.yml` scans it weekly. |
| SEC-11 Supply chain | **Partially reviewed** (added audits; open: O-06) | Actions are already pinned to commit SHAs and workflow permissions are read-only except where a job needs more. |
| SEC-12 Logging | **Needs manual review** | Not reviewed in depth. Only the start-up key message was changed (F-08). |
| SEC-13 Data lifecycle | **Needs manual review** | Cleanup deletes in short chunks and the scanner keeps running; races between cleanup, scanning and NZB generation were not tested. |

## 5. Findings

Severity follows the plan: P1 high, P2 medium, P3 hardening. "Reproduced" means a probe against the original
code showed the behaviour before it was fixed.

### Fixed

| ID | Sev | Finding and evidence | Files | Fix | Regression test |
|---|---|---|---|---|---|
| F-01 | P1 | **One poster can break the whole feed.** XML 1.0 cannot carry control characters, but release names, posters, groups and message ids are written into the RSS and NZB unchanged. Reproduced: a name containing `\x01` makes the document unparseable, and a search result page holds many releases, so one such name fails every search that lists it (Sonarr, Radarr and Prowlarr treat that as an indexer error). | `newznab.py`, `nzb.py` | NZBs are built with ElementTree (the serializer escapes everything); both outputs remove characters XML cannot carry; segments whose message id is not a plain id (whitespace, `<`, `>`, control characters) are left out; numbers are coerced to integers. | `test_rss_with_control_characters_is_valid_xml`, `test_nzb_with_hostile_values_is_valid_and_has_no_extra_elements`, `test_error_and_caps_are_valid_xml` |
| F-02 | P2 | **NZB download header.** `Content-Disposition` held the release name as it is. Reproduced: a name with a character outside Latin-1 (for example an en dash) made `t=get` fail with `UnicodeEncodeError` (HTTP 500), and a `"` added a second `filename`. | `main.py`, `nzb.py` | ASCII-only `filename` plus an RFC 6266 `filename*=UTF-8''...`. | `test_nzb_download_header_is_safe` |
| F-03 | P2 | **NNTP command injection.** Group names, `LIST ACTIVE` patterns and message ids were put into a command line. Reproduced: `GROUP alt.x\r\nPOST` was sent as two commands. Reachable by an admin (group name, import pattern) and by data the provider sends (message ids). | `scanner.py`, `main.py`, `cli.py` | `cmd()` refuses CR, LF and NUL; group names and import patterns are validated by an allow-list. | `test_nntp_command_with_line_break_is_refused`, `test_group_names_are_validated`, `test_group_import_pattern_is_validated` |
| F-04 | P2 | **Unbounded NNTP replies.** A multi-line reply was buffered until its terminator, and compressed XOVER was inflated without a limit. A hostile or compromised provider could exhaust memory with a few KB of compressed data. | `scanner.py` | Reply limit `NNTP_MAX_RESPONSE_MB` (default 512), bounded inflate, 64 KB limit for a status line. An oversized reply drops the connection and is not retried. | `test_nntp_reply_without_end_is_bounded`, `test_nntp_compression_bomb_is_bounded`, `test_nntp_status_line_without_newline_is_bounded`, `test_nntp_oversized_reply_is_not_retried_or_reused` |
| F-05 | P1 | **Spotnet signature check has no size limit.** `rsa_verify` runs `pow(sig, e, n)` on keys taken from posts. Reproduced: 2 KB key, exponent and signature took 8 s of CPU; 60 KB ran for more than 5 minutes. Anyone able to post to the Spotnet groups could tie up scanner threads. | `spotnet.py` | Reject moduli over 4096 bits, exponents over 64 bits, and oversized signatures before decoding them. Spotnet's own keys are 384 bits with exponent 65537. | `test_rsa_verify_refuses_oversized_keys_quickly`, `test_rsa_verify_still_checks_signatures` (and the existing Spotnet signature tests) |
| F-06 | P2 | **Open redirect after SSO login.** `next=/\evil.example` passed the `/` and not-`//` check, and browsers read `/\` as `//`. Reproduced. | `oidc.py` | `safe_next()` accepts only a local path without backslashes, control characters or more than 1024 characters. | `test_sso_next_must_stay_on_this_site`, `test_sso_login_stores_a_safe_next` |
| F-07 | P3 | **Dead, unauthenticated route.** `api_keys.py` (Flask blueprint with `POST /api/generate-key`) and `templates/api_keys.html` were not imported, and Flask is not a dependency, so it was not reachable, but it was one import away from handing out keys to anyone. | `api_keys.py`, `templates/` | Removed. | n/a |
| F-08 | P2 | **First-run admin key.** The placeholder `change-me-to-a-long-random-string` from `backend/.env.example` and the Podman example was accepted as the admin key, and a key from `ADMIN_KEY` was written to the log. | `main.py`, docs | The app refuses a placeholder or a key under 12 characters with an actionable message. A key you set is not logged; a generated one is printed once. (`install.sh` already generates a random key.) | `test_admin_key_must_not_be_a_placeholder` |
| F-09 | P3 | **Docs did not match behaviour.** README and docs say `cli list` shows API keys; it prints `***redacted***`, and there was no way to replace a leaked key. | `cli.py`, README, docs | Added `rotate-key NAME`; docs corrected. | n/a (CLI) |
| F-10 | P2 | **No browser hardening; API docs public.** No CSP or other security headers; `/docs` and `/openapi.json` listed every route without a key. | `main.py` | Middleware adds `X-Content-Type-Options`, `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY`, COOP, a CSP for the UI (`script-src 'self'`, `frame-ancestors 'none'`; `style-src` needs `'unsafe-inline'` for React style attributes; `img-src` allows http(s) because posters come from any site), and `Cache-Control: no-store` on API answers. API docs are off unless `API_DOCS=1`. | `test_security_headers`, `test_api_docs_are_off_by_default` |
| F-11 | P2 | **Downloader client.** Redirects were followed with the NZBGet `Authorization` header or the SABnzbd API key in the URL; the URL scheme was not checked; the SABnzbd multipart `filename` took the release name unescaped; HTTP error text (with the API key in the URL) could reach the client. | `downloader.py` | http(s) only, no credentials in the URL, no redirects, bounded reply, safe file name, error text without the URL. | `test_downloader_*` |
| F-12 | P2 | **Metadata links.** Poster and website URLs from metadata sites were stored without a scheme check and rendered as `src`/`href`; answers were read without a size limit. Spot URLs were already checked. | `enrich.py`, `App.jsx` | http(s) check when storing and when rendering; 4 MB read limit; `referrerPolicy="no-referrer"` on the poster, `noopener noreferrer` on links. | `test_metadata_links_must_be_http` |
| F-13 | P3 | **Exception text to clients.** `t=get` and `/web/release/{guid}/send` returned `str(e)` of any exception (socket and TLS errors name hosts). | `main.py` | The app's own errors (`LookupError`, `ValueError`, `RuntimeError`) are shown; anything else is logged and replaced by a generic message. | `test_send_error_text_does_not_leak_internals` |
| F-14 | P3 | **Search cost.** A search text of any length became one `LIKE` condition per word when the word index is not ready. | `newznab.py` | 200 characters and 12 words. | `test_search_text_is_bounded` |
| F-15 | P3 | `since=` with a bad date on `POST /web/maintenance/reindex` gave a 500. | `main.py` | 400. | `test_reindex_bad_date_is_a_400` |
| F-16 | P3 | NZB size was only bounded for Spot NZBs (32 MB). | `nzb.py` | `NZB_MAX_SEGMENTS` (default 1,000,000). | `test_nzb_segment_limit` |
| F-17 | P3 | Quadlet kept the default capabilities. | `deploy/podman/nzbforge.container` | `DropCapability=ALL` (the process is non-root on port 8000 and writes only to `/data`). **Not run under Podman in this review.** | n/a |

### Open (verified, not changed here)

| ID | Sev | Finding | Why it is open | Suggested next step |
|---|---|---|---|---|
| O-01 | P1 | **Spotnet spam reports are not verified.** `store_reports` counts distinct `From` headers; unlike comments, no signature is checked. With the default `SPOTNET_REPORT_LIMIT=2`, anyone who can post to `free.willey` with two different `From` values removes any spot. Read from the code; not reproduced against live Spotnet data. | Verifying reports means fetching and checking each report article (like `fetch_comments`), which changes load and behaviour. | Verify reports with the reporter's signed key before they count, or set `SPOTNET_REPORT_LIMIT=0` until then. |
| O-02 | P1 (if the identity provider lets users pick their user name) | **SSO user name collides with a local user.** `/web/sso-key` looks up `User.username == preferred_username`. A provider account named `admin` receives the local admin's API key; with `NZBFORGE_OIDC_ADMIN_GROUPS` set, such a login also changes that user's `is_admin`. Read from the code; needs an identity provider to reproduce. | A fix changes how SSO users are linked (for example an `sso` marker column), and existing SSO users would need a migration. | Until then: use an identity provider where the user name cannot be chosen or changed, reserve `admin`, and set `NZBFORGE_OIDC_ALLOWED_GROUPS`. |
| O-03 | P2 | API keys are stored in clear text, compared through a database lookup, and sit in URLs (`?apikey=`) because Newznab clients require it. | The UI and `/web/sso-key` return the key, so hashing needs a redesign. | Document; keep `Referrer-Policy: no-referrer` (done) and strip `apikey` from reverse-proxy access logs. |
| O-04 | P2 | No rate limit on failed authentication. 128-bit keys make guessing impractical, but nothing slows a flood. | Behind a proxy all clients share one address, so a per-IP limit in the app would lock everyone out. | Limit at the reverse proxy. |
| O-05 | P2 | Any valid key (not only admin) can send releases to the downloader and, for a Spot's first grab, makes the server fetch its NZB over NNTP. | Design: the UI button is for every user. | Per-user quota, or admin-only `send`, if users are not trusted. |
| O-06 | P2 | Supply chain: Python dependencies are `>=` ranges without a lock file; base images are tags (Renovate is now told to pin digests); the Quadlet uses `:latest` with `AutoUpdate=registry`; Image scan, SBOM, signing, provenance and secret scanning were added afterwards (section 8); the Python lock file and the digest pins are still open. | Image scan runs in report-only mode (`exit-code: "0"`) until its noise is known. | Lock file with hashes; switch the scan to `exit-code: "1"`; use a version tag instead of `latest` in the Quadlet. |
| O-07 | P2 | Container runtime: port 8000 is published on all interfaces, no CPU/memory/PID limits, read-only root file system not enabled. | Changing the bind address breaks LAN users; read-only root needs a test under Podman. | Bind to `127.0.0.1` behind a reverse proxy; try `ReadOnly=true` with `Tmpfs=/tmp`. |
| O-08 | P3 | Spot XML is parsed with `xml.etree`. Current Python and expat limit entity expansion and ElementTree does not fetch external entities, and input is capped (50 KB spot XML, 32 MB NZB), so no issue was reproduced. | Defence in depth only. | `defusedxml`. |
| O-09 | P3 | NNTP timeouts are per read, not per operation: a server that sends one byte just before each timeout can hold a connection. | Needs a deadline in the reader. | Total-operation deadline in `Reader`. |

## 6. Limits and policies (after this change)

| Area | Limit |
|---|---|
| NNTP reply, after decompression | 512 MB (`NNTP_MAX_RESPONSE_MB`); status line 64 KB; connect/read timeouts `NNTP_CONNECT_TIMEOUT`/`NNTP_TIMEOUT`; `NNTP_RETRIES` tries (an oversized reply is not retried) |
| TLS | verified certificate and host name, TLS 1.2 or newer, no downgrade |
| Spotnet | modulus 4096 bits, exponent 64 bits; spot XML 50 KB; NZB 32 MB |
| NZB output | 1,000,000 segments (`NZB_MAX_SEGMENTS`), only valid message ids |
| Search | 200 characters, 12 words; `/api` 100 results, `/web/search` 200 per page |
| Downloader | http(s) only, no redirects, 30 s timeout, 1 MB reply |
| Metadata | fixed hosts (Cinemeta configurable), 20 s timeout, 4 MB reply, http(s) links only |

Outbound destinations: NNTP provider (operator), TVmaze, TMDB, Cinemeta, OIDC provider (operator), downloader
(operator). No credentials are sent to the metadata sites.

## 7. Commands run

| Command | Result |
|---|---|
| `python -m pytest` at the base commit | 132 passed |
| `python -m pytest` after the changes | 232 passed (100 new in `tests/test_security.py`; one assertion in `tests/test_spotnet.py` now compares the parsed subject instead of an exact string) |
| `npm ci && npm run build` (Node 22, npm 10.9.9) | success; the built `index.html` has one external module script and no inline script |
| `npm audit --audit-level=high` | 0 vulnerabilities (2026-12-20) |
| `pip-audit -r backend/requirements.txt` (pip-audit 2.10.1) | no known vulnerabilities (2026-12-20) |
| `ruff check` (0.17.8) | 152 findings in the existing code (style and unused imports; reviewdog reports them without failing). `--select F` found nothing new in the changed files. |
| `yamllint`, `actionlint` on `.github/workflows/security.yml` | clean |
| Probes against the original code | confirmed F-01, F-02, F-03, F-05, F-06 (section 5) |

Not run: container build, Podman, Postgres, MariaDB, load tests, `zensical build` in CI.

## 8. Upgrade notes and maintainer actions

Configuration changes:

- `ADMIN_KEY` placeholders and keys under 12 characters now stop the first start (only when there are no users yet).
- New optional settings: `NNTP_MAX_RESPONSE_MB`, `NZB_MAX_SEGMENTS`, `API_DOCS`.
- `/docs`, `/redoc`, `/openapi.json` are off by default.
- NZB file names in `Content-Disposition` and the downloader are ASCII-safe; the real name stays in `filename*`.
- The `python -m app.cli list` command never showed keys; use `rotate-key NAME` to get one.

Actions for the maintainer (nothing here was done automatically):

1. Decide on O-01 and O-02. Until O-01 is fixed, consider `SPOTNET_REPORT_LIMIT=0`.
2. In GitHub: turn on secret scanning with push protection, check that code scanning (CodeQL) is enabled (it ran on the pull request), and make the new `Security checks` jobs required once they have run green.
3. Merge the Renovate PRs that pin base image digests; consider pinning the Quadlet image to a version tag instead of `latest`.
4. Review the new supply-chain steps, which were added in a second commit with actions pinned to commit SHAs
   taken from the upstream tags on 2026-12-20 (annotated tags resolved to the commit): Trivy `v0.36.0`
   (image scan, report only), Anchore sbom-action `v0.24.4` (SPDX SBOM, kept as a workflow artifact), Cosign
   installer `v4.1.4` (keyless signature), `attest-build-provenance` `v4.2.2` (provenance, pushed to the
   registry) and gitleaks-action `v3.0.0` (in `security.yml`; pushes and pull requests scan their new commits, the weekly and manual runs scan the whole history; the report upload is off because it fails on the self-hosted runner). They run only on pushes to `main`
   and tags, never for pull requests, and have not run yet: check the first run after merging. Renovate keeps
   the pins current. Verify an image before deploying it:

   ```
   cosign verify ghcr.io/jwklijnsma/nzbforge@sha256:<digest> \
     --certificate-identity-regexp 'https://github.com/jwklijnsma/nzbforge/' \
     --certificate-oidc-issuer https://token.actions.githubusercontent.com
   gh attestation verify oci://ghcr.io/jwklijnsma/nzbforge@sha256:<digest> --repo jwklijnsma/nzbforge
   ```
5. Add a lock file with hashes for the Python dependencies.
6. Try `ReadOnly=true` and `Tmpfs=/tmp` in the Quadlet, and set `PublishPort=127.0.0.1:8000:8000` if a reverse proxy is in front. After upgrading, check `podman exec nzbforge id` and that the container still starts with `DropCapability=ALL`.
7. Strip the `apikey` query parameter from reverse-proxy access logs and rate-limit authentication failures there.
8. Rollback: the changes add no database migration, so going back to the previous image tag is enough.

## 9. Residual risk

The data nzbforge indexes comes from anyone who can post to Usenet. This change closes the ways that data could
break the feed, the NNTP session or the signature check, but nzbforge still trusts the provider's connection,
stores API keys in clear text, and has the open items above. Review these again after the next larger change to
the parsers, the NZB output or authentication.
