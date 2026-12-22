//! Spotnet against signed articles
//! (`tests/fixtures/spotnet.json`), and against a scripted news server.

use std::sync::Arc;

use app::runtime::Jobs;
use app::schema;
use app::spotnet::parse::{self, Subcats};
use app::spotnet::{self, Feed, Settings};
use app::usenet::nntp::{Connector, Nntp, Pool};
use laravel::Application;
use laravel::db::{self, col};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

fn application() -> Application {
    app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite::memory:"),
        ])
        .with_config(|config, _| {
            let mut memory = laravel::config::database::ConnectionConfig::new("sqlite::memory:");
            memory.max_connections = 1;
            memory.idle_timeout = None;
            memory.max_lifetime = None;
            config.database.default = "memory".into();
            config.database.add_connection("memory", memory);
        })
        .create()
}

fn fixtures() -> Value {
    serde_json::from_str(include_str!("fixtures/spotnet.json")).unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

/// Latin-1 text of the fixtures as the bytes a server sends.
fn lines(value: &Value) -> Vec<Vec<u8>> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|line| parse::raw(text(line)))
        .collect()
}

fn settings() -> Settings {
    let mut settings = spotnet::settings();
    settings.keys = vec![(2, text(&fixtures()["moderator_public_modulus"]).to_string())];
    settings.days = 0;
    settings
}

fn header(line: &str, msgid: &str) -> Option<parse::Spot> {
    let fields: Vec<&str> = line.split('\t').collect();
    parse::parse_header(fields[1], fields[2], msgid, &settings().keys)
}

#[test]
fn signatures_and_hashes() {
    let f = fixtures();
    let (key, other) = (
        text(&f["spotter_public_modulus"]),
        text(&f["other_public_modulus"]),
    );
    let signature = text(&f["signature"]["signature"]);
    assert!(parse::rsa_verify(b"hello", signature, key, "AQAB"));
    assert!(!parse::rsa_verify(b"hellO", signature, key, "AQAB"));
    assert!(!parse::rsa_verify(b"hello", signature, other, "AQAB"));
    assert!(!parse::rsa_verify(b"hello", "", key, "AQAB"));
    // A "key" too big to be one is refused before any arithmetic.
    assert!(!parse::rsa_verify(
        b"hello",
        signature,
        &"A".repeat(2000),
        "AQAB"
    ));
    assert!(!parse::hashcash_ok(text(&f["no_hashcash_id"])));
    assert!(parse::hashcash_ok(text(&f["film"]["id"])));
    // The values these articles stand for.
    for (value, id) in [
        ("abcd", "G33FcA"),
        ("xyz12345", "nq3DZw"),
        ("uiyChPV23egu", "hHaSDg"),
    ] {
        assert_eq!(parse::spotter_id(value), id);
    }
    assert_eq!(
        parse::parse_subcats("a09b04c00d05d11z01"),
        Subcats::from([
            ('a', vec![9]),
            ('b', vec![4]),
            ('c', vec![0]),
            ('d', vec![5, 11]),
            ('z', vec![1])
        ])
    );
}

#[test]
fn spot_headers_are_verified() {
    let f = fixtures();
    let (line, msgid) = (text(&f["film"]["line"]), text(&f["film"]["id"]));
    let spot = header(line, msgid).expect("a signed spot");
    assert_eq!(spot.title, "Ftdtest Film (2024) 1080p");
    assert_eq!(
        (spot.tag.as_str(), spot.poster.as_str()),
        ("GRP", "Spotter")
    );
    assert_eq!((spot.category, spot.size), (0, 1_234_567));
    assert_eq!(
        spot.spotter_id,
        parse::spotter_id(text(&f["spotter_public_modulus"]))
    );
    // No hashcash, or signed for another message id: refused.
    assert!(header(line, "nohashcash@spot.net").is_none());
    assert!(header(line, text(&f["serie"]["id"])).is_none());
    assert!(header("1\ttitle\tnobody\tdate\t<a@b>", "a@b").is_none());
}

#[test]
fn categories_and_details() {
    for (category, subcats, title, newznab) in [
        (0, "a09b04z00", "Film 1080p", 2040),
        (0, "a15z00", "Film", 2045),
        (0, "a00z01", "Serie", 5030),
        (0, "a05", "Boek", 7020),
        (0, "a00d23", "x", 6000),
        (1, "a02", "Album", 3040),
        (1, "a00", "Album", 3010),
        (2, "a00", "Game", 4050),
        (3, "a01", "App", 4030),
    ] {
        let sub = parse::parse_subcats(subcats);
        assert_eq!(
            parse::spot_category(category, &sub, title),
            newznab,
            "{subcats} {title}"
        );
    }
    let (info, genres) = parse::spot_info(0, &parse::parse_subcats("a15b11c02c11d17z00"), "Film");
    assert_eq!(info.source.as_deref(), Some("WEB-DL"));
    assert_eq!(info.resolution.as_deref(), Some("2160p"));
    assert_eq!(info.languages.as_deref(), Some("Dutch"));
    assert_eq!(info.subtitles.as_deref(), Some("Dutch"));
    assert_eq!(genres.as_deref(), Some("Science Fiction"));
}

