# Run it

You need Rust 1.99 or later and Node.js (to build the web page).

```bash
npm ci && npm run build                                   # the web page, into public/build
cp .env.example .env                                      # fill in APP_KEY (cargo run -- key:generate --show) and NNTP_*
cargo run --release -- db:init                            # tables; the first run prints or creates the admin key
cargo run --release -- add-group alt.binaries.example     # groups your provider carries
cargo run --release -- serve --host 0.0.0.0 --port 8000   # API + web page + header scanner
# `npm run dev` next to it reloads the web page when you change it
```
