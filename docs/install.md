# Run it

```bash
cd backend
python -m venv .venv && source .venv/bin/activate       # Python 3.10+
pip install -r requirements.txt
cp .env.example .env && set -a && source .env && set +a

python -m app.cli add-group alt.binaries.example         # groups your provider carries
uvicorn app.main:app --host 0.0.0.0 --port 8000          # API + UI + header scanner (first start prints/creates the admin key)

cd ../frontend && npm install && npm run build           # UI is then served by uvicorn at :8000
# or `npm run dev` for hot reload on :5173 (proxies to :8000)
```
