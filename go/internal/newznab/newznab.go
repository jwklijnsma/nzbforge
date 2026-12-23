// Package newznab serves the Newznab API (caps, search, tvsearch, movie, details, get).
package newznab

import (
	"database/sql"
	"encoding/json"
	"fmt"
	"log"
	"net"
	"net/http"
	"net/netip"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/jwklijnsma/nzbforge/go/internal/nzb"
	"github.com/jwklijnsma/nzbforge/go/internal/parse"
	"github.com/jwklijnsma/nzbforge/go/internal/store"
)

const (
	countCap = 10_000
	header   = `<?xml version="1.0" encoding="UTF-8"?>` + "\n"
)

var categories = []struct {
	id   int
	name string
	subs []struct {
		id   int
		name string
	}
}{
	{1000, "Console", nil},
	{2000, "Movies", subs(2030, "SD", 2040, "HD", 2045, "UHD")},
	{3000, "Audio", subs(3010, "MP3", 3030, "Audiobook", 3040, "Lossless")},
	{4000, "PC", subs(4030, "Mac", 4050, "Games")},
	{5000, "TV", subs(5030, "SD", 5040, "HD", 5045, "UHD")},
	{6000, "XXX", nil},
	{7000, "Books", subs(7020, "Ebook")},
	{8000, "Other", nil},
}

func subs(pairs ...any) (out []struct {
	id   int
	name string
}) {
	for i := 0; i < len(pairs); i += 2 {
		out = append(out, struct {
			id   int
			name string
		}{pairs[i].(int), pairs[i+1].(string)})
	}
	return out
}

func catName(id int) string {
	parent := id - id%1000
	for _, c := range categories {
		if c.id != parent {
			continue
		}
		if id == parent {
			return c.name
		}
		for _, s := range c.subs {
			if s.id == id {
				return c.name + " > " + s.name
			}
		}
		return fmt.Sprintf("%s > %d", c.name, id)
	}
	return "Other"
}

// Allowlist limits API keys to some networks (NZBFORGE_API_ALLOWED_IPS).
type Allowlist struct {
	set        bool
	nets       []netip.Prefix
	TrustProxy bool
}

// ParseAllowlist skips entries that are no address or network, so a typo never widens access.
func ParseAllowlist(raw string) Allowlist {
	a := Allowlist{set: strings.TrimSpace(raw) != ""}
	for part := range strings.SplitSeq(strings.ReplaceAll(raw, ";", ","), ",") {
		part = strings.TrimSpace(part)
		if part == "" {
			continue
		}
		if p, err := netip.ParsePrefix(part); err == nil {
			a.nets = append(a.nets, p.Masked())
		} else if ip, err := netip.ParseAddr(part); err == nil {
			a.nets = append(a.nets, netip.PrefixFrom(ip, ip.BitLen()))
		} else {
			log.Printf("NZBFORGE_API_ALLOWED_IPS: ignoring %q (not an IP address or network)", part)
		}
	}
	return a
}

// Allows reports whether the request may use an API key.
func (a Allowlist) Allows(r *http.Request) bool {
	if !a.set {
		return true
	}
	ip, _, err := net.SplitHostPort(r.RemoteAddr)
	if err != nil {
		ip = r.RemoteAddr
	}
	if fwd := r.Header.Values("X-Forwarded-For"); a.TrustProxy && len(fwd) > 0 {
		list := strings.Split(strings.Join(fwd, ","), ",")
		if last := strings.TrimSpace(list[len(list)-1]); last != "" {
			ip = last // the entry the proxy added; earlier ones can be forged
		}
	}
	addr, err := netip.ParseAddr(ip)
	if err != nil {
		return false
	}
	addr = addr.Unmap()
	return slices.ContainsFunc(a.nets, func(p netip.Prefix) bool { return p.Contains(addr) })
}

// Server handles /api.
type Server struct {
	DB    *sql.DB
	Allow Allowlist
}

type release struct {
	guid, name, group, poster, posted, filesData string
	size                                         int64
	category, files, grabs                       int
	season, episode, tvdbid, tmdbid, year        sql.NullInt64
	imdbid, overview, posterURL, spotMsgid       sql.NullString
	rating                                       sql.NullFloat64
}

