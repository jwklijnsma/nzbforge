//! The scanner against a scripted news server and an in-memory database.

use app::cleanup::{self, Filters, Removed, is_obfuscated};
use app::releases::match_query;
use app::runtime::{group_name_ok, memory_limit};
use app::scanner::{
    Group, Settings, Verdict, article_at, parse_date, parse_overview, pull, verdict,
};
use app::schema;
use app::usenet::nntp::{Connector, Nntp, Pool};
use flate2::{Compress, Compression, FlushCompress};
use laravel::Application;
use laravel::db::{self, col};
use laravel::testing::prelude::*;
use std::sync::Arc;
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

fn line(number: u64, subject: &str) -> String {
    format!(
        "{number}\t{subject}\tposter@example.com\tMon, 05 Jan 2026 10:00:00 +0000\t<m{number}@x>\t\t100\t1"
    )
}

/// Answers GROUP and XOVER for articles 1..=lines.len().
async fn serve(stream: DuplexStream, lines: Vec<String>) {
    let mut compressed = None;
    let mut stream = BufReader::new(stream);
    stream.write_all(b"200 ready\r\n").await.unwrap();
    let mut command = String::new();
    while stream.read_line(&mut command).await.unwrap_or(0) > 0 {
        let reply = if command.starts_with("GROUP ") {
            format!("211 {0} 1 {0} alt.test\r\n", lines.len())
        } else if let Some(range) = command.trim().strip_prefix("XOVER ") {
            let (a, b) = range.split_once('-').unwrap();
            let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
            let body: String = lines[a - 1..b].iter().map(|l| format!("{l}\r\n")).collect();
            if let Some(ending) = compressed {
                let mut packed = b"224 overview [COMPRESS=GZIP]\r\n".to_vec();
                packed.extend(pack(format!("{body}.\r\n").as_bytes(), ending));
                stream.write_all(&packed).await.unwrap();
                command.clear();
                continue;
            }
            format!("224 overview\r\n{body}.\r\n")
        } else if command.starts_with("XFEATURE COMPRESS GZIP") {
            compressed = Some(match command.trim().rsplit(' ').next() {
                Some("open") => Ending::Open,
                Some("bare") => Ending::Bare,
                _ => Ending::Dot,
            });
            "290 ok\r\n".to_string()
        } else if command.starts_with("BODY <nfo@x>") {
            // "hello", yEnc encoded.
            let body = b"222 body\r\n=ybegin line=128 size=5 name=a.nfo\r\n\x92\x8f\x96\x96\x99\r\n=yend size=5\r\n.\r\n";
            stream.write_all(body).await.unwrap();
            command.clear();
            continue;
        } else {
            "500 what\r\n".to_string()
        };
        stream.write_all(reply.as_bytes()).await.unwrap();
        command.clear();
    }
}

/// How a server ends a compressed reply.
#[derive(Clone, Copy)]
enum Ending {
    /// A closed zlib stream followed by ".\r\n".
    Dot,
    /// A closed stream only.
    Bare,
    /// A flushed stream that is never closed.
    Open,
}

fn pack(data: &[u8], ending: Ending) -> Vec<u8> {
    let mut packer = Compress::new(Compression::default(), true);
    let mut out = Vec::with_capacity(data.len() + 1024);
    let flush = match ending {
        Ending::Open => FlushCompress::Sync,
        _ => FlushCompress::Finish,
    };
    packer.compress_vec(data, &mut out, flush).unwrap();
    if matches!(ending, Ending::Dot) {
        out.extend(b".\r\n");
    }
    out
}

async fn pool(lines: Vec<String>, size: usize) -> Pool {
    let connector: Connector = Arc::new(move || {
        let lines = lines.clone();
        Box::pin(async move {
            let (ours, theirs) = tokio::io::duplex(1 << 16);
            tokio::spawn(serve(theirs, lines));
            Nntp::greet(Box::new(ours)).await
        })
    });
    Pool::open(connector, size).await.unwrap()
}

fn settings(batch: u64) -> Settings {
    Settings {
        batch,
        initial_articles: 1000,
        skip_stale_days: 0,
        ..Settings::default()
    }
}

async fn group() -> laravel::Result<Group> {
    Ok(db::table("groups")
        .filter(col("name").eq("alt.test"))
        .first()
        .await?
        .expect("the group"))
}

