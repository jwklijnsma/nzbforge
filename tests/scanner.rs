//! The scanner against a scripted news server and an in-memory database.

use app::console::group_name_ok;
use app::releases::match_query;
use app::scanner::{Group, Limits, Settings, Verdict, parse_date, parse_overview, pull, verdict};
use app::schema;
use app::usenet::nntp::Nntp;
use laravel::Application;
use laravel::db::{self, col};
use laravel::testing::prelude::*;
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
            format!("224 overview\r\n{body}.\r\n")
        } else {
            "500 what\r\n".to_string()
        };
        stream.write_all(reply.as_bytes()).await.unwrap();
        command.clear();
    }
}

async fn client(lines: Vec<String>) -> Nntp {
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    tokio::spawn(serve(theirs, lines));
    Nntp::greet(Box::new(ours)).await.unwrap()
}

fn settings(batch: u64) -> Settings {
    Settings {
        batch,
        initial_articles: 1000,
        limits: Limits {
            min_completion: 0.9,
            expire_days: 3,
        },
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
        &mut client(lines.clone()).await,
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
    let again = pull(&mut client(lines).await, &group().await?, &settings(10)).await?;
    assert_eq!(again, (0, 0));
    Ok(())
}
