// Package scanner reads headers into collections and turns complete ones into releases, like
// backend/app/scanner.py, using the same tables.
package scanner

import (
	"context"
	"crypto/sha1"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"net/mail"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/jwklijnsma/nzbforge/go/internal/nntp"
	"github.com/jwklijnsma/nzbforge/go/internal/nzb"
	"github.com/jwklijnsma/nzbforge/go/internal/parse"
	"github.com/jwklijnsma/nzbforge/go/internal/store"
)

// Config holds the scanner settings, named after the environment variables of the Python version.
type Config struct {
	NNTP                 nntp.Config
	Connections          int
	Batch, Initial       int64
	Interval             time.Duration
	MinCompletion        float64
	Expire, ExpireBehind time.Duration
	CollectionMax        time.Duration // 0 = off
	ImportAdult          bool
}

type post struct {
	parse.Subject
	poster, msgid string
	when          time.Time
	bytes         int64
}

func cut(s string, n int) string {
	if r := []rune(s); len(r) > n {
		return string(r[:n])
	}
	return s
}

func parseDate(s string) time.Time {
	if t, err := mail.ParseDate(s); err == nil {
		return t.UTC()
	}
	return time.Now().UTC()
}

// ParseOverview keeps the XOVER lines that are parts of yEnc files.
func parseOverview(lines []string) []post {
	var out []post
	for _, line := range lines {
		f := strings.Split(strings.ToValidUTF8(line, "\uFFFD"), "\t")
		if len(f) < 7 {
			continue
		}
		s, ok := parse.ParseSubject(f[1])
		if !ok {
			continue
		}
		s.Base = cut(s.Base, 512)
		n, _ := strconv.ParseInt(f[6], 10, 64)
		out = append(out, post{Subject: s, poster: cut(f[2], 255), msgid: f[4], when: parseDate(f[3]), bytes: n})
	}
	return out
}

// parts is {part number: [message id, bytes]}; file is one entry of collections.data.
type parts map[string][2]any
type file struct {
	Total int   `json:"total"`
	Parts parts `json:"parts"`
}

type collection struct {
	id       int64 // 0 for one that is not in the database yet
	poster   string
	base     string
	setTotal int
	posted   time.Time
	updated  time.Time
	files    map[string]int // file name -> parts total
	have     int
	data     map[string]file  // new collections
	added    map[string]parts // parts for an existing one, saved as a chunk
}

func dbTime(s string) time.Time {
	t, _ := time.Parse("2006-01-02 15:04:05.999999", strings.Replace(s, "T", " ", 1))
	return t
}

// find loads the collections of a batch without their part lists.
func find(tx *sql.Tx, group int64, posts []post) (map[[2]string]*collection, error) {
	found := map[[2]string]*collection{}
	seen := map[string]bool{}
	var bases []any
	for _, p := range posts {
		if !seen[p.Base] {
			seen[p.Base] = true
			bases = append(bases, p.Base)
		}
	}
	for chunk := range slices.Chunk(bases, 500) {
		rows, err := tx.Query(`SELECT id, poster, base, coalesce(set_total, 0), CAST(posted AS TEXT), CAST(updated AS TEXT),
			files, coalesce(have, 0), CASE WHEN files IS NULL THEN data END FROM collections
			WHERE group_id = ? AND base IN (?`+strings.Repeat(",?", len(chunk)-1)+`)`, append([]any{group}, chunk...)...)
		if err != nil {
			return nil, err
		}
		for rows.Next() {
			c := &collection{added: map[string]parts{}}
			var posted, updated string
			var files, data sql.NullString
			if err := rows.Scan(&c.id, &c.poster, &c.base, &c.setTotal, &posted, &updated, &files, &c.have, &data); err != nil {
				rows.Close()
				return nil, err
			}
			c.posted, c.updated = dbTime(posted), dbTime(updated)
			if files.Valid && files.String != "null" {
				err = json.Unmarshal([]byte(files.String), &c.files)
			} else { // from before the counters: count the stored parts once
				var old map[string]file
				err = json.Unmarshal([]byte(data.String), &old)
				c.files, c.have = counters(old)
			}
			if err != nil {
				rows.Close()
				return nil, err
			}
			found[[2]string{c.poster, c.base}] = c
		}
		if err := rows.Err(); err != nil {
			return nil, err
		}
	}
	return found, nil
}

