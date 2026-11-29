# Telegram, archive.org and peers

Besides Usenet, nzbforge can find releases in three more places. All three are off until you turn them on.
The idea and the approach come from [tgarr](https://tgarr.me/) (MIT).

| Source | What it finds | Account needed |
|---|---|---|
| **Telegram channels** | Files in public channels you add: films, episodes, music, books | No account to **read**; your own Telegram account to **fetch** a file |
| **archive.org** | Films on the Internet Archive (mostly public domain), asked live when Radarr searches | No |
| **Peers** | What other nzbforge installs found: Usenet releases and Telegram posts | An API key the other install gives you |

## How Sonarr/Radarr get a Telegram or archive.org file

Sonarr and Radarr only know torrents and NZBs, and your NZBGet/SABnzbd can't fetch from Telegram or archive.org.
So nzbforge offers these releases on a **second Newznab endpoint**, `/direct/api`, and also plays the **download
client** for them, at `/sabnzbd/api`:

1. Radarr grabs a release from `/direct/api`. It gets a small NZB that only names the release.
2. Radarr hands it to "SABnzbd", which is nzbforge. nzbforge fetches the file into `DIRECT_DIR/<category>/<release>/`.
3. Radarr sees the job as *Completed* in the history and imports the folder, as it does with real SABnzbd.

Usenet releases stay on `/api` and keep going to your real NZBGet/SABnzbd.

### Set up in Sonarr/Radarr

1. **Settings → Download Clients → + → SABnzbd**
    - Host and port: your nzbforge, e.g. `nzbforge.lan` and `8000`
    - URL Base: `/sabnzbd`
    - API Key: a nzbforge API key
    - Category: `tv` (Sonarr) or `movies` (Radarr)
2. **Settings → Indexers → + → Newznab** (or a Generic Newznab indexer in Prowlarr)
    - URL: `http://nzbforge.lan:8000`, API Path: `/direct/api`, API key as above
    - Under *Advanced*, set **Download Client** to the SABnzbd client from step 1.
3. `DIRECT_DIR` must be reachable by Sonarr/Radarr under the same path. If it isn't, add a **Remote Path Mapping**
   (Settings → Download Clients) from nzbforge's path to theirs.

The **Send** button in the nzbforge web interface works too: for these releases nzbforge fetches the file itself.

## Telegram channels

Add channels in the Admin tab (*Telegram, archive.org, peers*), with `TELEGRAM_CHANNELS=chan1,chan2`, or with
`python -m app.cli telegram-add @channel`. nzbforge reads them every `TELEGRAM_EVERY` seconds through Telegram's
own web preview (`https://t.me/s/<channel>`), so reading needs no account. The first read goes back
`TELEGRAM_BACKFILL_PAGES` pages, about 20 posts each.

A post becomes a release when it has a file whose name reads like one, for example
`Some.Film.2021.1080p.WEB-DL.mkv`, or a video whose caption does. Only films, series, music and books are kept.
Channels without a web preview (private ones, and some that turned previews off) show an error and are skipped.

**Fetching** a file needs your own Telegram account:

1. Create an app at [my.telegram.org](https://my.telegram.org) and note its *api_id* and *api_hash*.
2. Run `python -m app.cli telegram-login`. In the container:
   `podman exec -it nzbforge python -m app.cli telegram-login`. It asks for the API id and hash, your phone number
   and the code Telegram sends you, and prints a `TELEGRAM_SESSION=...` line.
3. Put `TELEGRAM_API_ID`, `TELEGRAM_API_HASH` and `TELEGRAM_SESSION` in your env file and restart.

!!! warning
    The session string signs in as you. Keep it as secret as a password.

## archive.org

With `ARCHIVE_ORG=1`, every film search on `/direct/api` also asks the Internet Archive. Radarr usually searches
by IMDb id; nzbforge looks up the title and year on Cinemeta and only takes Archive items with the same title and
a year within one year of it. For each match nzbforge picks one file: the largest original web video, otherwise the
largest other video, never the Archive's small preview copies. The release is named like
`Night.Of.The.Living.Dead.1968.480p.WEBRip.x264-ARCHIVE`.

Nothing of the Archive is indexed ahead of time, and archive.org releases are not shared with peers: anyone can
ask the Archive.

## Peers: a shared index

Every install reads other newsgroups and other channels. With sharing, installs can search what any of them found.

- On the install that **shares**: set `SHARE=1`, and create a user for each peer with
  `python -m app.cli create-user friend`. Give them the printed API key.
- On the install that **pulls**: set `PEERS=https://friend.example:8000#THEIR_KEY`. Separate several peers with
  commas. Every `PEER_EVERY` seconds nzbforge takes what was added there since last time.

What is shared: the release name, size, category, posting date, the message-ids an NZB is built from, the
Telegram post a file is in, and IMDb/TVDB/TMDB ids. Never files, and nothing about who searches or downloads what.
Only releases an install found itself are handed on, not ones it took from a peer. nzbforge remembers which peer a
release came from; an NZB from a peer still downloads from **your** Usenet provider.

`SHARE_CATEGORIES` (default `2000,3000,5000,7000`: films, audio, TV, books and other) decides which categories go
out **and** come in; `SHARE_BLOCK` is a regular expression of names that never go out or come in.
Adult (6000) is not shared unless you add it.

## Settings

| Option | Default | What it does |
|---|---|---|
| `DIRECT_DIR` | `/data/downloads` | Where Telegram and archive.org files are fetched to, in `<category>/<release>/`. Must be reachable by Sonarr/Radarr (or use a Remote Path Mapping). |
| `DIRECT_CATEGORIES` | – | Extra category names the SABnzbd look-alike offers, besides `tv`, `movies`, `sonarr`, `radarr`, `music`, `books` and a few more. |
| `TELEGRAM_CHANNELS` | – | Public channels to read, comma separated (`@` optional). They are added once; remove them in the Admin tab. |
| `TELEGRAM_EVERY` | `1800` | Seconds between reads of the channels. |
| `TELEGRAM_BACKFILL_PAGES` | `25` | How far back the first read of a channel goes, in pages of about 20 posts. |
| `TELEGRAM_API_ID` / `TELEGRAM_API_HASH` | – | Your Telegram app, from my.telegram.org. Only needed to fetch files. |
| `TELEGRAM_SESSION` | – | From `python -m app.cli telegram-login`. Signs in as you: keep it secret. |
| `ARCHIVE_ORG` | `0` | `1`: film searches on `/direct/api` also ask archive.org. |
| `ARCHIVE_ORG_ITEMS` | `5` | Matching Archive items looked at closely per search. |
| `SHARE` | `0` | `1`: answer `GET /share/v1/releases` for users with an API key. |
| `SHARE_CATEGORIES` | `2000,3000,5000,7000` | Categories shared and taken from peers. A parent (`2000`) includes its subcategories. |
| `SHARE_BLOCK` | – | Regular expression; releases whose name matches are never shared or taken. |
| `PEERS` | – | `https://host:port#API_KEY`, comma separated: the installs to pull from. |
| `PEER_EVERY` | `900` | Seconds between pulls from peers. |