#[test]
fn full_spot_and_nzb() {
    let f = fixtures();
    let full = parse::parse_full(&lines(&f["head"]));
    assert_eq!(full.description, "Mooi & goed\ntweede regel");
    assert_eq!(full.image, "https://img.example/p.jpg");
    assert_eq!(full.website, "https://www.imdb.com/title/tt0000001/");
    assert_eq!(full.nzb, ["nzb1@spot.net", "nzb2@spot.net"]);

    let bodies: Vec<_> = f["nzb_bodies"]
        .as_array()
        .unwrap()
        .iter()
        .map(lines)
        .collect();
    let xml = parse::decode_nzb(&bodies).unwrap();
    let files = parse::parse_nzb(&xml, "alt.binaries.ftd").unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0]["name"], "dune.mkv");
    assert_eq!(
        files[0]["parts"][0],
        serde_json::json!([1, "p1@up", 750_000])
    );
    assert_eq!(parse::files_of(&files), (1, 1_451_000));
    assert!(parse::decode_nzb(&[vec![b"not compressed".to_vec()]]).is_err());

    let comment = &f["comment"];
    let (spotter, poster) = parse::verify_comment(
        text(&comment["id"]),
        &lines(&comment["head"]),
        &lines(&comment["body"]),
    );
    assert_eq!(poster, "Lezer");
    assert_eq!(
        spotter,
        Some(parse::spotter_id(text(&f["spotter_public_modulus"])))
    );
    assert_eq!(
        parse::comment_ref("abc.8.1.2.x@spot.net")
            .map(|c| c.0)
            .as_deref(),
        Some("abc@spot.net")
    );
}

async fn count(table: &'static str) -> u64 {
    db::table(table).count().await.unwrap()
}

async fn has(msgid: &str) -> bool {
    db::table("releases")
        .filter(col("spot_msgid").eq(msgid.to_string()))
        .count()
        .await
        .unwrap()
        > 0
}

fn report(number: u32, spot: &str, who: &str) -> String {
    format!(
        "{number}\tSPAM <{spot}> spam\t{who} <r@spot.net>\tMon, 30 Nov 2026 12:00:00 +0000\t<rep{number}@spot.net>"
    )
}

#[laravel::test(app = application)]
async fn spots_are_stored_moderated_and_reported(_app: Application) -> laravel::Result<()> {
    schema::create().await?;
    let f = fixtures();
    let settings = settings();
    let line = |name: &str| text(&f[name]["line"]).to_string();
    let id = |name: &str| text(&f[name]["id"]).to_string();
    let spots = [
        line("film"),
        line("serie"),
        line("spam"),
        line("old"),
        "garbage".into(),
    ];
    // Posted before the first pull's window: left out.
    let since = parse_date_2020();
    assert_eq!(spotnet::store_spots(&spots, since, &settings).await?, 3);
    assert_eq!(
        spotnet::store_spots(&spots[..1], since, &settings).await?,
        0
    );

    #[derive(db::FromRow)]
    struct Row {
        category: i64,
        season: Option<i64>,
        episode: Option<i64>,
        title: Option<String>,
        genres: Option<String>,
    }
    let film: Row = db::table("releases")
        .filter(col("spot_msgid").eq(id("film")))
        .first()
        .await?
        .unwrap();
    assert_eq!(
        (film.category, film.title.as_deref()),
        (2040, Some("Ftdtest Film"))
    );
    assert_eq!(film.genres.as_deref(), Some("Comedy"));
    let serie: Row = db::table("releases")
        .filter(col("spot_msgid").eq(id("serie")))
        .first()
        .await?
        .unwrap();
    assert_eq!(
        (serie.category, serie.season, serie.episode),
        (5040, Some(2), Some(3))
    );

    // A forged delete does nothing; a moderator's removes the spot for good.
    spotnet::store_spots(&[text(&f["forged_delete"]).to_string()], since, &settings).await?;
    assert!(has(&id("film")).await);
    spotnet::store_spots(&[text(&f["delete_serie"]).to_string()], since, &settings).await?;
    assert!(!has(&id("serie")).await);
    assert_eq!(
        spotnet::store_spots(&[line("serie")], since, &settings).await?,
        0
    );

    // One reporter is counted, the second one removes the spot.
    let first = report(1, &id("spam"), "A");
    assert_eq!(
        spotnet::store_reports(&[first.clone(), first], &settings).await?,
        1
    );
    assert!(has(&id("spam")).await);
    spotnet::store_reports(&[report(2, &id("spam"), "B")], &settings).await?;
    assert!(!has(&id("spam")).await);
    assert_eq!(count("spot_blocks").await, 2);

    // Only the spotter's own dispose works.
    spotnet::store_spots(&[text(&f["dispose_other"]).to_string()], since, &settings).await?;
    assert!(has(&id("film")).await);
    spotnet::store_spots(&[text(&f["dispose_own"]).to_string()], since, &settings).await?;
    assert!(!has(&id("film")).await);
    Ok(())
}