func counters(data map[string]file) (map[string]int, int) {
	files, have := map[string]int{}, 0
	for name, f := range data {
		files[name] = f.Total
		have += len(f.Parts)
	}
	return files, have
}

func toJSON(v any) string {
	b, err := json.Marshal(v)
	if err != nil {
		panic(err) // only maps and slices of plain values are passed in
	}
	return string(b)
}

// ingest stores a batch: new collections are inserted; existing ones only get their new parts, as a chunk.
func ingest(tx *sql.Tx, group int64, posts []post) error {
	known, err := find(tx, group, posts)
	if err != nil {
		return err
	}
	var touched []*collection
	seen := map[*collection]bool{}
	for _, p := range posts {
		key := [2]string{p.poster, p.Base}
		c := known[key]
		if c == nil {
			c = &collection{poster: p.poster, base: p.Base, posted: p.when, updated: p.when,
				files: map[string]int{}, data: map[string]file{}}
			known[key] = c
		}
		if !seen[c] {
			seen[c] = true
			touched = append(touched, c)
		}
		n, entry := strconv.Itoa(p.Part), [2]any{p.msgid, p.bytes}
		if c.id == 0 {
			f, ok := c.data[p.File]
			if !ok {
				f = file{Total: p.PartsTotal, Parts: parts{}}
				c.data[p.File] = f
			}
			f.Parts[n] = entry
		} else {
			if c.added[p.File] == nil {
				c.added[p.File] = parts{}
			}
			if _, ok := c.added[p.File][n]; !ok {
				c.added[p.File][n] = entry
				c.have++
			}
			if _, ok := c.files[p.File]; !ok {
				c.files[p.File] = p.PartsTotal
			}
		}
		if c.setTotal == 0 {
			c.setTotal = p.SetTotal
		}
		if p.when.After(c.updated) {
			c.updated = p.when
		}
		if p.when.Before(c.posted) {
			c.posted = p.when
		}
	}
	for _, c := range touched {
		var set any
		if c.setTotal != 0 {
			set = c.setTotal
		}
		if c.id == 0 {
			c.files, c.have = counters(c.data)
			_, err = tx.Exec(`INSERT INTO collections (group_id, poster, base, set_total, posted, updated, data, files, have)
				VALUES (?,?,?,?,?,?,?,?,?)`, group, c.poster, c.base, set, store.Time(c.posted), store.Time(c.updated),
				toJSON(c.data), toJSON(c.files), c.have)
		} else {
			if _, err = tx.Exec(`UPDATE collections SET set_total=?, posted=?, updated=?, files=?, have=? WHERE id=?`,
				set, store.Time(c.posted), store.Time(c.updated), toJSON(c.files), c.have, c.id); err == nil {
				_, err = tx.Exec("INSERT INTO collection_chunks (collection_id, parts) VALUES (?,?)", c.id, toJSON(c.added))
			}
		}
		if err != nil {
			return err
		}
	}
	return nil
}

// Per collection, counted by SQLite from the stored JSON (the query of the Python version).
const statsSQL = `
SELECT c.id, c.group_id, coalesce(c.set_total, 0), CAST(c.updated AS TEXT),
  CASE WHEN c.files IS NOT NULL THEN coalesce(c.have, 0)
       ELSE (SELECT count(*) FROM json_each(c.data) d, json_each(d.value, '$.parts')) END,
  CASE WHEN c.files IS NOT NULL THEN (SELECT total(value) FROM json_each(c.files))
       ELSE (SELECT total(json_extract(value, '$.total')) FROM json_each(c.data)) END,
  (SELECT count(*) FROM json_each(coalesce(c.files, c.data))),
  (SELECT count(*) FROM json_each(coalesce(c.files, c.data)) WHERE lower(key) NOT LIKE '%.par2')
FROM collections c WHERE c.id > ? ORDER BY c.id LIMIT 20000`

type stats struct {
	id, group     int64
	setTotal      int
	updated       time.Time
	have          int
	want          float64
	nfiles, nmain int
}

type verdict int

const (
	wait verdict = iota
	ready
	stale
)

