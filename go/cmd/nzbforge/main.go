// Command nzbforge is the Go version of the indexer core and Newznab API.
//
//	nzbforge serve               API, plus the scanner when NNTP_HOST is set (SCANNER=0 turns it off)
//	nzbforge scan [--once]       scanner only
//	nzbforge add-group NAME...   add or switch on groups
//	nzbforge health              exit 0 when the server answers (container health check)
package main

import (
	"context"
	"crypto/rand"
	"database/sql"
	"encoding/hex"
	"errors"
	"fmt"
	"log"
	"net/http"
	"os"
	"os/signal"
	"strconv"
	"strings"
	"syscall"
	"time"

	"github.com/jwklijnsma/nzbforge/go/internal/newznab"
	"github.com/jwklijnsma/nzbforge/go/internal/nntp"
	"github.com/jwklijnsma/nzbforge/go/internal/scanner"
	"github.com/jwklijnsma/nzbforge/go/internal/store"
)

func env(name, def string) string {
	if v, ok := os.LookupEnv(name); ok {
		return v
	}
	return def
}

func number(name string, def float64) float64 {
	v := strings.TrimSpace(os.Getenv(name))
	if v == "" {
		return def
	}
	n, err := strconv.ParseFloat(v, 64)
	if err != nil {
		log.Fatalf("%s: %q is not a number", name, v)
	}
	return n
}

func on(name string, def string) bool {
	switch strings.ToLower(strings.TrimSpace(env(name, def))) {
	case "1", "true", "yes", "on":
		return true
	}
	return false
}

func seconds(n float64) time.Duration { return time.Duration(n * float64(time.Second)) }

func config() scanner.Config {
	day := 24 * 3600.0
	return scanner.Config{
		NNTP: nntp.Config{
			Host: os.Getenv("NNTP_HOST"), Port: int(number("NNTP_PORT", 563)),
			User: os.Getenv("NNTP_USER"), Password: os.Getenv("NNTP_PASS"),
			TLS: on("NNTP_SSL", "1"), Compress: on("NNTP_COMPRESS", "1"),
			ConnectTimeout: seconds(number("NNTP_CONNECT_TIMEOUT", 30)), IdleTimeout: seconds(number("NNTP_TIMEOUT", 60)),
		},
		Connections:   max(1, int(number("NNTP_CONNECTIONS", 8))),
		Batch:         max(1, int64(number("SCAN_BATCH", 10000))),
		Initial:       int64(number("INITIAL_ARTICLES", 200000)),
		Interval:      seconds(number("SCAN_INTERVAL", 300)),
		MinCompletion: number("MIN_COMPLETION", 0.90),
		Expire:        seconds(day * number("EXPIRE_DAYS", 3)),
		ExpireBehind:  seconds(3600 * number("EXPIRE_BEHIND_HOURS", 6)),
		CollectionMax: seconds(day * number("COLLECTION_MAX_DAYS", 0)),
		ImportAdult:   on("IMPORT_ADULT", "1"),
	}
}

// ensureAdmin creates the first user of an empty database.
func ensureAdmin(db *sql.DB) error {
	var users int
	if err := db.QueryRow("SELECT count(*) FROM users").Scan(&users); err != nil || users > 0 {
		return err
	}
	key := strings.TrimSpace(os.Getenv("ADMIN_KEY"))
	generated := key == ""
	if generated {
		b := make([]byte, 16)
		rand.Read(b)
		key = hex.EncodeToString(b)
	} else if len(key) < 12 {
		return errors.New("ADMIN_KEY is shorter than 12 characters")
	} else {
		for _, p := range []string{"change-me", "changeme", "replace-me", "your-key", "example"} {
			if strings.HasPrefix(strings.ToLower(key), p) {
				return errors.New("ADMIN_KEY is still the placeholder from the example file")
			}
		}
	}
	if _, err := db.Exec("INSERT INTO users (username, api_key, is_admin) VALUES ('admin', ?, 1)", key); err != nil {
		return err
	}
	if generated { // shown once; a key you set yourself is never written to the log
		fmt.Println("[nzbforge] created admin user, API key:", key)
	}
	return nil
}

func scan(ctx context.Context, db *sql.DB, cfg scanner.Config, once bool) error {
	if cfg.NNTP.Host == "" {
		return errors.New("NNTP_HOST is not set")
	}
	for {
		err := scanner.Pass(ctx, db, cfg)
		if once || ctx.Err() != nil {
			return err
		}
		if err != nil {
			log.Printf("scan: %v", err)
		}
		select {
		case <-ctx.Done():
			return nil
		case <-time.After(cfg.Interval):
		}
	}
}

func run(args []string) error {
	command := "serve"
	if len(args) > 0 {
		command, args = args[0], args[1:]
	}
	addr := env("LISTEN", ":8000")
	if command == "health" {
		client := http.Client{Timeout: 10 * time.Second}
		res, err := client.Get("http://127.0.0.1" + addr[strings.LastIndex(addr, ":"):] + "/healthz")
		if err != nil {
			return err
		}
		res.Body.Close()
		if res.StatusCode != http.StatusOK {
			return errors.New(res.Status)
		}
		return nil
	}

	path, err := store.Path(os.Getenv("DATABASE_URL"))
	if err != nil {
		return err
	}
	db, err := store.Open(path)
	if err != nil {
		return err
	}
	defer db.Close()
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	switch command {
	case "add-group":
		for _, name := range args {
			if _, err := db.Exec(`INSERT INTO groups (name, last_article, active) VALUES (?, 0, 1)
				ON CONFLICT(name) DO UPDATE SET active = 1`, name); err != nil {
				return err
			}
		}
		return nil
	case "scan":
		return scan(ctx, db, config(), len(args) > 0 && args[0] == "--once")
	case "serve":
		if err := ensureAdmin(db); err != nil {
			return err
		}
		cfg := config()
		if cfg.NNTP.Host != "" && env("SCANNER", "1") != "0" {
			go func() {
				if err := scan(ctx, db, cfg, false); err != nil && ctx.Err() == nil {
					log.Printf("scanner stopped: %v", err)
				}
			}()
		}
		allow := newznab.ParseAllowlist(os.Getenv("NZBFORGE_API_ALLOWED_IPS"))
		allow.TrustProxy = on("NZBFORGE_API_TRUST_PROXY", "0")
		mux := http.NewServeMux()
		mux.Handle("GET /api", newznab.Server{DB: db, Allow: allow})
		mux.HandleFunc("GET /healthz", func(w http.ResponseWriter, _ *http.Request) { fmt.Fprint(w, "ok") })
		server := &http.Server{Addr: addr, Handler: mux, ReadHeaderTimeout: 10 * time.Second, IdleTimeout: 2 * time.Minute}
		go func() {
			<-ctx.Done()
			timeout, cancel := context.WithTimeout(context.Background(), 10*time.Second)
			defer cancel()
			server.Shutdown(timeout)
		}()
		log.Printf("listening on %s", addr)
		if err := server.ListenAndServe(); !errors.Is(err, http.ErrServerClosed) {
			return err
		}
		return nil
	}
	return fmt.Errorf("unknown command %q (serve, scan, add-group, health)", command)
}

func main() {
	if err := run(os.Args[1:]); err != nil {
		log.Fatal(err)
	}
}