const columns = `guid, name, coalesce(group_name, ''), coalesce(poster, ''), CAST(posted AS TEXT), coalesce(size, 0),
	coalesce(category, 8000), coalesce(files, 0), coalesce(grabs, 0), season, episode,
	tvdbid, tmdbid, year, imdbid, overview, poster_url, spot_msgid, rating`

func (r *release) scan(row interface{ Scan(...any) error }, extra ...any) error {
	return row.Scan(append([]any{&r.guid, &r.name, &r.group, &r.poster, &r.posted, &r.size, &r.category, &r.files,
		&r.grabs, &r.season, &r.episode, &r.tvdbid, &r.tmdbid, &r.year, &r.imdbid, &r.overview, &r.posterURL,
		&r.spotMsgid, &r.rating}, extra...)...)
}

func (r release) time() time.Time {
	t, _ := time.Parse("2006-01-02 15:04:05.999999", strings.Replace(r.posted, "T", " ", 1))
	return t
}

func (r release) item(base, key string) string {
	link := base + "/api?t=get&id=" + r.guid + "&apikey=" + key
	pub := r.time().Format("Mon, 02 Jan 2006 15:04:05 -0700")
	var attrs strings.Builder
	attr := func(name string, value any) {
		fmt.Fprintf(&attrs, `<newznab:attr name="%s" value="%s"/>`, name, nzb.Escape(fmt.Sprint(value)))
	}
	parent := r.category - r.category%1000
	attr("category", parent)
	if r.category != parent {
		attr("category", r.category)
	}
	attr("size", r.size)
	attr("guid", r.guid)
	attr("files", r.files)
	attr("grabs", r.grabs)
	attr("poster", r.poster)
	attr("group", r.group)
	attr("usenetdate", pub)
	if r.season.Valid {
		attr("season", fmt.Sprintf("S%02d", r.season.Int64))
	}
	if r.episode.Valid {
		attr("episode", fmt.Sprintf("E%02d", r.episode.Int64))
	}
	if len(r.imdbid.String) > 2 {
		attr("imdb", r.imdbid.String[2:])
	}
	if r.tvdbid.Int64 != 0 {
		attr("tvdbid", r.tvdbid.Int64)
	}
	if r.tmdbid.Int64 != 0 {
		attr("tmdbid", r.tmdbid.Int64)
	}
	if r.posterURL.String != "" {
		attr("coverurl", r.posterURL.String)
	}
	if r.rating.Float64 != 0 {
		v := strconv.FormatFloat(r.rating.Float64, 'f', -1, 64)
		if !strings.Contains(v, ".") {
			v += ".0"
		}
		attr("rating", v)
	}
	if r.year.Int64 != 0 {
		attr("year", r.year.Int64)
	}
	description := r.overview.String
	if description == "" {
		description = r.name
	}
	return fmt.Sprintf(`<item><title>%s</title><guid isPermaLink="false">%s</guid><link>%s</link><pubDate>%s</pubDate>`+
		`<category>%s</category><description>%s</description><enclosure url="%s" length="%d" type="application/x-nzb"/>%s</item>`,
		nzb.Escape(r.name), nzb.Escape(r.guid), nzb.Escape(link), pub, nzb.Escape(catName(r.category)),
		nzb.Escape(description), nzb.Escape(link), r.size, attrs.String())
}

func rss(items []release, total, offset int, base, key string) string {
	var b strings.Builder
	b.WriteString(header + `<rss version="2.0" xmlns:atom="http://www.w3.org/2005/Atom" ` +
		`xmlns:newznab="http://www.newznab.com/DTD/2010/feeds/attributes/">` +
		"<channel><title>nzbforge</title><description>nzbforge feed</description>")
	fmt.Fprintf(&b, `<newznab:response offset="%d" total="%d"/>`, offset, total)
	for _, r := range items {
		b.WriteString(r.item(base, key))
	}
	b.WriteString("</channel></rss>")
	return b.String()
}