// judge decides on a collection. behind is how far the group's pull has passed it in posting time.
func (cfg Config) judge(now time.Time, s stats, pulledTo time.Time) verdict {
	idle := now.Sub(s.updated)
	behind := idle
	if !pulledTo.IsZero() {
		behind = pulledTo.Sub(s.updated)
	}
	if idle < 10*time.Minute || behind < 10*time.Minute {
		return wait
	}
	comp := 0.0
	if s.want > 0 {
		comp = min(1, float64(s.have)/s.want)
	}
	switch {
	case comp >= 0.99 && (s.setTotal == 0 || s.nfiles >= s.setTotal),
		comp >= cfg.MinCompletion && s.nmain > 0 && idle > 2*time.Hour && behind > 2*time.Hour:
		return ready
	case idle > cfg.Expire && behind > cfg.ExpireBehind,
		cfg.CollectionMax > 0 && idle > cfg.CollectionMax:
		return stale
	}
	return wait
}

func makeRelease(tx *sql.Tx, cfg Config, id, groupID int64) (bool, error) {
	var group, poster, base, posted, data string
	var files sql.NullString
	if err := tx.QueryRow(`SELECT g.name, c.poster, c.base, CAST(c.posted AS TEXT), c.data, c.files
		FROM collections c JOIN groups g ON g.id = c.group_id WHERE c.id = ? AND g.id = ?`, id, groupID).
		Scan(&group, &poster, &base, &posted, &data, &files); err != nil {
		return false, err
	}
	guid := fmt.Sprintf("%x", sha1.Sum([]byte(group+"|"+poster+"|"+base)))
	var exists int
	if err := tx.QueryRow("SELECT count(*) FROM releases WHERE guid = ?", guid).Scan(&exists); err != nil || exists > 0 {
		return false, err
	}

	// all parts: the collection's own data plus every chunk
	all := map[string]file{}
	totals := map[string]int{}
	if err := json.Unmarshal([]byte(data), &all); err != nil {
		return false, err
	}
	if files.Valid {
		if err := json.Unmarshal([]byte(files.String), &totals); err != nil {
			return false, err
		}
	}
	rows, err := tx.Query("SELECT parts FROM collection_chunks WHERE collection_id = ? ORDER BY id", id)
	if err != nil {
		return false, err
	}
	defer rows.Close()
	for rows.Next() {
		var raw string
		var chunk map[string]parts
		if err := rows.Scan(&raw); err != nil {
			return false, err
		}
		if err := json.Unmarshal([]byte(raw), &chunk); err != nil {
			return false, err
		}
		for name, ps := range chunk {
			f, ok := all[name]
			if !ok {
				f = file{Total: totals[name], Parts: parts{}}
			}
			for k, v := range ps {
				f.Parts[k] = v
			}
			all[name] = f
		}
	}
	if err := rows.Err(); err != nil {
		return false, err
	}

	names := make([]string, 0, len(all))
	for name := range all {
		names = append(names, name)
	}
	slices.Sort(names)
	var out []nzb.File
	var size int64
	main := 0
	for _, name := range names {
		f := all[name]
		if f.Total == 0 {
			f.Total = totals[name]
		}
		if f.Total == 0 {
			f.Total = len(f.Parts)
		}
		nf := nzb.File{Name: name, Total: f.Total}
		for k, v := range f.Parts {
			n, err := strconv.Atoi(k)
			if err != nil {
				return false, err
			}
			nf.Parts = append(nf.Parts, [3]any{n, v[0], v[1]})
			size += nzb.Number(v[1], 0)
		}
		slices.SortFunc(nf.Parts, func(a, b [3]any) int { return a[0].(int) - b[0].(int) })
		out = append(out, nf)
		if !strings.HasSuffix(strings.ToLower(name), ".par2") {
			main++
		}
	}

	class := parse.Categorize(base, parse.FileExts(names))
	if !cfg.ImportAdult && class.Category >= 6000 && class.Category < 7000 {
		return false, nil
	}
	title, year := parse.ExtractTitle(base)
	info := parse.ReleaseInfo(base)
	null := func(s string) any {
		if s == "" {
			return nil
		}
		return s
	}
	optional := func(n, none int) any {
		if n == none {
			return nil
		}
		return n
	}
	_, err = tx.Exec(`INSERT INTO releases (guid, name, searchname, group_name, poster, posted, size, category, season,
		episode, files, grabs, files_data, title, year, info_at, resolution, source, video_codec, hdr, audio, languages,
		subtitles, edition, release_group) VALUES (?,?,?,?,?,?,?,?,?,?,?,0,?,?,?,?,?,?,?,?,?,?,?,?,?)`,
		guid, base, parse.SearchName(base), group, poster, store.Time(dbTime(posted)), size, class.Category,
		optional(class.Season, -1), optional(class.Episode, -1), max(main, 1), toJSON(out), null(title),
		optional(year, 0), store.Time(time.Now()), null(info.Resolution), null(info.Source), null(info.VideoCodec),
		null(info.HDR), null(info.Audio), null(info.Languages), null(info.Subtitles), null(info.Edition),
		null(info.ReleaseGroup))
	return err == nil, err
}

