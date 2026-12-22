# How it works
One container, a few processes: the FrankenPHP web server, the header scanner (`artisan nzbforge:scan`), metadata
lookups (`nzbforge:enrich --loop`) and the scheduler for daily maintenance (`schedule:work`). The scanner starts
automatically when `NNTP_HOST` is set; `SCANNER=0` turns it off, `SCANNER=1` forces it on. Only one scan pass runs
at a time. A background process that dies is restarted.

1. The scanner pulls XOVER headers from your Usenet provider, parses `"file.ext" yEnc (n/N)` subjects and groups them per poster + base name into collections.
2. When a collection is complete (or >= MIN_COMPLETION and idle 2h) it becomes a release, classified into Newznab categories with season/episode parsed from the name.
3. `/api?t=get` builds the NZB on the fly from the stored message-ids.