fn parse_date_2020() -> i64 {
    app::scanner::parse_date("Wed, 01 Jan 2020 00:00:00 +0000").unwrap()
}

/// GROUP, XOVER (per group), HEAD, BODY and ARTICLE from the fixtures.
async fn serve(stream: DuplexStream) {
    let f = fixtures();
    let mut group = String::new();
    let mut stream = BufReader::new(stream);
    stream.write_all(b"200 ready\r\n").await.unwrap();
    let mut command = String::new();
    while stream.read_line(&mut command).await.unwrap_or(0) > 0 {
        let line = command.trim().to_string();
        let (verb, argument) = line.split_once(' ').unwrap_or((&line, ""));
        let article = |code: u16, body: Vec<Vec<u8>>| {
            let mut reply = format!("{code} ok\r\n").into_bytes();
            for line in body {
                reply.extend(line);
                reply.extend(b"\r\n");
            }
            reply.extend(b".\r\n");
            reply
        };
        let msgid = argument.trim_matches(['<', '>']);
        let comment_id = text(&f["comment"]["id"]);
        let reply = match verb {
            "GROUP" => {
                group = argument.to_string();
                format!("211 1 1 1 {group}\r\n").into_bytes()
            }
            "XOVER" => {
                let found = match group.as_str() {
                    "free.pt" => text(&f["film"]["line"]).to_string(),
                    "free.usenet" => format!(
                        "1\tRe: film\tLezer <c@spot.net>\tMon, 30 Nov 2026 13:00:00 +0000\t<{comment_id}>"
                    ),
                    _ => String::new(),
                };
                article(224, vec![parse::raw(&found)])
            }
            "HEAD" if msgid == text(&f["film"]["id"]) => article(221, lines(&f["head"])),
            "BODY" if msgid.starts_with("nzb") => {
                let number: usize = msgid[3..4].parse().unwrap();
                let mut bodies: Vec<_> = f["nzb_bodies"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(lines)
                    .collect();
                // The fixture has more pieces than the spot names: the second id gets the rest.
                let rest: Vec<Vec<u8>> = bodies.drain(1..).flatten().collect();
                bodies.push(rest);
                article(222, bodies[number - 1].clone())
            }
            "ARTICLE" if msgid == comment_id => {
                let mut whole = lines(&f["comment"]["head"]);
                whole.push(Vec::new());
                whole.extend(lines(&f["comment"]["body"]));
                article(220, whole)
            }
            _ => b"430 no such article\r\n".to_vec(),
        };
        stream.write_all(&reply).await.unwrap();
        command.clear();
    }
}

fn connector() -> Connector {
    Arc::new(|| {
        Box::pin(async {
            let (client, server) = tokio::io::duplex(1 << 20);
            tokio::spawn(serve(server));
            Nntp::greet(Box::new(client)).await
        })
    })
}

#[laravel::test(app = application)]
async fn pull_reads_spots_comments_and_the_nzb(_app: Application) -> laravel::Result<()> {
    schema::create().await?;
    let jobs = Jobs::default();
    let mut settings = settings();
    settings.days = 0;
    let mut pool = Pool::open(connector(), 2).await?;
    assert_eq!(
        spotnet::pull_group(&mut pool, Feed::Spots, &settings, &jobs).await?,
        1
    );
    assert_eq!(
        spotnet::pull_group(&mut pool, Feed::Comments, &settings, &jobs).await?,
        1
    );
    // Nothing new the second time.
    assert_eq!(
        spotnet::pull_group(&mut pool, Feed::Spots, &settings, &jobs).await?,
        0
    );
    assert_eq!(spotnet::fetch_full(&mut pool, 10).await?, 1);
    assert_eq!(spotnet::fetch_comments(&mut pool, 10).await?, 1);

    #[derive(db::FromRow)]
    struct Row {
        id: i64,
        files: i64,
        size: i64,
        spot_comments: Option<i64>,
        spot_rating: Option<f64>,
        website: Option<String>,
    }
    let row = || async {
        db::table("releases")
            .first::<Row>()
            .await
            .map(Option::unwrap)
    };
    let spot = row().await?;
    assert_eq!((spot.spot_comments, spot.spot_rating), (Some(1), Some(8.0)));
    assert!(spot.website.is_some());

    spotnet::ensure_nzb(spot.id, Some(connector()))
        .await
        .unwrap();
    let spot = row().await?;
    assert_eq!((spot.files, spot.size), (1, 1_451_000));
    // Already there: no server needed.
    spotnet::ensure_nzb(spot.id, None).await.unwrap();

    let status = spotnet::status().await?;
    assert_eq!(status["spots"], 1);
    assert_eq!(status["groups"][0]["found"], 1);
    assert_eq!(status["groups"][0]["last_article"], 1);
    Ok(())
}