#[test]
fn overview_dates_are_read_with_their_zone() {
    assert_eq!(parse_date("Thu, 01 Jan 1970 01:00:00 +0100"), Some(0));
    assert_eq!(parse_date("1 Jan 1970 00:00 GMT"), Some(0));
    assert_eq!(parse_date("yesterday"), None);
}

#[test]
fn lines_without_a_binary_subject_are_skipped() {
    assert!(parse_overview(&line(1, "Some.Show \"a.rar\" yEnc (1/1)"), 0).is_some());
    assert!(parse_overview(&line(2, "just talking"), 0).is_none());
    assert!(parse_overview("short\tline", 0).is_none());
}

#[test]
fn a_collection_waits_until_it_is_whole_or_old() {
    let limits = settings(1).limits;
    let check = |idle, have| verdict(idle, idle, have, 100, 1, None, &limits);
    assert_eq!(check(60, 100), Verdict::Wait);
    assert_eq!(check(900, 100), Verdict::Ready);
    assert_eq!(check(900, 95), Verdict::Wait);
    assert_eq!(check(3 * 3600, 95), Verdict::Ready);
    assert_eq!(check(10 * 86_400, 50), Verdict::Stale);
    assert_eq!(
        verdict(900, 900, 10, 10, 1, Some(3), &limits),
        Verdict::Wait
    );
}

#[test]
fn group_names_and_search_words_cannot_carry_syntax() {
    assert!(group_name_ok("alt.binaries.test+x"));
    assert!(!group_name_ok("alt.test\r\nQUIT"));
    assert!(!group_name_ok(""));
    assert_eq!(
        match_query("The \"Matrix\" OR*"),
        "\"the\"* \"matrix\"* \"or\"*"
    );
}

#[test]
fn trusted_hosts_are_a_comma_separated_list() {
    assert_eq!(
        app::trusted_hosts(" 192.168.1.10, nzb.example.com ,"),
        ["192.168.1.10", "nzb.example.com"]
    );
    assert!(app::trusted_hosts("").is_empty());
}

#[laravel::test(app = application)]
async fn parts_from_two_batches_become_one_searchable_release(
    app: Application,
) -> laravel::Result<()> {
    schema::create().await?;
    for sql in [
        "INSERT INTO \"groups\" (name, last_article, active) VALUES ('alt.test', 0, 1)",
        "INSERT INTO users (username, api_key, is_admin) VALUES ('admin', 'secret-key', 1)",
    ] {
        schema::statement(sql).await?;
    }
    let lines = vec![
        line(1, "Some.Movie.2024 \"Some.Movie.2024.rar\" yEnc (1/2)"),
        line(2, "Some.Movie.2024 \"Some.Movie.2024.rar\" yEnc (2/2)"),
        line(3, "Half.Posted \"Half.Posted.rar\" yEnc (1/9)"),
        // A post is only complete once the pull has moved on past it in posting time.
        line(4, "Later.Post \"Later.Post.rar\" yEnc (1/9)").replace("10:00:00", "11:00:00"),
    ];

    let (headers, made) = pull(
        &mut pool(lines.clone(), 3).await,
        &group().await?,
        &settings(1),
    )
    .await?;

    assert_eq!((headers, made), (4, 1));
    assert_eq!(group().await?.last_article, 4);
    app.get("/api?t=search&apikey=secret-key&q=mov")
        .await
        .assert_see("total=\"1\"")
        .assert_see("name=\"size\" value=\"200\"");
    app.get("/api?t=search&apikey=secret-key&q=ovie")
        .await
        .assert_see("total=\"0\"");

    // Nothing new: nothing is read or made twice.
    let again = pull(&mut pool(lines, 1).await, &group().await?, &settings(10)).await?;
    assert_eq!(again, (0, 0));
    Ok(())
}

async fn client(lines: Vec<String>) -> Nntp {
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    tokio::spawn(serve(theirs, lines));
    Nntp::greet(Box::new(ours)).await.unwrap()
}

#[tokio::test]
async fn overviews_are_read_compressed_however_the_server_ends_them() {
    let lines: Vec<String> = (1..=3000).map(|n| line(n, "a \"a.rar\" (1/1)")).collect();
    for ending in ["dot", "bare", "open"] {
        let mut nntp = client(lines.clone()).await;
        let (code, _) = nntp
            .command(&format!("XFEATURE COMPRESS GZIP {ending}"))
            .await
            .unwrap();
        assert_eq!(code, 290);
        nntp.group("alt.test").await.unwrap();
        // Twice: nothing of one reply may be left over for the next.
        assert_eq!(nntp.xover(1, 3000).await.unwrap(), lines, "{ending}");
        assert_eq!(nntp.xover(2, 3).await.unwrap(), lines[1..3], "{ending}");
    }
}

