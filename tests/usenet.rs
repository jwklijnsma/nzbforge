use app::usenet::nzb;
use app::usenet::parser::{categorize, parse_subject, release_info};
use serde_json::json;

#[test]
fn subjects_are_split_into_file_part_and_set() {
    let s = parse_subject("[2/9] - \"Some.Movie.2024.part01.rar\" yEnc (3/50)").unwrap();
    assert_eq!(
        (s.base.as_str(), s.part, s.parts_total, s.set_total),
        ("Some.Movie.2024", 3, 50, Some(9))
    );
    assert!(parse_subject("just a message").is_none());
}

#[test]
fn releases_are_classified_from_their_name() {
    assert_eq!(
        categorize("Some.Show.S02E05.1080p.WEB-DL", &Default::default()),
        (5040, Some(2), Some(5))
    );
    let info = release_info("Some.Movie.2023.NL.Subs.2160p.WEB-DL.DV.HDR10.H.265-GRP");
    assert_eq!(info.subtitles.as_deref(), Some("Dutch"));
    assert_eq!(info.languages, None);
    assert_eq!(info.hdr.as_deref(), Some("Dolby Vision, HDR10"));
    assert_eq!(info.release_group.as_deref(), Some("GRP"));
}

#[test]
fn nzb_values_are_escaped_and_bad_message_ids_dropped() {
    let files: Vec<nzb::File> = serde_json::from_value(json!([
        {"name": "a\"<b>.rar", "total": 2, "parts": [[1, "ok@x", 10], [2, "bad id", 10]]}
    ]))
    .unwrap();
    let release = nzb::Release {
        name: "R & D",
        poster: "p",
        group_name: "alt.test",
        posted: 100,
    };
    let xml = nzb::build(&release, &files).unwrap();
    assert!(xml.contains("R &amp; D - &quot;a&quot;&lt;b&gt;.rar&quot; yEnc (1/2)"));
    assert!(xml.contains(">ok@x</segment>"));
    assert!(!xml.contains("bad id"));
}
