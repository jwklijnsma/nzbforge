FROM golang:1.27-trixie@sha256:9e90ede802d84ae4c908cea5ebd9751386bd5c925d94e51c45b38844341e4e50 AS build
WORKDIR /src
# cgo: the SQLite driver compiles SQLite itself, with the FTS5 word index switched on
ENV CGO_ENABLED=1 GOFLAGS=-tags=sqlite_fts5
COPY go.mod go.sum ./
RUN go mod download && go mod verify
COPY . .

FROM build AS test
RUN go vet ./... && go test -race ./...

FROM build AS binary
RUN go build -trimpath -ldflags="-s -w" -o /out/nzbforge ./cmd/nzbforge

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd -r -u 1000 nzbforge && mkdir /data && chown nzbforge /data
COPY --from=binary /out/nzbforge /usr/local/bin/nzbforge
ENV DATABASE_URL=sqlite:////data/nzbforge.db
USER 1000
VOLUME /data
EXPOSE 8000
HEALTHCHECK --interval=60s --timeout=30s --start-period=30s --retries=5 CMD ["nzbforge", "health"]
ENTRYPOINT ["nzbforge"]
CMD ["serve"]
