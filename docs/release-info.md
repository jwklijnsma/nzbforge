# Release information

- **Details panel**: click a release for poster, description, rating, file list with part counts, and the NFO.
- **TV** metadata comes from TVmaze, **movies** from Cinemeta; neither needs a key. Shows TVmaze doesn't know fall back
  to Cinemeta. With `TMDB_API_KEY` set, movies are looked up on TMDB first.
  Credit: this product uses the TMDB API but is not endorsed or certified by TMDB. TV data courtesy of TVmaze (CC BY-SA). Movie data via Cinemeta (Stremio).
- **NFO files** are downloaded from Usenet (first segment of the `.nfo`) by the scanner.
- The API also returns `tvdbid`, `imdb`, `tmdbid`, `coverurl`, `rating` and `year`, and accepts `tvdbid`/`imdbid`/`tmdbid`
  search params, so Sonarr and Radarr can match releases by id. Releases not looked up yet still match by title.
- Existing databases are upgraded in place on start (new nullable columns are added automatically).
- Real Spotnet data (the signed posts Spotweb reads from `free.pt`) is not implemented. For that, keep running Spotweb
  and add it to Prowlarr next to this indexer.
