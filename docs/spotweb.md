# Spotweb-style interface

![Spot list](img/spots.png)

- **Category tree** with counts (Movies, TV, Audio, PC/Games, Console, XXX, Books, Other), plus quick filters for
  language (Dutch audio or NL subs), resolution, source and age, and sorting by date, title, size, rating or grabs.
- **Spot details parsed from the release name**: resolution, source (Remux/BluRay/WEB-DL/...), video codec, HDR/Dolby Vision,
  audio (TrueHD Atmos, DTS-HD MA, DD+ ...), language, subtitles, edition (Extended, Repack ...), release group.
  Genres and a website link come from TVmaze/TMDB. Existing releases are tagged automatically on start/scan.
- **Watchlist**: search for a title and choose *Add to watchlist* (the chosen category is kept too). The Watchlist tab shows
  what each search found in the last 7 days, and one RSS feed with everything that matches: `/api?t=watchlist&apikey=...`.
  Each user has their own list of up to 100 searches.
- **Send to NZBGet or SABnzbd** from the list or the spot view: set `DOWNLOADER=nzbget|sabnzbd`, `DOWNLOADER_URL`
  and `DOWNLOADER_USER`/`DOWNLOADER_PASS` (NZBGet) or `DOWNLOADER_APIKEY` (SABnzbd). Categories default to
  Movies/Series/Music/Software (NZBGet) or movies/tv/audio/software (SABnzbd); override with
  `DOWNLOADER_CATEGORIES=2000=Movies,5000=Series`.