#[tokio::test]
async fn parallel_ranges_come_back_in_order() {
    let lines: Vec<String> = (1..=50).map(|n| line(n, "x")).collect();
    let mut pool = pool(lines.clone(), 4).await;
    assert_eq!(pool.size(), 4);
    let ranges = [(1, 10), (11, 20), (21, 30), (31, 40)];
    let results = pool.overviews("alt.test", &ranges).await;
    let got: Vec<String> = results.into_iter().flat_map(Result::unwrap).collect();
    assert_eq!(got, lines[..40]);
}

#[tokio::test]
async fn the_first_article_of_a_date_is_found_without_reading_up_to_it() {
    // 5000 old articles, then 5000 new ones.
    let lines: Vec<String> = (1..=10_000)
        .map(|n| {
            let year = if n <= 5000 { "2020" } else { "2026" };
            line(n, "x").replace("2026", year)
        })
        .collect();
    let mut nntp = client(lines).await;
    let since = parse_date("1 Jan 2025 00:00 GMT").unwrap();
    let found = article_at(&mut nntp, 1, 10_000, since).await.unwrap();
    assert!((4000..=5001).contains(&found), "{found}");
    assert_eq!(article_at(&mut nntp, 1, 10_000, 0).await.unwrap(), 1);
}

#[test]
fn only_whole_random_names_are_obfuscated() {
    assert!(is_obfuscated("0123456789abcdef0123456789abcdef"));
    assert!(is_obfuscated("x8Kd02mQpL7vRt4bNs9wYz"));
    assert!(!is_obfuscated("Some.Movie.2024.1080p.WEB"));
    assert!(!is_obfuscated("Antidisestablishmentarianism"));
    let filters = Filters {
        adult: false,
        skip_obfuscated: true,
        retention_days: 0,
    };
    assert!(filters.wanted("Some.Movie.2024", 2000));
    assert!(!filters.wanted("Anything", 6000));
    assert!(!filters.wanted("0123456789abcdef0123456789abcdef", 8010));
}

async fn add_group() -> laravel::Result<()> {
    schema::create().await?;
    schema::statement(
        "INSERT INTO \"groups\" (name, last_article, active) VALUES ('alt.test', 0, 1)",
    )
    .await
}

async fn switched_off() -> laravel::Result<Option<String>> {
    let row: Option<(bool, Option<String>)> = db::table("groups")
        .select(["active", "last_error"])
        .first()
        .await?;
    Ok(row.filter(|(active, _)| !active).and_then(|(_, why)| why))
}

#[laravel::test(app = application)]
async fn a_dead_group_is_switched_off_before_it_is_read(_app: Application) -> laravel::Result<()> {
    add_group().await?;
    let lines = vec![line(1, "Old \"old.rar\" (1/1)").replace("2026", "2019")];
    let settings = Settings {
        skip_stale_days: 30,
        ..settings(10)
    };

    let (headers, _) = pull(&mut pool(lines, 2).await, &group().await?, &settings).await?;

    assert_eq!(headers, 0);
    assert!(
        switched_off()
            .await?
            .unwrap()
            .starts_with("Skipped: no new posts")
    );
    Ok(())
}

#[laravel::test(app = application)]
async fn a_group_of_talk_is_switched_off_while_it_is_read(
    _app: Application,
) -> laravel::Result<()> {
    add_group().await?;
    let lines = (1..=40).map(|n| line(n, "just talking")).collect();
    let settings = Settings {
        skip_junk_after: 10,
        ..settings(10)
    };

    let (headers, made) = pull(&mut pool(lines, 2).await, &group().await?, &settings).await?;

    assert_eq!((headers, made), (10, 0));
    assert_eq!(group().await?.last_article, 10);
    assert!(
        switched_off()
            .await?
            .unwrap()
            .contains("0 binary posts in 10 headers")
    );
    Ok(())
}