// Finalize turns complete collections into releases and drops stale ones.
func Finalize(ctx context.Context, db *sql.DB, cfg Config) (made int, err error) {
	var after int64
	for ctx.Err() == nil {
		n, last, err := finalizeChunk(db, cfg, after)
		made += n
		if err != nil || last == 0 {
			return made, err
		}
		after = last
	}
	return made, ctx.Err()
}

// finalizeChunk handles one transaction's worth of collections; last is 0 when there were none left.
func finalizeChunk(db *sql.DB, cfg Config, after int64) (made int, last int64, err error) {
	tx, err := db.Begin()
	if err != nil {
		return 0, 0, err
	}
	defer tx.Rollback()

	pulled := map[int64]time.Time{}
	rows, err := tx.Query("SELECT id, coalesce(CAST(pulled_to AS TEXT), '') FROM groups")
	if err != nil {
		return 0, 0, err
	}
	for rows.Next() {
		var id int64
		var at string
		if err := rows.Scan(&id, &at); err != nil {
			rows.Close()
			return 0, 0, err
		}
		pulled[id] = dbTime(at)
	}
	rows.Close()

	rows, err = tx.Query(statsSQL, after)
	if err != nil {
		return 0, 0, err
	}
	var all []stats
	for rows.Next() {
		var s stats
		var updated string
		if err := rows.Scan(&s.id, &s.group, &s.setTotal, &updated, &s.have, &s.want, &s.nfiles, &s.nmain); err != nil {
			rows.Close()
			return 0, 0, err
		}
		s.updated = dbTime(updated)
		all = append(all, s)
	}
	rows.Close()
	if err := rows.Err(); err != nil || len(all) == 0 {
		return 0, 0, err
	}

	now := time.Now().UTC()
	for _, s := range all {
		v := cfg.judge(now, s, pulled[s.group])
		if v == wait {
			continue
		}
		if v == ready {
			ok, err := makeRelease(tx, cfg, s.id, s.group)
			if err != nil {
				return 0, 0, fmt.Errorf("collection %d: %w", s.id, err)
			}
			if ok {
				made++
			}
		}
		if _, err := tx.Exec("DELETE FROM collection_chunks WHERE collection_id = ?", s.id); err != nil {
			return 0, 0, err
		}
		if _, err := tx.Exec("DELETE FROM collections WHERE id = ?", s.id); err != nil {
			return 0, 0, err
		}
	}
	if err := tx.Commit(); err != nil {
		return 0, 0, err
	}
	return made, all[len(all)-1].id, nil
}

type group struct {
	id, lastArticle int64
	name            string
}

// Pass pulls every active group once, then builds releases.
func Pass(ctx context.Context, db *sql.DB, cfg Config) error {
	rows, err := db.QueryContext(ctx, "SELECT id, name, coalesce(last_article, 0) FROM groups WHERE active = 1 ORDER BY name")
	if err != nil {
		return err
	}
	var groups []group
	for rows.Next() {
		var g group
		if err := rows.Scan(&g.id, &g.name, &g.lastArticle); err != nil {
			rows.Close()
			return err
		}
		groups = append(groups, g)
	}
	rows.Close()

	var failed []error
	pool := newPool(cfg)
	defer pool.close()
	for _, g := range groups {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		if err := scanGroup(ctx, db, pool, cfg, g); err != nil {
			failed = append(failed, fmt.Errorf("%s: %w", g.name, err))
			if _, err := db.Exec("UPDATE groups SET last_error = ? WHERE id = ?", cut(err.Error(), 255), g.id); err != nil {
				return err
			}
		}
	}
	made, err := Finalize(ctx, db, cfg)
	log.Printf("finalize: %d releases created", made)
	return errors.Join(append(failed, err)...)
}

