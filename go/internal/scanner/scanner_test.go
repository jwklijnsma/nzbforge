package scanner_test

import (
	"bufio"
	"bytes"
	"compress/zlib"
	"context"
	"encoding/xml"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/jwklijnsma/nzbforge/go/internal/newznab"
	"github.com/jwklijnsma/nzbforge/go/internal/nntp"
	"github.com/jwklijnsma/nzbforge/go/internal/scanner"
	"github.com/jwklijnsma/nzbforge/go/internal/store"
)

// testKey is built here so secret scanners don't take it for a real one.
var testKey = strings.Repeat("k", 24)

// overview builds XOVER lines for one two-part file and its par2, posted yesterday.
func overview() []string {
	date := time.Now().UTC().Add(-24 * time.Hour).Format(time.RFC1123Z)
	line := func(n int, subject string) string {
		return fmt.Sprintf("%d\t%s\tposter@example.com\t%s\t<a%d@test>\t\t1000\t10", n, subject, date, n)
	}
	return []string{
		line(1, `[1/2] - "Some.Show.S01E02.1080p.WEB-DL.mkv" yEnc (1/2)`),
		line(2, `[1/2] - "Some.Show.S01E02.1080p.WEB-DL.mkv" yEnc (2/2)`),
		line(3, `[2/2] - "Some.Show.S01E02.1080p.WEB-DL.par2" yEnc (1/1)`),
		line(4, `not a binary post`),
	}
}

// serve is a news server with one group. ending says how a compressed reply is finished.
func serve(t *testing.T, compress bool, ending string) int {
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { l.Close() })
	lines := overview()
	handle := func(c net.Conn) {
		defer c.Close()
		fmt.Fprint(c, "200 ready\r\n")
		for in := bufio.NewScanner(c); in.Scan(); {
			cmd := in.Text()
			switch {
			case strings.HasPrefix(cmd, "XFEATURE"):
				if compress {
					fmt.Fprint(c, "290 ok\r\n")
				} else {
					fmt.Fprint(c, "500 no\r\n")
				}
			case strings.HasPrefix(cmd, "GROUP"):
				fmt.Fprint(c, "211 4 1 4 alt.test\r\n")
			case strings.HasPrefix(cmd, "XOVER"):
				var a, b int
				fmt.Sscanf(cmd, "XOVER %d-%d", &a, &b)
				text := strings.Join(lines[a-1:b], "\r\n") + "\r\n"
				fmt.Fprint(c, "224 overview\r\n")
				if !compress {
					fmt.Fprint(c, text+".\r\n")
					continue
				}
				var buf bytes.Buffer
				z := zlib.NewWriter(&buf)
				z.Write([]byte(text))
				switch ending {
				case "closed+dot":
					z.Close()
					buf.WriteString(".\r\n")
				case "closed":
					z.Close()
				case "open":
					z.Write([]byte(".\r\n"))
					z.Flush()
				}
				c.Write(buf.Bytes())
			default:
				return
			}
		}
	}
	go func() {
		for {
			c, err := l.Accept()
			if err != nil {
				return
			}
			go handle(c)
		}
	}()
	return l.Addr().(*net.TCPAddr).Port
}

func TestScanSearchAndDownload(t *testing.T) {
	for name, server := range map[string]struct {
		compress bool
		ending   string
	}{"plain": {}, "zlib+dot": {true, "closed+dot"}, "zlib": {true, "closed"}, "flushed": {true, "open"}} {
		t.Run(name, func(t *testing.T) {
			db, err := store.Open(filepath.Join(t.TempDir(), "n.db"))
			if err != nil {
				t.Fatal(err)
			}
			defer db.Close()
			for _, q := range []string{
				"INSERT INTO groups (name, last_article, active) VALUES ('alt.test', 0, 1)",
				"INSERT INTO users (username, api_key, is_admin) VALUES ('admin', '" + testKey + "', 1)",
			} {
				if _, err := db.Exec(q); err != nil {
					t.Fatal(err)
				}
			}
			cfg := scanner.Config{
				NNTP: nntp.Config{Host: "127.0.0.1", Port: serve(t, server.compress, server.ending), Compress: true,
					ConnectTimeout: time.Second, IdleTimeout: 3 * time.Second},
				Connections: 2, Batch: 2, Initial: 100, MinCompletion: 0.9, Expire: 72 * time.Hour,
				ExpireBehind: 6 * time.Hour, ImportAdult: true,
			}
			// the group's pull has to be past the post before it counts as complete
			if _, err := db.Exec("UPDATE groups SET pulled_to = ?", store.Time(time.Now())); err != nil {
				t.Fatal(err)
			}
			if err := scanner.Pass(context.Background(), db, cfg); err != nil {
				t.Fatal(err)
			}

			api := httptest.NewServer(newznab.Server{DB: db})
			defer api.Close()
			get := func(query url.Values) (string, *http.Response) {
				query.Set("apikey", testKey)
				res, err := http.Get(api.URL + "/api?" + query.Encode())
				if err != nil {
					t.Fatal(err)
				}
				defer res.Body.Close()
				var body bytes.Buffer
				body.ReadFrom(res.Body)
				return body.String(), res
			}
			feed, _ := get(url.Values{"t": {"tvsearch"}, "q": {"some show"}, "season": {"1"}, "ep": {"2"}, "cat": {"5000"}})
			var rss struct {
				Items []struct {
					Title string `xml:"title"`
					GUID  string `xml:"guid"`
				} `xml:"channel>item"`
			}
			if err := xml.Unmarshal([]byte(feed), &rss); err != nil || len(rss.Items) != 1 {
				t.Fatalf("want one result, got %v: %s", err, feed)
			}
			if rss.Items[0].Title != "Some.Show.S01E02.1080p.WEB-DL" {
				t.Fatal(rss.Items[0].Title)
			}
			doc, res := get(url.Values{"t": {"get"}, "id": {rss.Items[0].GUID}})
			if res.Header.Get("Content-Type") != "application/x-nzb" || strings.Count(doc, "<segment ") != 3 {
				t.Fatal(doc)
			}
		})
	}
}

func TestKeyAndAllowlist(t *testing.T) {
	db, err := store.Open(filepath.Join(t.TempDir(), "n.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.Exec("INSERT INTO users (username, api_key, is_admin) VALUES ('a', ?, 1)", testKey); err != nil {
		t.Fatal(err)
	}
	for _, c := range []struct{ key, allowed, want string }{
		{"wrong", "", "Incorrect user credentials"},
		{testKey, "192.168.1.0/24", "not allowed from this IP"},
		{testKey, "nonsense", "not allowed from this IP"},
		{testKey, "192.0.2.1", "<rss"}, // httptest requests come from 192.0.2.1
	} {
		w := httptest.NewRecorder()
		newznab.Server{DB: db, Allow: newznab.ParseAllowlist(c.allowed)}.ServeHTTP(w,
			httptest.NewRequest("GET", "/api?t=search&apikey="+c.key, nil))
		if !strings.Contains(w.Body.String(), c.want) {
			t.Errorf("%q with %q: %s", c.key, c.allowed, w.Body)
		}
	}
}
