FROM golang:1.27-trixie AS build
WORKDIR /src
# cgo: the SQLite driver compiles SQLite itself, with the FTS5 word index switched on
ENV CGO_ENABLED=1 GOFLAGS=-tags=sqlite_fts5
COPY . .
# go.sum entries are checked against Go's checksum database
RUN go mod tidy && cat go.sum

FROM build AS test
RUN go vet ./... && go test -race ./...

FROM build AS binary
RUN go build -trimpath -ldflags="-s -w" -o /out/nzbforge ./cmd/nzbforge

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd -r -u 1000 nzbforge && mkdir /data && chown nzbforge /data
COPY --from=binary /out/nzbforge /usr/local/bin/nzbforge
ENV DATABASE_URL=sqlite:////data/nzbforge.db
USER nzbforge
VOLUME /data
EXPOSE 8000
HEALTHCHECK --interval=60s --timeout=30s --start-period=30s --retries=5 CMD ["nzbforge", "health"]
ENTRYPOINT ["nzbforge"]
CMD ["serve"]
