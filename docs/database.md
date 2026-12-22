# Database

nzbforge uses SQLite (WAL mode, so the web page stays fast while the scanner writes). Keep the file on a
**local disk**, not on NFS/SMB: SQLite's locking doesn't work reliably over network shares.

Tables and new columns are created on start (`db:init`). A database of the earlier Python version is upgraded in
place: point `DATABASE_URL` at it. The word index is then built in the background, and search works meanwhile.

Postgres and MariaDB, which the Python version also supported, are **not** supported. There is no tool to move such a
database to SQLite.
