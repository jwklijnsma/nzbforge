use app::netacl::{Network, allowed, parse_list};

#[test]
fn an_empty_list_allows_every_address() {
    assert!(allowed("", "203.0.113.9"));
    assert!(allowed("  ", "not an address"));
}

#[test]
fn addresses_and_networks_are_matched() {
    let list = "192.168.1.10; 10.0.0.0/8, fd00::/8";
    for ip in ["192.168.1.10", "10.200.3.4", "fd12::1", "::ffff:10.1.2.3"] {
        assert!(allowed(list, ip), "{ip}");
    }
    for ip in ["192.168.1.11", "11.0.0.1", "2001:db8::1", "", "nonsense"] {
        assert!(!allowed(list, ip), "{ip}");
    }
}

#[test]
fn a_typo_never_opens_the_api_up() {
    assert_eq!(parse_list("10.0.0.0/33, abc, 192.168.1.1").len(), 1);
    assert!(!allowed("10.0.0.0/33", "10.0.0.1"));
    assert!(
        Network::parse("0.0.0.0/0")
            .unwrap()
            .contains("8.8.8.8".parse().unwrap())
    );
}
