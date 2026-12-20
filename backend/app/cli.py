"""python -m app.cli add-group alt.binaries.example
                  | import-groups [PATTERN|popular] [--min-articles N] [--only]
                                       (default: alt.binaries.* with >= 1 article; popular: the busy groups;
                                        --only: switch off every other group)
                  | create-user NAME [--admin] | rotate-key NAME | list
                  | reindex [--since YYYY-MM-DD] [--category N]   (current parser over existing releases)
                  | cleanup                                      (retention, junk, database tidying now)"""
import secrets
import sys

from sqlalchemy import select

from .db import SessionLocal, init_db
from .models import Group, User


def main():
    init_db()
    args = sys.argv[1:] or ["help"]
    cmd, rest = args[0], args[1:]
    with SessionLocal() as db:
        if cmd == "add-group" and rest:
            from .scanner import GROUP_NAME
            if not GROUP_NAME.match(rest[0].lower()):
                sys.exit("not a valid group name (letters, digits and . + _ - only)")
            db.add(Group(name=rest[0].lower()))
            db.commit()
            print("added", rest[0])
        elif cmd == "import-groups":
            from .scanner import HOST, NNTP, PASS, PORT, USE_SSL, USER, import_groups
            minimum = 1
            if "--min-articles" in rest:
                i = rest.index("--min-articles")
                minimum = int(rest[i + 1])
                rest = rest[:i] + rest[i + 2:]
            only = "--only" in rest
            rest = [r for r in rest if r != "--only"]
            pattern = rest[0] if rest else "alt.binaries.*"
            if not HOST:
                sys.exit("NNTP_HOST is not set")
            nntp = NNTP(HOST, PORT, USER, PASS, USE_SSL)
            try:
                added, matched = import_groups(db, nntp, pattern, minimum, only)
            finally:
                nntp.close()
            print(f"{matched} groups match {pattern!r}, {added} new added"
                  + (", every other group switched off" if only and matched else ""))
        elif cmd == "create-user" and rest:
            key = secrets.token_hex(16)
            db.add(User(username=rest[0], api_key=key, is_admin="--admin" in rest))
            db.commit()
            print(f"{rest[0]} API key: {key}")
        elif cmd == "rotate-key" and rest:
            # a new API key for a user whose key leaked; the old one stops working at once
            user = db.scalar(select(User).where(User.username == rest[0]))
            if user is None:
                sys.exit(f"no such user: {rest[0]}")
            key = secrets.token_hex(16)
            user.api_key = key
            db.commit()
            print(f"{rest[0]} new API key: {key}")  # shown once, like create-user
        elif cmd == "reindex":
            import logging
            from datetime import datetime

            from .scanner import reindex
            logging.basicConfig(level=logging.INFO, format="%(asctime)s %(name)s %(message)s")
            since = datetime.fromisoformat(rest[rest.index("--since") + 1]) if "--since" in rest else None
            cat = int(rest[rest.index("--category") + 1]) if "--category" in rest else None
            seen, changed = reindex(db, since, cat)
            print(f"{seen} releases looked at, {changed} changed")
        elif cmd == "cleanup":
            import logging

            from .cleanup import run
            logging.basicConfig(level=logging.INFO, format="%(asctime)s %(name)s %(message)s")
            print(run(db))
        elif cmd == "list":
            for g in db.scalars(select(Group)):
                print("group", g.name, g.last_article)
            for u in db.scalars(select(User)):
                print("user", u.username, "***redacted***", "(admin)" if u.is_admin else "")
        else:
            print(__doc__)


if __name__ == "__main__":
    main()
