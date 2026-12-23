use app::newznab::{Item, caps, category_name, error, rss};
use laravel::time::civil::datetime;

fn item() -> Item {
    Item {
        guid: "abc123".into(),
        name: "Some.Show.S02E05 <1080p> & more".into(),
        group_name: "alt.test".into(),
        poster: "poster@example.com".into(),
        posted: datetime(2026, 1, 2, 3, 4, 5, 0),
        size: 1000,
        category: 5040,
        files: 2,
        grabs: 0,
        season: Some(2),
        episode: Some(5),
        imdbid: Some("tt0012345".into()),
        tvdbid: None,
        tmdbid: None,
        poster_url: None,
        rating: Some(8.0),
        year: None,
        overview: None,
    }
}

#[test]
fn categories_are_named_with_their_parent() {
    assert_eq!(category_name(5040), "TV > HD");
    assert_eq!(category_name(5000), "TV");
    assert_eq!(category_name(5099), "TV > 5099");
    assert_eq!(category_name(7020), "Books > Ebook");
    assert_eq!(category_name(8000), "Other");
    assert_eq!(category_name(9000), "Other");
}

#[test]
fn caps_lists_the_searches_and_escapes_the_address() {
    let xml = caps("http://host/?a=1&b=\"2\"");
    assert!(xml.contains("url=\"http://host/?a=1&amp;b=&quot;2&quot;\""));
    assert!(xml.contains("<subcat id=\"5040\" name=\"HD\"/>"));
    assert!(xml.contains("<tv-search available=\"yes\""));
}

#[test]
fn errors_carry_code_and_description() {
    assert!(
        error(300, "No <item>").ends_with("<error code=\"300\" description=\"No &lt;item&gt;\"/>")
    );
}

#[test]
fn a_result_has_a_link_date_and_attributes() {
    let xml = rss(&[item()], 7, 5, "http://host", "key");
    assert!(xml.contains("<newznab:response offset=\"5\" total=\"7\"/>"));
    assert!(xml.contains("<title>Some.Show.S02E05 &lt;1080p&gt; &amp; more</title>"));
    assert!(xml.contains("<link>http://host/api?t=get&amp;id=abc123&amp;apikey=key</link>"));
    assert!(xml.contains("<pubDate>Fri, 02 Jan 2026 03:04:05 +0000</pubDate>"));
    for (name, value) in [
        ("category", "5000"),
        ("category", "5040"),
        ("season", "S02"),
        ("episode", "E05"),
        ("imdb", "0012345"),
        ("rating", "8.0"),
    ] {
        let attr = format!("<newznab:attr name=\"{name}\" value=\"{value}\"/>");
        assert!(xml.contains(&attr), "missing {attr}");
    }
    assert!(!xml.contains("tvdbid"));
}
