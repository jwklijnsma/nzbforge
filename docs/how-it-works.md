# How it works

The scanner runs as a background thread inside the uvicorn process (one process, one container). It starts
automatically when `NNTP_HOST` is set; `SCANNER=0` turns it off, `SCANNER=1` forces it on. Keep uvicorn at one
worker (the default), or each worker starts its own scanner. To run it separately anyway: `SCANNER=0` for uvicorn
plus `python -m app.scanner`.

1. `scanner.py` pulls XOVER headers from your Usenet provider, parses `"file.ext" yEnc (n/N)` subjects and groups them per poster + base name into collections.
2. When a collection is complete (or >= MIN_COMPLETION and idle 2h) it becomes a `Release`, classified into Newznab categories with season/episode parsed from the name.
3. `/api?t=get` builds the NZB on the fly from the stored message-ids.
