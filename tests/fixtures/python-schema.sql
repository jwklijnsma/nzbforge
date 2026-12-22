CREATE TABLE users (
	id INTEGER NOT NULL, 
	username VARCHAR(64) NOT NULL, 
	api_key VARCHAR(64) NOT NULL, 
	is_admin BOOLEAN NOT NULL, 
	PRIMARY KEY (id), 
	UNIQUE (username)
);
CREATE UNIQUE INDEX ix_users_api_key ON users (api_key);
CREATE TABLE groups (
	id INTEGER NOT NULL, 
	name VARCHAR(255) NOT NULL, 
	last_article BIGINT NOT NULL, 
	active BOOLEAN NOT NULL, 
	server_first BIGINT, 
	server_last BIGINT, 
	scanned_at DATETIME, 
	last_error VARCHAR(255), 
	newest_post DATETIME, 
	headers_seen BIGINT, 
	binaries_seen BIGINT, 
	pulled_to DATETIME, 
	PRIMARY KEY (id), 
	UNIQUE (name)
);
CREATE TABLE releases (
	id INTEGER NOT NULL, 
	guid VARCHAR(40) NOT NULL, 
	name VARCHAR(512) NOT NULL, 
	searchname VARCHAR(512) NOT NULL, 
	group_name VARCHAR(255) NOT NULL, 
	poster VARCHAR(255) NOT NULL, 
	posted DATETIME NOT NULL, 
	size BIGINT NOT NULL, 
	category INTEGER NOT NULL, 
	season INTEGER, 
	episode INTEGER, 
	files INTEGER NOT NULL, 
	grabs INTEGER NOT NULL, 
	files_data JSON NOT NULL, 
	title VARCHAR(512), 
	meta_title VARCHAR(512), 
	year INTEGER, 
	imdbid VARCHAR(16), 
	tvdbid INTEGER, 
	tmdbid INTEGER, 
	overview TEXT, 
	poster_url VARCHAR(512), 
	rating FLOAT, 
	nfo TEXT, 
	enriched_at DATETIME, 
	nfo_at DATETIME, 
	genres VARCHAR(255), 
	website VARCHAR(512), 
	resolution VARCHAR(16), 
	source VARCHAR(16), 
	video_codec VARCHAR(16), 
	hdr VARCHAR(64), 
	audio VARCHAR(32), 
	languages VARCHAR(128), 
	subtitles VARCHAR(64), 
	edition VARCHAR(128), 
	release_group VARCHAR(32), 
	info_at DATETIME, 
	spot_msgid VARCHAR(255), 
	spot_nzb JSON, 
	spot_tag VARCHAR(128), 
	spot_description TEXT, 
	spotter_id VARCHAR(32), 
	spot_full_at DATETIME, 
	spot_comments INTEGER, 
	spot_rating FLOAT, 
	spot_reports INTEGER, 
	PRIMARY KEY (id)
);
CREATE UNIQUE INDEX ix_releases_guid ON releases (guid);
CREATE INDEX ix_releases_posted ON releases (posted);
CREATE INDEX ix_releases_tmdbid ON releases (tmdbid);
CREATE INDEX ix_releases_resolution ON releases (resolution);
CREATE INDEX ix_releases_imdbid ON releases (imdbid);
CREATE INDEX ix_releases_source ON releases (source);
CREATE INDEX ix_releases_searchname ON releases (searchname);
CREATE INDEX ix_releases_spot_msgid ON releases (spot_msgid);
CREATE INDEX ix_releases_tvdbid ON releases (tvdbid);
CREATE INDEX ix_releases_category ON releases (category);
CREATE TABLE spotnet_state (
	name VARCHAR(16) NOT NULL, 
	"group" VARCHAR(255) NOT NULL, 
	last_article BIGINT NOT NULL, 
	server_first BIGINT, 
	server_last BIGINT, 
	scanned_at DATETIME, 
	last_error VARCHAR(255), 
	found BIGINT NOT NULL, 
	PRIMARY KEY (name)
);
CREATE TABLE spot_comments (
	id INTEGER NOT NULL, 
	msgid VARCHAR(255) NOT NULL, 
	spot_msgid VARCHAR(255) NOT NULL, 
	posted DATETIME NOT NULL, 
	rating INTEGER NOT NULL, 
	poster VARCHAR(255), 
	spotter_id VARCHAR(32), 
	body TEXT, 
	verified BOOLEAN, 
	PRIMARY KEY (id), 
	UNIQUE (msgid)
);
CREATE INDEX ix_spot_comments_spot_msgid ON spot_comments (spot_msgid);
CREATE TABLE spot_reports (
	id INTEGER NOT NULL, 
	msgid VARCHAR(255) NOT NULL, 
	spot_msgid VARCHAR(255) NOT NULL, 
	reporter VARCHAR(255) NOT NULL, 
	keyword VARCHAR(32) NOT NULL, 
	PRIMARY KEY (id), 
	UNIQUE (msgid)
);
CREATE INDEX ix_spot_reports_spot_msgid ON spot_reports (spot_msgid);
CREATE TABLE spot_blocks (
	msgid VARCHAR(255) NOT NULL, 
	reason VARCHAR(64) NOT NULL, 
	at DATETIME NOT NULL, 
	PRIMARY KEY (msgid)
);
CREATE TABLE collections (
	id INTEGER NOT NULL, 
	group_id INTEGER NOT NULL, 
	poster VARCHAR(255) NOT NULL, 
	base VARCHAR(512) NOT NULL, 
	set_total INTEGER, 
	posted DATETIME NOT NULL, 
	updated DATETIME NOT NULL, 
	data JSON NOT NULL, 
	files JSON, 
	have INTEGER, 
	PRIMARY KEY (id), 
	UNIQUE (group_id, poster, base), 
	FOREIGN KEY(group_id) REFERENCES groups (id)
);
CREATE TABLE collection_chunks (
	id INTEGER NOT NULL, 
	collection_id INTEGER NOT NULL, 
	parts JSON NOT NULL, 
	PRIMARY KEY (id), 
	FOREIGN KEY(collection_id) REFERENCES collections (id) ON DELETE CASCADE
);
CREATE INDEX ix_collection_chunks_collection_id ON collection_chunks (collection_id);
