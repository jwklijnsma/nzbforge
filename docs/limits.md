# Known limits

- Obfuscated posts (random per-file names) are not grouped; needs set-marker/poster/time-window grouping.
- Real Spotnet spots (`free.pt`) are not read yet.
- Collections store parts in a JSON column. Fine for a personal index; for millions of headers a `parts` table + Postgres would scale better.
- Categories come from name heuristics; TV/movie metadata comes from TVmaze/Cinemeta/TMDB title matching (no TVDB API).
- No PAR2 inspection, passworded-release detection, or release de-duplication across groups.
- Check your Usenet provider's terms before bulk-scanning headers.
