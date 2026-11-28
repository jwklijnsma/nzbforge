# Database

SQLite works out of the box (WAL mode, so the UI stays fast while the scanner writes). Keep the SQLite file on a
**local disk**, not on NFS/SMB: SQLite's locking doesn't work reliably over network shares. For large indexes
(hundreds of active groups, millions of headers) use Postgres or MariaDB.

**Postgres**: `pip install "psycopg[binary]"`, then
```
DATABASE_URL=postgresql+psycopg://nzbforge:password@db-host/nzbforge
```
**MariaDB**: `pip install pymysql`, create the database and user (MySQL 8 is not supported yet: it lacks
`CREATE INDEX IF NOT EXISTS`, which the start-up migration uses):
```sql
CREATE DATABASE nzbforge CHARACTER SET utf8mb4;
CREATE USER 'nzbforge'@'%' IDENTIFIED BY 'password';
GRANT ALL PRIVILEGES ON nzbforge.* TO 'nzbforge'@'%';
```
then
```
DATABASE_URL=mysql+pymysql://nzbforge:password@db-host/nzbforge
```
Tables and new columns are created automatically on start. The container image only includes the SQLite driver;
for Postgres or MariaDB in the container, build your own image with the extra driver added to `backend/requirements.txt`.
