// Package store opens the SQLite database the Python version uses, with the same tables.
package store

import (
	"database/sql"
	_ "embed"
	"fmt"
	"net/url"
	"strings"
	"time"

	_ "github.com/mattn/go-sqlite3"
)

//go:embed schema.sql
var schema string

// TimeLayout is how SQLAlchemy stores DateTime in SQLite (UTC).
const TimeLayout = "2006-01-02 15:04:05.000000"

// Time formats t for the database.
func Time(t time.Time) string { return t.UTC().Format(TimeLayout) }

// Path turns a DATABASE_URL (sqlite:////data/nzbforge.db) into a file path.
func Path(databaseURL string) (string, error) {
	if databaseURL == "" {
		return "nzbforge.db", nil
	}
	path, ok := strings.CutPrefix(databaseURL, "sqlite:///")
	if !ok {
		return "", fmt.Errorf("the Go version supports SQLite only, not %q", strings.SplitN(databaseURL, ":", 2)[0])
	}
	return path, nil
}

// Open opens (or creates) the database. A database made by the current Python version is used as it is.
func Open(path string) (*sql.DB, error) {
	q := url.Values{
		"_journal_mode": {"WAL"}, "_synchronous": {"NORMAL"}, "_busy_timeout": {"30000"},
		"_foreign_keys": {"on"}, "_txlock": {"immediate"},
	}
	db, err := sql.Open("sqlite3", "file:"+(&url.URL{Path: path}).EscapedPath()+"?"+q.Encode())
	if err != nil {
		return nil, err
	}
	var tables int
	if err := db.QueryRow("SELECT count(*) FROM sqlite_master WHERE type='table' AND name='releases'").Scan(&tables); err != nil {
		db.Close()
		return nil, err
	}
	if tables == 0 {
		if err := create(db); err != nil {
			db.Close()
			return nil, fmt.Errorf("creating tables: %w", err)
		}
	}
	return db, nil
}

// create makes all tables or none, so a crash can't leave half a database.
func create(db *sql.DB) error {
	tx, err := db.Begin()
	if err != nil {
		return err
	}
	defer tx.Rollback()
	if _, err := tx.Exec(schema); err != nil {
		return err
	}
	return tx.Commit()
}

// SearchIndexReady reports whether the FTS5 word index covers every release.
func SearchIndexReady(db *sql.DB) bool {
	var ready bool
	err := db.QueryRow(`SELECT CAST(a.value AS INTEGER) >= CAST(b.value AS INTEGER) FROM nzbforge_meta a, nzbforge_meta b
		WHERE a.key = 'fts_built_to' AND b.key = 'fts_build_top'`).Scan(&ready)
	return err == nil && ready
}