func caps(base string) string {
	var b strings.Builder
	fmt.Fprintf(&b, header+`<caps><server version="0.1" title="nzbforge" strapline="" email="" url="%s"/>`+
		`<limits max="100" default="50"/><registration available="no" open="no"/><searching>`+
		`<search available="yes" supportedParams="q"/>`+
		`<tv-search available="yes" supportedParams="q,tvdbid,imdbid,season,ep"/>`+
		`<movie-search available="yes" supportedParams="q,imdbid,tmdbid"/></searching><categories>`, nzb.Escape(base))
	for _, c := range categories {
		fmt.Fprintf(&b, `<category id="%d" name="%s">`, c.id, c.name)
		for _, s := range c.subs {
			fmt.Fprintf(&b, `<subcat id="%d" name="%s"/>`, s.id, s.name)
		}
		b.WriteString("</category>")
	}
	b.WriteString("</categories></caps>")
	return b.String()
}

var (
	wordRe     = regexp.MustCompile(`[\p{L}\p{N}]+`)
	nonDigitRe = regexp.MustCompile(`\D`)
)

func digits(s string) (int, bool) {
	n, err := strconv.Atoi(s)
	return n, err == nil && n >= 0 && !strings.HasPrefix(s, "+") && !strings.HasPrefix(s, "-")
}

// conditions builds the WHERE clause of a search; every value is a bound parameter.
func (s Server) conditions(p func(string) string) (string, []any) {
	var conds []string
	var args []any
	add := func(cond string, v ...any) { conds, args = append(conds, cond), append(args, v...) }
	// releases that are not enriched yet still match if they share a parsed title with one that is
	id := func(col string, value any) {
		var title sql.NullString
		s.DB.QueryRow("SELECT title FROM releases WHERE "+col+" = ? AND title IS NOT NULL LIMIT 1", value).Scan(&title)
		if title.String != "" {
			add("("+col+" = ? OR ("+col+" IS NULL AND searchname LIKE ?))", value, parse.SearchName(title.String)+"%")
		} else {
			add(col+" = ?", value)
		}
	}
	for _, col := range []string{"tvdbid", "tmdbid"} {
		if n, ok := digits(p(col)); ok {
			id(col, n)
		}
	}
	if d := nonDigitRe.ReplaceAllString(p("imdbid"), ""); d != "" {
		id("imdbid", "tt"+strings.Repeat("0", max(0, 7-len(d)))+d)
	}
	q := []rune(p("q"))
	text := string(q[:min(len(q), 200)])
	if strings.TrimSpace(text) != "" {
		words := wordRe.FindAllString(strings.ToLower(text), 12)
		if len(words) > 0 && store.SearchIndexReady(s.DB) {
			add("id IN (SELECT rowid FROM releases_fts WHERE releases_fts MATCH ?)", `"`+strings.Join(words, `"* "`)+`"*`)
		} else {
			terms := strings.Fields(strings.NewReplacer("%", " ", "_", " ").Replace(strings.ToLower(text)))
			for _, t := range terms[:min(len(terms), 12)] {
				add("searchname LIKE ?", "%"+t+"%")
			}
		}
	}
	var cats []string
	for c := range strings.SplitSeq(p("cat"), ",") {
		if n, ok := digits(strings.TrimSpace(c)); ok {
			if n%1000 == 0 {
				cats, args = append(cats, "category BETWEEN ? AND ?"), append(args, n, n+999)
			} else {
				cats, args = append(cats, "category = ?"), append(args, n)
			}
		}
	}
	if cats != nil {
		conds = append(conds, "("+strings.Join(cats, " OR ")+")")
	}
	if n, ok := digits(p("season")); ok {
		add("season = ?", n)
	}
	if n, ok := digits(p("ep")); ok {
		add("episode = ?", n)
	}
	if n, ok := digits(p("maxage")); ok {
		add("posted >= ?", store.Time(time.Now().AddDate(0, 0, -min(n, 100_000))))
	}
	if conds == nil {
		return "", args
	}
	return " WHERE " + strings.Join(conds, " AND "), args
}

