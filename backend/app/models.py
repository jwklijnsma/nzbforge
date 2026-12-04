from datetime import datetime
from sqlalchemy import String, BigInteger, DateTime, JSON, Boolean, ForeignKey, UniqueConstraint, Text, Float
from sqlalchemy.orm import Mapped, mapped_column
from .db import Base


class User(Base):
    __tablename__ = "users"
    id: Mapped[int] = mapped_column(primary_key=True)
    username: Mapped[str] = mapped_column(String(64), unique=True)
    api_key: Mapped[str] = mapped_column(String(64), unique=True, index=True)
    is_admin: Mapped[bool] = mapped_column(Boolean, default=False)


class Group(Base):
    __tablename__ = "groups"
    id: Mapped[int] = mapped_column(primary_key=True)
    name: Mapped[str] = mapped_column(String(255), unique=True)
    last_article: Mapped[int] = mapped_column(BigInteger, default=0)
    active: Mapped[bool] = mapped_column(Boolean, default=True)
    server_first: Mapped[int | None] = mapped_column(BigInteger, nullable=True)  # from the last GROUP reply
    server_last: Mapped[int | None] = mapped_column(BigInteger, nullable=True)
    scanned_at: Mapped[datetime | None] = mapped_column(DateTime, nullable=True)
    last_error: Mapped[str | None] = mapped_column(String(255), nullable=True)
    # For the dead/junk group checks (scanner.py): date of the newest post, headers read and how many of
    # them were binary posts (a yEnc file subject).
    newest_post: Mapped[datetime | None] = mapped_column(DateTime, nullable=True)
    headers_seen: Mapped[int | None] = mapped_column(BigInteger, nullable=True)
    binaries_seen: Mapped[int | None] = mapped_column(BigInteger, nullable=True)
    # Posting date of the newest header saved from this group: how far the pull has come. A collection
    # well behind it gets no more parts, also while old headers are being caught up.
    pulled_to: Mapped[datetime | None] = mapped_column(DateTime, nullable=True)


class Collection(Base):
    """Headers that have been seen but not yet turned into a release."""
    __tablename__ = "collections"
    __table_args__ = (UniqueConstraint("group_id", "poster", "base"),)
    id: Mapped[int] = mapped_column(primary_key=True)
    # No separate indexes on group_id or updated: (group_id, base) covers lookups, release building walks
    # by id. Each extra index cost a write per header batch and per delete on a table of millions of rows.
    group_id: Mapped[int] = mapped_column(ForeignKey("groups.id"))
    poster: Mapped[str] = mapped_column(String(255))
    base: Mapped[str] = mapped_column(String(512))
    set_total: Mapped[int | None] = mapped_column(nullable=True)
    posted: Mapped[datetime] = mapped_column(DateTime)
    updated: Mapped[datetime] = mapped_column(DateTime)  # newest article date
    # Parts from the batch that created it: {filename: {"total": N, "parts": {"1": [msgid, bytes], ...}}}.
    # Later batches append a CollectionChunk instead of rewriting this (which grew with every batch).
    data: Mapped[dict] = mapped_column(JSON, default=dict)
    # Small running totals, so deciding "is it complete?" never loads the part lists.
    files: Mapped[dict | None] = mapped_column(JSON, nullable=True)   # {filename: parts total}
    have: Mapped[int | None] = mapped_column(nullable=True)           # parts seen (data + chunks)


class CollectionChunk(Base):
    """Parts a later batch added to a collection: {filename: {part: [msgid, bytes]}}."""
    __tablename__ = "collection_chunks"
    id: Mapped[int] = mapped_column(primary_key=True)
    collection_id: Mapped[int] = mapped_column(ForeignKey("collections.id", ondelete="CASCADE"), index=True)
    parts: Mapped[dict] = mapped_column(JSON)