#[laravel::test(app = application)]
async fn cleanup_removes_old_adult_and_random_releases(_app: Application) -> laravel::Result<()> {
    schema::create().await?;
    for (id, name, category, posted) in [
        (1, "Keep.This.2026", 2000, "2999-01-01 00:00:00.000000"),
        (2, "Too.Old.2001", 2000, "2001-01-01 00:00:00.000000"),
        (3, "Adult.Title", 6000, "2999-01-01 00:00:00.000000"),
        (
            4,
            "0123456789abcdef0123456789abcdef",
            8000,
            "2999-01-01 00:00:00.000000",
        ),
    ] {
        db::table("releases")
            .insert(db::values! {
                id: id, guid: id.to_string(), name: name, searchname: name, poster: "p",
                size: 1, files: 1, posted: posted, category: category, group_name: "alt.test",
                grabs: 0, files_data: "[]",
            })
            .await?;
    }
    let filters = Filters {
        adult: false,
        skip_obfuscated: true,
        retention_days: 30,
    };

    let removed = cleanup::run(&filters).await?;

    assert_eq!(
        removed,
        Removed {
            retention: 1,
            obfuscated: 1,
            adult: 1
        }
    );
    let left: Vec<i64> = db::table("releases").pluck("id").await?;
    assert_eq!(left, [1]);
    assert!(cleanup::next_run("04:30").is_some());
    assert!(cleanup::next_run("").is_none());
    assert!(cleanup::next_run("25:00").is_none());
    Ok(())
}

#[laravel::test(app = application)]
async fn old_other_category_moves_from_7000_to_8000(_app: Application) -> laravel::Result<()> {
    schema::create().await?;
    for (id, category) in [(1, 7000), (2, 7020)] {
        db::table("releases")
            .insert(db::values! {
                id: id, guid: id.to_string(), name: "n", searchname: "n", poster: "p",
                size: 1, files: 1, posted: "2999-01-01 00:00:00.000000", category: category,
                group_name: "alt.test", grabs: 0, files_data: "[]",
            })
            .await?;
    }

    schema::create().await?;

    let left: Vec<i64> = db::table("releases")
        .order_by("id")
        .pluck("category")
        .await?;
    assert_eq!(left, [8000, 7020]);
    Ok(())
}

#[test]
fn the_memory_there_is_comes_from_the_computer_or_its_container() {
    let meminfo = "MemTotal:        2048000 kB\nMemFree:          100000 kB\n";
    assert_eq!(memory_limit(meminfo, "max\n"), Some(2_048_000 * 1024));
    assert_eq!(memory_limit(meminfo, "268435456\n"), Some(268_435_456));
    assert_eq!(memory_limit(meminfo, ""), Some(2_048_000 * 1024));
    // Not Linux: unknown, so nothing changes.
    assert_eq!(memory_limit("", ""), None);
}

/// One release per (guid, name, category, files).
async fn releases(rows: &[(&str, &str, i64, &str)]) -> laravel::Result<()> {
    for &(guid, name, category, files) in rows {
        db::table("releases")
            .insert(db::values! {
                guid: guid,
                name: name,
                searchname: name,
                group_name: "alt.test",
                poster: "p",
                posted: "2026-01-05 10:00:00.000000",
                size: 1,
                category: category,
                files: 1,
                grabs: 0,
                files_data: files,
            })
            .await?;
    }
    Ok(())
}