func (s Server) search(p func(string) string, limit, offset int) ([]release, int, error) {
	where, args := s.conditions(p)
	count := "SELECT count(*) FROM releases"
	if where != "" {
		count = fmt.Sprintf("SELECT min(count(*), %d) FROM (SELECT 1 FROM releases%s LIMIT %d)", countCap, where, countCap+1)
	}
	var total int
	if err := s.DB.QueryRow(count, args...).Scan(&total); err != nil {
		return nil, 0, err
	}
	rows, err := s.DB.Query("SELECT "+columns+" FROM releases"+where+" ORDER BY posted DESC LIMIT ? OFFSET ?",
		append(args, limit, offset)...)
	if err != nil {
		return nil, 0, err
	}
	defer rows.Close()
	var out []release
	for rows.Next() {
		var r release
		if err := r.scan(rows); err != nil {
			return nil, 0, err
		}
		out = append(out, r)
	}
	return out, total, rows.Err()
}

func clamp(v string, def, lo, hi int) int {
	n, err := strconv.Atoi(v)
	if err != nil {
		return def
	}
	return max(lo, min(hi, n))
}

func xml(w http.ResponseWriter, body string) {
	w.Header().Set("Content-Type", "application/xml")
	fmt.Fprint(w, body)
}

func fail(w http.ResponseWriter, code int, description string) {
	xml(w, fmt.Sprintf(header+`<error code="%d" description="%s"/>`, code, nzb.Escape(description)))
}

// ServeHTTP answers /api. Requests are not logged: their URLs carry API keys.
func (s Server) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	q := r.URL.Query()
	scheme := "http"
	if r.TLS != nil || (s.Allow.TrustProxy && r.Header.Get("X-Forwarded-Proto") == "https") {
		scheme = "https"
	}
	base := scheme + "://" + r.Host
	t := q.Get("t")
	if t == "caps" {
		xml(w, caps(base))
		return
	}
	var key string
	if err := s.DB.QueryRow("SELECT api_key FROM users WHERE api_key = ?", q.Get("apikey")).Scan(&key); err != nil {
		fail(w, 100, "Incorrect user credentials")
		return
	}
	if !s.Allow.Allows(r) {
		fail(w, 100, "API key not allowed from this IP address")
		return
	}
	broken := func(err error) {
		log.Printf("api %s: %v", t, err)
		http.Error(w, "internal error", http.StatusInternalServerError)
	}
	switch t {
	case "search", "tvsearch", "movie":
		limit, offset := clamp(q.Get("limit"), 50, 1, 100), clamp(q.Get("offset"), 0, 0, 1_000_000_000)
		items, total, err := s.search(q.Get, limit, offset)
		if err != nil {
			broken(err)
			return
		}
		xml(w, rss(items, total, offset, base, key))
	case "get", "details":
		var rel release
		var filesData string
		row := s.DB.QueryRow("SELECT "+columns+", coalesce(files_data, '[]') FROM releases WHERE guid = ?", q.Get("id"))
		if err := rel.scan(row, &filesData); err == sql.ErrNoRows {
			fail(w, 300, "No such item")
			return
		} else if err != nil {
			broken(err)
			return
		}
		if t == "details" {
			xml(w, rss([]release{rel}, 1, 0, base, key))
			return
		}
		s.get(w, rel, filesData, broken)
	default:
		fail(w, 202, "No such function")
	}
}

func (s Server) get(w http.ResponseWriter, rel release, filesData string, broken func(error)) {
	var files []nzb.File
	if err := json.Unmarshal([]byte(filesData), &files); err != nil {
		broken(err)
		return
	}
	if rel.spotMsgid.String != "" && len(files) == 0 {
		fail(w, 300, "NZB not available: the Go version can't fetch spot NZBs yet")
		return
	}
	body, err := nzb.Build(nzb.Release{Name: rel.name, Poster: rel.poster, Group: rel.group, Posted: rel.time().Unix()}, files)
	if err != nil {
		fail(w, 300, "NZB not available: "+err.Error())
		return
	}
	if _, err := s.DB.Exec("UPDATE releases SET grabs = coalesce(grabs, 0) + 1 WHERE guid = ?", rel.guid); err != nil {
		broken(err)
		return
	}
	w.Header().Set("Content-Type", "application/x-nzb")
	w.Header().Set("Content-Disposition", nzb.ContentDisposition(rel.name))
	fmt.Fprint(w, body)
}
