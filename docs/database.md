# Database
SQLite works out of the box (WAL mode, so the UI stays fast while the scanner writes). Keep the SQLite file on a
**local disk**, not on NFS/SMB: SQLite's locking doesn't work reliably over network shares. For large indexes
(hundreds of active groups, millions of headers) use Postgres or MariaDB; the container image includes both drivers.

`DATABASE_URL` keeps the form of the earlier Python version, so an existing setting keeps working.

**Postgres**:
```
DATABASE_URL=postgresql://nzbforge:password@db-host/nzbforge
```
**MariaDB**: create the database and user (only MariaDB is supported, not MySQL 8):
```sql
CREATE DATABASE nzbforge CHARACTER SET utf8mb4;
CREATE USER 'nzbforge'@'%' IDENTIFIED BY 'password';
GRANT ALL PRIVILEGES ON nzbforge.* TO 'nzbforge'@'%';
```
then
```
DATABASE_URL=mysql://nzbforge:password@db-host/nzbforge
```
Tables and new columns are created automatically on start.