#[laravel::test(app = application)]
async fn the_nfo_of_a_release_is_found_in_its_part_list() -> laravel::Result<()> {
    schema::create().await?;
    releases(&[
        (
            "with",
            "With",
            8000,
            r#"[{"name":"a.rar","total":1,"parts":[[1,"rar@x",9]]},{"name":"A.NFO","total":1,"parts":[[1,"nfo@x",5]]}]"#,
        ),
        ("without", "Without", 8000, r#"[{"name":"b.rar","total":1,"parts":[[1,"b@x",9]]}]"#),
        ("spot", "Spot", 8000, "[]"),
    ])
    .await?;
    let mut pool = pool(vec![line(1, "x")], 1).await;
    assert_eq!(app::metadata::fetch_nfos(&mut pool, 10).await?, 1);
    let nfo: Vec<Option<String>> = db::table("releases").order_by("id").pluck("nfo").await?;
    assert_eq!(nfo, [Some("hello".to_string()), None, None]);
    // All three were looked at: nothing is left for the next pass.
    let left = db::table("releases").filter(col("nfo_at").is_null());
    assert_eq!(left.count().await?, 0);
    Ok(())
}

#[laravel::test(app = application)]
async fn a_reindex_looks_at_the_kinds_of_files() -> laravel::Result<()> {
    schema::create().await?;
    releases(&[
        (
            "book",
            "Some Writer - Some Title",
            8000,
            r#"[{"name":"cover.jpg","total":1,"parts":[]},{"name":"title.epub","total":1,"parts":[]}]"#,
        ),
        ("other", "Some Thing", 8000, "[]"),
    ])
    .await?;
    assert_eq!(app::maintenance::reindex(None, None).await?.0, 2);
    let categories: Vec<i64> = db::table("releases")
        .order_by("id")
        .pluck("category")
        .await?;
    assert_eq!(categories, [7020, 8000]);
    Ok(())
}

/// The parts of a release's files: (file name, message ids in order).
async fn parts_of(name: &str) -> laravel::Result<Vec<(String, Vec<String>)>> {
    let id: Option<i64> = db::table("releases")
        .filter(col("name").eq(name.to_string()))
        .value("id")
        .await?;
    let files = app::releases::files(id.expect("the release")).await?;
    Ok(files
        .into_iter()
        .map(|file| {
            let ids = file
                .parts
                .iter()
                .map(|part| part.1.as_str().unwrap().to_string());
            (file.name.clone(), ids.collect())
        })
        .collect())
}

#[laravel::test(app = application)]
async fn many_posts_in_one_go_each_keep_their_own_parts() -> laravel::Result<()> {
    schema::create().await?;
    add_group().await?;
    // More than are built at the same time (50), with their parts mixed.
    let mut lines = Vec::new();
    for part in 1..=2 {
        for post in 0..120 {
            let number = lines.len() as u64 + 1;
            lines.push(line(
                number,
                &format!("\"Post.n{post:03}.mkv\" yEnc ({part}/2)"),
            ));
        }
    }
    // A later post, so the group is far enough past the others, that is not whole itself.
    lines.push(line(241, "\"Unfinished.mkv\" yEnc (1/9)").replace("05 Jan 2026", "06 Jan 2026"));
    let mut settings = settings(50);
    settings.limits.expire_days = 100_000;
    let (headers, made) = pull(&mut pool(lines, 2).await, &group().await?, &settings).await?;
    assert_eq!((headers, made), (241, 120));
    for post in [0, 49, 50, 119] {
        assert_eq!(
            parts_of(&format!("Post.n{post:03}")).await?,
            [(
                format!("Post.n{post:03}.mkv"),
                vec![format!("<m{}@x>", post + 1), format!("<m{}@x>", post + 121)]
            )]
        );
    }
    // Only the unfinished post is still waiting.
    let waiting: Vec<String> = db::table("collections").pluck("base").await?;
    assert_eq!(waiting, ["Unfinished"]);
    assert_eq!(db::table("collection_chunks").count().await?, 0);
    Ok(())
}

#[laravel::test(app = application)]
async fn a_post_stored_by_an_older_version_still_becomes_a_release() -> laravel::Result<()> {
    schema::create().await?;
    add_group().await?;
    // No `files`: that column came later.
    let group_id = group().await?.id;
    for (base, data) in [
        (
            "Whole",
            r#"{"Whole.mkv":{"total":1,"parts":{"1":["old@x",10]}}}"#,
        ),
        (
            "Half",
            r#"{"Half.mkv":{"total":2,"parts":{"1":["half@x",10]}}}"#,
        ),
    ] {
        db::table("collections")
            .insert(db::values! {
                group_id: group_id,
                poster: "p",
                base: base,
                posted: "2026-01-05 10:00:00.000000",
                updated: "2026-01-05 10:00:00.000000",
                data: data,
                have: 1,
            })
            .await?;
    }
    let mut settings = settings(10);
    settings.limits.expire_days = 100_000;
    let now = parse_date("Tue, 06 Jan 2026 10:00:00 +0000").unwrap();
    let made = app::scanner::finalize(group_id, "alt.test", now, &settings).await?;
    assert_eq!(made, 1);
    assert_eq!(
        parts_of("Whole").await?,
        [("Whole.mkv".to_string(), vec!["old@x".to_string()])]
    );
    let waiting: Vec<String> = db::table("collections").pluck("base").await?;
    assert_eq!(waiting, ["Half"]);
    Ok(())
}
