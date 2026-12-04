# nzbforge

**A small Newznab-compatible Usenet indexer** — Python (FastAPI + SQLAlchemy) backend and a
React (Vite) front end. Prowlarr, Sonarr and Radarr talk to `/api` (caps, search, tvsearch,
movie, get, details) like any Newznab indexer.

![Spot details](img/spot.png)

<div class="grid cards" markdown>

-   :material-rocket-launch: **[Run it](install.md)**

    One container: indexer, scanner and web UI.

-   :material-cog: **[Configuration](configuration.md)**

    Usenet provider, groups, metadata keys and tuning.

-   :material-download-network: **[Pulling groups](pulling.md)**

    Start and watch header pulls from the Admin tab.

-   :material-link-variant: **[Add to Prowlarr](prowlarr.md)**

    Hook it up to your *arr stack.

</div>

## Features

| Feature | What you get |
|---|---|
| **Newznab API** | caps, search, tvsearch, movie, get and details for Prowlarr/Sonarr/Radarr |
| **Built-in scanner** | Pulls XOVER headers, groups yEnc posts into collections, turns complete ones into releases |
| **Fast pulls** | Parallel and compressed headers, cross-group pipelining, bulk inserts, self-healing connections |
| **Metadata** | TVmaze and TMDB lookups, cached and rate-limited, never blocking the pull |
| **Spotweb-style UI** | Spot list and details with release information |
| **Spotnet** | Real spots from `free.pt` with signature checks, NZBs from `alt.binaries.ftd`, comments and spam reports |
| **NZB on the fly** | `/api?t=get` builds the NZB from stored message-ids |