// pool hands out up to cfg.Connections open connections.
type pool struct {
	cfg  Config
	free chan *nntp.Conn // nil means "a slot without a connection"
}

func newPool(cfg Config) *pool {
	p := &pool{cfg: cfg, free: make(chan *nntp.Conn, max(1, cfg.Connections))}
	for range cap(p.free) {
		p.free <- nil
	}
	return p
}

func (p *pool) close() {
	for range cap(p.free) {
		if c := <-p.free; c != nil {
			c.Close()
		}
	}
}

// do runs fn on a connection with the group selected, and tries once more on a new one if it broke.
func (p *pool) do(name string, fn func(c *nntp.Conn, first, last int64) error) error {
	c := <-p.free
	defer func() { p.free <- c }()
	var err error
	for range 2 {
		if c == nil {
			if c, err = nntp.Dial(p.cfg.NNTP); err != nil {
				continue
			}
		}
		var first, last int64
		if first, last, err = c.Group(name); err == nil {
			err = fn(c, first, last)
		}
		var refused *nntp.Refused
		if err == nil || errors.As(err, &refused) {
			return err
		}
		c.Close()
		c = nil
	}
	return err
}

func scanGroup(ctx context.Context, db *sql.DB, p *pool, cfg Config, g group) error {
	var first, last int64
	if err := p.do(g.name, func(_ *nntp.Conn, a, b int64) error { first, last = a, b; return nil }); err != nil {
		return err
	}
	if _, err := db.Exec("UPDATE groups SET server_first = ?, server_last = ?, last_error = NULL WHERE id = ?",
		first, last, g.id); err != nil {
		return err
	}
	at := g.lastArticle
	if at > last {
		at = 0 // the provider renumbered
	}
	start := at + 1
	if at == 0 {
		start = max(first, last-cfg.Initial)
	}

	type batch struct {
		to    int64
		posts []post
		count int
		err   error
	}
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	// batches are fetched in parallel and saved in order, so last_article only moves over saved headers
	queue := make(chan chan batch, max(1, cfg.Connections))
	go func() {
		defer close(queue)
		for a := start; last > 0 && a <= last; a += cfg.Batch {
			b := min(a+cfg.Batch-1, last)
			result := make(chan batch, 1)
			select {
			case queue <- result:
			case <-ctx.Done():
				return
			}
			go func() {
				out := batch{to: b}
				out.err = p.do(g.name, func(c *nntp.Conn, _, _ int64) error {
					lines, err := c.Xover(a, b)
					out.count, out.posts = len(lines), parseOverview(lines)
					return err
				})
				result <- out
			}()
		}
	}()

	var failed error
	for result := range queue {
		b := <-result
		if failed != nil {
			continue // wait for the running fetches, save nothing past the gap
		}
		if b.err == nil {
			b.err = save(db, g.id, b.to, b.count, b.posts)
		}
		if b.err != nil {
			failed = b.err
			cancel()
			continue
		}
		log.Printf("%s: %d/%d", g.name, b.to, last)
	}
	if failed != nil {
		return failed
	}
	_, err := db.Exec("UPDATE groups SET scanned_at = ? WHERE id = ?", store.Time(time.Now()), g.id)
	return err
}

// save stores headers and the new position in one transaction.
func save(db *sql.DB, groupID, to int64, count int, posts []post) error {
	tx, err := db.Begin()
	if err != nil {
		return err
	}
	defer tx.Rollback()
	if err := ingest(tx, groupID, posts); err != nil {
		return err
	}
	var newest any
	if len(posts) > 0 {
		t := posts[0].when
		for _, p := range posts {
			if p.when.After(t) {
				t = p.when
			}
		}
		newest = store.Time(t)
	}
	if _, err := tx.Exec(`UPDATE groups SET last_article = ?, headers_seen = coalesce(headers_seen, 0) + ?,
		binaries_seen = coalesce(binaries_seen, 0) + ?,
		pulled_to = CASE WHEN ?4 IS NULL THEN pulled_to WHEN pulled_to IS NULL OR pulled_to < ?4 THEN ?4 ELSE pulled_to END
		WHERE id = ?`, to, count, len(posts), newest, groupID); err != nil {
		return err
	}
	return tx.Commit()
}