class Release(Base):
    __tablename__ = "releases"
    id: Mapped[int] = mapped_column(primary_key=True)
    guid: Mapped[str] = mapped_column(String(40), unique=True, index=True)
    name: Mapped[str] = mapped_column(String(512))
    searchname: Mapped[str] = mapped_column(String(512), index=True)
    group_name: Mapped[str] = mapped_column(String(255))
    poster: Mapped[str] = mapped_column(String(255))
    posted: Mapped[datetime] = mapped_column(DateTime, index=True)
    size: Mapped[int] = mapped_column(BigInteger, default=0)
    category: Mapped[int] = mapped_column(index=True, default=7000)
    season: Mapped[int | None] = mapped_column(nullable=True)
    episode: Mapped[int | None] = mapped_column(nullable=True)
    files: Mapped[int] = mapped_column(default=1)
    grabs: Mapped[int] = mapped_column(default=0)
    # [{"name": str, "total": int, "parts": [[n, msgid, bytes], ...]}]
    files_data: Mapped[list] = mapped_column(JSON)

    # metadata (filled by enrich.py / NFO fetch); all nullable so old databases upgrade in place
    title: Mapped[str | None] = mapped_column(String(512), nullable=True)       # parsed from the release name
    meta_title: Mapped[str | None] = mapped_column(String(512), nullable=True)  # canonical name from TVmaze/TMDB
    year: Mapped[int | None] = mapped_column(nullable=True)
    imdbid: Mapped[str | None] = mapped_column(String(16), nullable=True, index=True)
    tvdbid: Mapped[int | None] = mapped_column(nullable=True, index=True)
    tmdbid: Mapped[int | None] = mapped_column(nullable=True, index=True)
    overview: Mapped[str | None] = mapped_column(Text, nullable=True)
    poster_url: Mapped[str | None] = mapped_column(String(512), nullable=True)
    rating: Mapped[float | None] = mapped_column(Float, nullable=True)
    nfo: Mapped[str | None] = mapped_column(Text, nullable=True)
    enriched_at: Mapped[datetime | None] = mapped_column(DateTime, nullable=True)
    nfo_at: Mapped[datetime | None] = mapped_column(DateTime, nullable=True)
    genres: Mapped[str | None] = mapped_column(String(255), nullable=True)      # "Drama, Crime" (TVmaze/TMDB)
    website: Mapped[str | None] = mapped_column(String(512), nullable=True)     # TVmaze/TMDB page

    # Spotweb-style details parsed from the name (parse.release_info)
    resolution: Mapped[str | None] = mapped_column(String(16), nullable=True, index=True)
    source: Mapped[str | None] = mapped_column(String(16), nullable=True, index=True)
    video_codec: Mapped[str | None] = mapped_column(String(16), nullable=True)
    hdr: Mapped[str | None] = mapped_column(String(64), nullable=True)
    audio: Mapped[str | None] = mapped_column(String(32), nullable=True)
    languages: Mapped[str | None] = mapped_column(String(128), nullable=True)
    subtitles: Mapped[str | None] = mapped_column(String(64), nullable=True)
    edition: Mapped[str | None] = mapped_column(String(128), nullable=True)
    release_group: Mapped[str | None] = mapped_column(String(32), nullable=True)
    info_at: Mapped[datetime | None] = mapped_column(DateTime, nullable=True)

    # Spotnet spots (spotnet.py); empty for releases built from binary headers. A spot's NZB is fetched
    # the first time it is downloaded, then kept in files_data like any other release.
    spot_msgid: Mapped[str | None] = mapped_column(String(255), nullable=True, index=True)
    spot_nzb: Mapped[list | None] = mapped_column(JSON, nullable=True)        # NZB article ids in alt.binaries.ftd
    spot_tag: Mapped[str | None] = mapped_column(String(128), nullable=True)
    spot_description: Mapped[str | None] = mapped_column(Text, nullable=True)
    spotter_id: Mapped[str | None] = mapped_column(String(32), nullable=True)
    spot_full_at: Mapped[datetime | None] = mapped_column(DateTime, nullable=True)  # full spot (HEAD) read
    spot_comments: Mapped[int | None] = mapped_column(nullable=True)
    spot_rating: Mapped[float | None] = mapped_column(Float, nullable=True)  # average of the comments' 1-10
    spot_reports: Mapped[int | None] = mapped_column(nullable=True)


class SpotnetState(Base):
    """Where each Spotnet group (spots, comments, reports) was read up to."""
    __tablename__ = "spotnet_state"
    name: Mapped[str] = mapped_column(String(16), primary_key=True)    # spots / comments / reports
    group: Mapped[str] = mapped_column(String(255))
    last_article: Mapped[int] = mapped_column(BigInteger, default=0)
    server_first: Mapped[int | None] = mapped_column(BigInteger, nullable=True)
    server_last: Mapped[int | None] = mapped_column(BigInteger, nullable=True)
    scanned_at: Mapped[datetime | None] = mapped_column(DateTime, nullable=True)
    last_error: Mapped[str | None] = mapped_column(String(255), nullable=True)
    found: Mapped[int] = mapped_column(BigInteger, default=0)          # spots/comments/reports stored so far


class SpotComment(Base):
    __tablename__ = "spot_comments"
    id: Mapped[int] = mapped_column(primary_key=True)
    msgid: Mapped[str] = mapped_column(String(255), unique=True)
    spot_msgid: Mapped[str] = mapped_column(String(255), index=True)
    posted: Mapped[datetime] = mapped_column(DateTime)
    rating: Mapped[int] = mapped_column(default=0)                     # 1-10, 0 = none
    poster: Mapped[str | None] = mapped_column(String(255), nullable=True)
    spotter_id: Mapped[str | None] = mapped_column(String(32), nullable=True)
    body: Mapped[str | None] = mapped_column(Text, nullable=True)
    verified: Mapped[bool | None] = mapped_column(Boolean, nullable=True)  # None: article not read yet


class SpotReport(Base):
    """Spam report from free.willey."""
    __tablename__ = "spot_reports"
    id: Mapped[int] = mapped_column(primary_key=True)
    msgid: Mapped[str] = mapped_column(String(255), unique=True)
    spot_msgid: Mapped[str] = mapped_column(String(255), index=True)
    reporter: Mapped[str] = mapped_column(String(255))
    keyword: Mapped[str] = mapped_column(String(32))


class SpotBlock(Base):
    """Spots that are never (again) indexed: removed by a moderator or the spotter, or reported too often."""
    __tablename__ = "spot_blocks"
    msgid: Mapped[str] = mapped_column(String(255), primary_key=True)
    reason: Mapped[str] = mapped_column(String(64))
    at: Mapped[datetime] = mapped_column(DateTime)
