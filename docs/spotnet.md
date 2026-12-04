# Spotnet (real spots)

![Spot with description and comments](img/spotnet.png)

nzbforge can read real Spotnet spots, the same posts Spotweb reads, next to (or instead of) the binary groups.
Spots show up in the web interface and in the Newznab API like any other release, so Prowlarr, Sonarr and Radarr
can grab them.

Turn it on with `SPOTNET=1`. The next scan pass reads these groups:

| Group | What's in it | What nzbforge does with it |
|---|---|---|
| `free.pt` | The spots: signed posts with title, category, size, description and the message ids of the NZB | Every spot with a valid signature becomes a release. Title, category, size and poster come from the overview (XOVER), so this is fast. The rest of the spot (description, website, image, NZB ids) is read afterwards, `SPOTNET_FULL_PER_PASS` spots per pass. |
| `alt.binaries.ftd` | The NZB files of the spots, compressed | Read only when a spot is downloaded or sent for the first time. After that the NZB is kept in the database like any other release. |
| `free.usenet` | Comments, with an optional rating of 1 to 10 | Comments on spots in the index are read and checked (`SPOTNET_COMMENTS_PER_PASS` per pass). Only signed comments are shown. Their average rating is the spot rating. |
| `free.willey` | Spam reports | A spot reported by `SPOTNET_REPORT_LIMIT` different posters is removed. |

These are Spotweb's defaults (`hdr_group`, `nzb_group`, `comment_group` and `report_group` in
[Spotweb's settings](https://github.com/spotweb/spotweb/blob/develop/lib/services/Upgrade/Services_Upgrade_Settings.php#L233-L236)).
Your Usenet provider has to carry them, with enough retention on `free.pt`.

## Settings

| Option | Default | What it does |
|---|---|---|
| `SPOTNET` | `0` | `1` = read Spotnet on every full scan pass (needs `NNTP_HOST`). |
| `SPOTNET_DAYS` | `30` | The first pull of each Spotnet group starts this many days back (found with a binary search on article numbers, like `INITIAL_DAYS`). Older spots are skipped. `0` = start `INITIAL_ARTICLES` articles back instead. |
| `SPOTNET_FULL_PER_PASS` | `500` | Full spots (description, image, NZB ids) read per pass, newest first. A spot that is downloaded before its turn is read at that moment. |
| `SPOTNET_COMMENTS_PER_PASS` | `500` | Comments read and checked per pass. `0` = don't read comments at all. |
| `SPOTNET_REPORT_LIMIT` | `2` | Remove a spot once this many different posters reported it as spam. `0` = never remove; the number of reports is still shown. |
| `SPOTNET_SPOT_GROUP` | `free.pt` | Group with the spots. |
| `SPOTNET_NZB_GROUP` | `alt.binaries.ftd` | Group with the NZBs. NZBs are read by message id, so this is only used as a fallback group in the NZB. |
| `SPOTNET_COMMENT_GROUP` | `free.usenet` | Group with the comments. |
| `SPOTNET_REPORT_GROUP` | `free.willey` | Group with the spam reports. |

Changing a group name starts that group over from the beginning.

## Signatures

Anybody can post to these groups, so nzbforge only accepts what Spotweb accepts:

- **Spots** need a valid RSA signature from one of Spotnet's public keys, or for self-signed spots (key 7) a
  hashcash on the message id. When the spotter also signed the message id with their own key, that signature
  has to be valid too. The spotter's id (from their public key) is shown next to the poster.
- **Delete messages** from Spotnet moderators (signed with the moderator key) remove a spot. A spotter can remove
  their own spot ("dispose") within 5 days of posting it. Removed spots are remembered and never indexed again.
- **Comments** need a valid signature from the commenter's key.

Spots from before 2011 (unsigned, key 1) and spots with the old encoded subjects are skipped.

## Categories

Spotnet's categories are mapped to Newznab categories the way Spotweb's own Newznab API does:

| Spotnet | Newznab |
|---|---|
| Image, type film | Movies, SD / HD / UHD from the format (DivX, x264, Blu-ray, UHD, ...) |
| Image, type series | TV, SD / HD / UHD |
| Image, type book (ePub, PDF) | Other > Ebook |
| Image, type erotica | XXX |
| Sound | Audio: MP3, Lossless (FLAC, WAV, APE, ...) or Audiobook |
| Games | PC > Games for Windows, Mac and Linux, PC for phones, Console for the rest |
| Applications | PC, PC > Mac |

The spot's subcategories also fill in the details shown in the list: source (WEB-DL, WEBRip, Blu-ray, ...),
spoken language, Dutch or English subtitles, 4K and genres. What the title says comes first.

## Admin tab

![Spotnet status](img/spotnet-admin.png)

The **Spotnet** card shows how far each group has been read, how many spots are in the index, and how many were
removed. **Pull all groups now** also pulls Spotnet. Pulling a single group from the group list doesn't include
Spotnet. `GET /web/spotnet` returns the same as JSON.

## Downloading a spot

The first time a spot is downloaded (from the web interface, the API or with **Send**), nzbforge reads its NZB
from `alt.binaries.ftd`, unpacks it and stores the file list. The NZB you get has the subjects, posters and
groups of the original posts. If the NZB is gone from your provider, the API returns error 300 with the reason.
