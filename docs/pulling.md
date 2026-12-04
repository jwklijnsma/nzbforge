# Pulling groups (Admin tab)

![Pull progress](img/pulling.png)

- **Pull all groups now** wakes the scanner instead of waiting for `SCAN_INTERVAL`; **Pull** on a row pulls just that group.
  While a pull runs you see the current group, a bar for its headers and one for all groups; a small progress pill in the
  top bar shows it from any page.
- **Import all from provider** runs in the background (pattern + minimum articles) with its own progress.
- **Add popular groups** adds the busy binary groups most indexers start with (about 50, only the ones your
  provider carries). **Popular groups only** does the same and switches off every other group; nothing is deleted,
  and you can switch any group on again. Pulling 50 good groups is far faster than thousands of mostly dead ones.
- Set `INITIAL_DAYS` (e.g. `7`) to start new groups at a date, as Spotweb does, instead of a number of headers.
- Set `CATCH_UP_DAYS` (e.g. `7`) to let groups that are far behind jump ahead to that date instead of reading
  everything they missed (a group billions of headers behind would otherwise take days). What lies in between is
  not indexed.
- Groups are switched off by themselves when they are not worth pulling, shown as *Skipped* with the reason:
  a group never pulled whose newest post is older than `SKIP_STALE_DAYS` (30) days is not backfilled at all, and a
  group where fewer than 1% of the first `SKIP_JUNK_AFTER` (50,000) headers are binary posts is stopped. Switching
  such a group on by hand starts its count over.
- Per group: on/off (only active groups are pulled automatically), headers still to pull, last pulled, last error,
  and Remove. Filter by name or show only active / off / skipped / groups with errors.
- API: `POST /web/pull` `{"groups": [...]}` (empty = all active), `GET /web/jobs` (live status),
  `PATCH/DELETE /web/groups/{name}`, `POST /web/groups/import` (now returns 202 and runs in the background).
