//! Which URLs are permalinks, and which a text holds where a snippet goes.

use combined::model::{PanelLinks, Permalink, PANEL_LINKS_MAX};

const ID: &str = "9c1185a5c5e9fc54612808977ee8f548b2258d31";

fn url(tail: &str) -> String {
    format!("https://github.com/o/r/blob/{ID}/{tail}")
}

#[test]
fn a_permalink_names_a_path_and_lines() {
    for (tail, path, lines) in [
        ("a.rs#L3", "a.rs", (3, 3)),
        ("a/b.rs#L3-L9", "a/b.rs", (3, 9)),
        ("a.rs#L3C2-L9C14", "a.rs", (3, 9)),
        ("a.md?plain=1#L3", "a.md", (3, 3)),
        ("a%20b/%C3%A9(1).rs#L1", "a b/é(1).rs", (1, 1)),
    ] {
        let link = Permalink::parse(&url(tail)).expect(tail);
        assert_eq!((link.path.as_str(), (link.first, link.last)), (path, lines));
    }
}

#[test]
fn anything_else_is_no_permalink() {
    for tail in [
        "a.rs",
        "a.rs#L0",
        "a.rs#L9-L3",
        "a.rs#L3x",
        "a.rs#L12345678",
        "a.rs#section",
        "../a.rs#L1",
        "a/%2e%2e/b#L1",
        "%2Fetc/passwd#L1",
        ".git/config#L1",
        "a//b#L1",
        "a%00#L1",
        "a%zz#L1",
        "#L1",
    ] {
        assert_eq!(Permalink::parse(&url(tail)), None, "{tail}");
    }
    for other in [
        format!("http://github.com/o/r/blob/{ID}/a#L1"),
        format!("https://example.com/o/r/blob/{ID}/a#L1"),
        format!("https://github.com/o/r/tree/{ID}/a#L1"),
        "https://github.com/o/r/blob/main/a#L1".to_owned(),
        "https://github.com/o/r/blob/9c1185a/a#L1".to_owned(),
        format!("https://github.com/-o/r/blob/{ID}/a#L1"),
        format!("https://github.com/o/../blob/{ID}/a#L1"),
    ] {
        assert_eq!(Permalink::parse(&other), None, "{other}");
    }
}

fn held(source: &str, tail: &str) -> bool {
    let asked = Permalink::parse(&url(tail)).expect("a link");
    PanelLinks::read(source).contains(&asked)
}

#[test]
fn a_link_alone_in_a_paragraph_or_item_is_held_however_it_is_written() {
    let link = url("a.rs#L1");
    for source in [
        link.clone(),
        format!("Before.\n\n{link}\n\nAfter."),
        format!("<{link}>"),
        format!("[read this]({link})"),
        format!("[**bold** `code`](<{link}>)"),
        format!("[read]({link} \"a title\")"),
        format!("[![picture](x.png)]({link})"),
        format!("[read][r]\n\n[r]: {link}"),
        format!("- {link}\n- other"),
        format!("1. one\n2. [read]({link})\n   - nested"),
        format!("- one\n  - two\n    - {link}"),
        format!("- {link}\n\n- loose"),
        format!("> quoted\n>\n> {link}"),
    ] {
        assert!(held(&source, "a.rs#L1"), "{source}");
    }
    for (source, tail) in [
        (format!("[x]({})", url("a&amp;b.rs#L1")), "a&b.rs#L1"),
        (url("a&amp;b.rs#L1"), "a&b.rs#L1"),
        (format!("[x]({})", url("a\\_b.rs#L1")), "a_b.rs#L1"),
        (format!("[x]({})", url("\\(1\\).rs#L1")), "(1).rs#L1"),
        (format!("[x]({})", url("%C3%A9.rs#L1")), "é.rs#L1"),
        (url("é.rs#L1"), "%C3%A9.rs#L1"),
        (url("a_b_c.rs#L1"), "a_b_c.rs#L1"),
    ] {
        assert!(held(&source, tail), "{source}");
    }
}

#[test]
fn a_url_the_text_does_not_offer_as_that_link_is_not_held() {
    let link = url("a.rs#L1");
    for source in [
        format!("`{link}`"),
        format!("``\n{link}\n``"),
        format!("```\n{link}\n```"),
        format!("- ```\n  {link}\n  ```"),
        format!("> ~~~\n> {link}"),
        format!("    {link}"),
        format!("<!--\n\n{link}\n\n-->"),
        format!("<a href=\"{link}\">x</a>"),
        format!("[x](https://example.org/?q={link})"),
        format!("https://example.org/?q={link}"),
        format!("[{link}](https://example.org/)"),
        format!("![{link}]({link})"),
        format!("see {link}"),
        format!("{link}."),
        format!("{link}\n{link}"),
        format!("**{link}**"),
        format!("# {link}"),
        format!("| a |\n|---|\n| {link} |"),
        format!("- [ ] {link}"),
        format!("{link} [x](https://example.org/)"),
        url("a.rs#L1-L0"),
        url("a.rs#L12"),
        url("a.rs#L1x"),
        format!("[x]: {link}"),
    ] {
        assert!(!held(&source, "a.rs#L1"), "{source}");
    }
    assert!(!held(&url("a.rs#L1-L2"), "a.rs#L1"));
}

/// Text made to cost as much as text can: each is read once, and gives no link or few.
#[test]
fn hostile_text_gives_no_more_links_than_are_kept() {
    let fill = |unit: &str| unit.repeat((2 << 20) / unit.len());
    let start = format!("https://github.com/o/r/blob/{ID}/");
    for unit in [
        "https://github.com/a/ ",
        "https://github.com/ab",
        &start,
        "[a](",
        "*a_ ",
    ] {
        let source = format!("{}\n\n{}", fill(unit), url("a.rs#L1"));
        let links = PanelLinks::read(&source);
        assert!(links.len() <= 1, "{unit}");
    }
    let many: String = (1..=500)
        .map(|n| format!("{}\n\n", url(&format!("a.rs#L{n}"))))
        .collect();
    let links = PanelLinks::read(&many);
    assert_eq!(links.len(), PANEL_LINKS_MAX);
    assert!(links.contains(&Permalink::parse(&url("a.rs#L100")).expect("a link")));
    assert!(!links.contains(&Permalink::parse(&url("a.rs#L101")).expect("a link")));
}

/// Words after more text than is kept are still words beside the link.
#[test]
fn a_block_with_text_past_what_is_kept_is_not_alone() {
    let source = format!("{}{}&amp; words", url("a.rs#L1"), " ".repeat(4_100));
    assert!(!held(&source, "a.rs#L1"));
}

#[test]
fn a_url_past_its_length_is_no_link() {
    let long = url(&format!("{}#L1", "a".repeat(5_000)));
    assert_eq!(Permalink::parse(&long), None);
    assert!(PanelLinks::read(&long).is_empty());
}
