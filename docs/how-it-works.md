# How it works

```mermaid
flowchart LR
  nntp[(Usenet provider<br>NNTP)] -- "XOVER headers" --> scan
  subgraph one[nzbforge: one process, one container]
    scan[Scanner] --> coll[Collections<br>per poster and base name]
    coll -- "complete" --> rel[(Releases in SQLite<br>Newznab categories)]
    rel --> api["/api<br>caps, search, tvsearch, movie, get, details"]
    rel --> web[Web page<br>Preact]
  end
  api -- "NZB built on the fly" --> arr[Prowlarr, Sonarr, Radarr]
  web --> user([Browser])
```

The scanner runs inside the web server (one process, one container). It starts automatically when `NNTP_HOST` is
set; `SCANNER=0` turns it off, `SCANNER=1` forces it on. To run it separately: `SCANNER=0` for the server plus
`nzbforge scan --forever`.

1. The scanner pulls XOVER headers from your Usenet provider, parses `"file.ext" yEnc (n/N)` subjects and groups them per poster + base name into collections.
2. When a collection is complete (or >= MIN_COMPLETION and idle 2h) it becomes a `Release`, classified into Newznab categories with season/episode parsed from the name.
3. `/api?t=get` builds the NZB on the fly from the stored message-ids.
