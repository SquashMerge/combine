#![cfg(feature = "test-support")]
//! The rules over the page records of trust.json (SPEC.md, Security model), without a daemon.

use std::sync::Arc;

use combine_protocol::PageHosts;
use combined::adapters::fs::host_trust::FsHostTrust;
use combined::core::{
    page_clicked, page_made, page_narrowed, page_sites_set, page_standing, PageAsk,
    PageClickRefusal, PageNow, PageRecords, PageStanding,
};
use combined::model::{
    parse_trust_file, ManifestApproval, Origin, PageGrant, PageRecord, TrustFile,
    TrustFileErrorKind, PAGE_RECORDS_MAX,
};
use combined::ports::{HostTrust, PageWrite, TrustWriteError};
use combined::testing::ShortTempDir;
use combined::wiring::loader::build_view_check;
use serde_json::{json, Value};

const SPACE: &str = "/work/shop";

fn hosts(names: &[&str]) -> PageHosts {
    PageHosts::parse(names).unwrap()
}

fn hash(n: u64) -> String {
    format!("{n:064x}")
}

fn made(names: &[&str]) -> PageRecord {
    let hosts = hosts(names);
    page_made(SPACE, "p", &now("f-1", &hosts, &hash(1)), hash(9), 5).unwrap()
}

fn now<'a>(folder: &'a str, hosts: &'a PageHosts, version: &'a str) -> PageNow<'a> {
    PageNow {
        folder: Some(folder),
        hosts,
        version,
    }
}

fn waits(ask: PageAsk) -> PageStanding {
    PageStanding::Waits(ask)
}

#[test]
fn a_page_made_here_changes_freely_within_its_folder_and_sites() {
    let record = made(&["a.example", "b.example"]);
    let stands = |now: &PageNow| page_standing(Some(&record), now);
    let same = hosts(&["a.example", "b.example"]);
    assert_eq!(
        stands(&now("f-1", &same, &hash(2))),
        PageStanding::Allowed,
        "another version"
    );
    let fewer = hosts(&["a.example"]);
    assert_eq!(stands(&now("f-1", &fewer, &hash(2))), PageStanding::Allowed);
    let more = hosts(&["a.example", "c.example"]);
    assert_eq!(
        stands(&now("f-1", &more, &hash(2))),
        waits(PageAsk::Sites(vec!["c.example".to_owned()]))
    );
    assert_eq!(
        stands(&now("f-1", &PageHosts::Any, &hash(1))),
        waits(PageAsk::Sites(vec!["*".to_owned()]))
    );
    assert_eq!(
        stands(&now("f-2", &same, &hash(1))),
        waits(PageAsk::Elsewhere)
    );
    let nowhere = PageNow {
        folder: None,
        hosts: &same,
        version: &hash(1),
    };
    assert_eq!(stands(&nowhere), waits(PageAsk::NoIdentity));
    assert_eq!(
        page_standing(None, &now("f-1", &same, &hash(1))),
        waits(PageAsk::Found)
    );
}

#[test]
fn a_dropped_site_asks_again_when_it_comes_back() {
    let record = made(&["a.example", "b.example"]);
    let fewer = hosts(&["b.example"]);
    let narrowed = page_narrowed(&record, &now("f-1", &fewer, &hash(2))).unwrap();
    assert_eq!(narrowed.hosts, fewer);
    assert_eq!(narrowed.key, record.key);
    let both = hosts(&["a.example", "b.example"]);
    assert_eq!(
        page_standing(Some(&narrowed), &now("f-1", &both, &hash(1))),
        waits(PageAsk::Sites(vec!["a.example".to_owned()]))
    );
    // Swapping one site for another drops the first as well.
    let swapped = hosts(&["b.example", "c.example"]);
    let narrowed = page_narrowed(&record, &now("f-1", &swapped, &hash(2))).unwrap();
    assert_eq!(narrowed.hosts, fewer);
    // Nothing dropped, another folder or a page not made here: the record stays.
    assert_eq!(page_narrowed(&record, &now("f-1", &both, &hash(2))), None);
    assert_eq!(
        page_narrowed(&record, &now("f-1", &PageHosts::Any, &hash(2))),
        None
    );
    assert_eq!(page_narrowed(&record, &now("f-2", &fewer, &hash(2))), None);
    let found = PageRecord {
        grant: PageGrant::Version,
        ..record
    };
    assert_eq!(page_narrowed(&found, &now("f-1", &fewer, &hash(2))), None);
}

#[test]
fn an_agent_sets_the_sites_of_a_page_made_here_only() {
    let record = made(&["a.example"]);
    let wider = hosts(&["a.example", "b.example"]);
    let next = page_sites_set(&record, Some("f-1"), &wider).unwrap();
    assert_eq!(next.hosts, wider);
    assert_eq!(page_sites_set(&record, Some("f-2"), &wider), None);
    assert_eq!(page_sites_set(&record, None, &wider), None);
    for grant in [PageGrant::Version, PageGrant::Revoked] {
        let record = PageRecord {
            grant,
            ..record.clone()
        };
        assert_eq!(page_sites_set(&record, Some("f-1"), &wider), None);
    }
}

#[test]
fn a_click_approves_the_version_it_showed() {
    let sites = hosts(&["a.example"]);
    let page = now("f-1", &sites, "v2");
    let click = |record: Option<&PageRecord>, shown: &str, changes| {
        page_clicked(SPACE, "p", record, &page, shown, changes, hash(7), 8)
    };
    assert_eq!(click(None, "v1", false), Err(PageClickRefusal::Changed));
    let one = click(None, "v2", false).unwrap();
    assert_eq!(
        (one.grant, one.origin, one.key.clone()),
        (PageGrant::Version, Origin::User, hash(7))
    );
    assert_eq!(page_standing(Some(&one), &page), PageStanding::Allowed);
    assert_eq!(
        page_standing(Some(&one), &now("f-1", &sites, "v3")),
        waits(PageAsk::Changed)
    );
    let changes = click(Some(&one), "v2", true).unwrap();
    assert_eq!(changes.grant, PageGrant::Changes);
    // The key stays with the folder, also over a revoke, and goes with it.
    let revoked = PageRecord {
        grant: PageGrant::Revoked,
        key: hash(3),
        ..one.clone()
    };
    let again = click(Some(&revoked), "v2", false).unwrap();
    assert_eq!((again.grant, again.key), (PageGrant::Version, hash(3)));
    let elsewhere = PageRecord {
        folder: "f-9".to_owned(),
        ..one
    };
    assert_eq!(click(Some(&elsewhere), "v2", false).unwrap().key, hash(7));
    // Approving the new site of a page made here leaves it made here.
    let here = click(Some(&made(&[])), "v2", false).unwrap();
    assert_eq!(
        (here.grant, here.hosts),
        (PageGrant::Changes, sites.clone())
    );
    let nowhere = PageNow {
        folder: None,
        ..page
    };
    assert_eq!(
        page_clicked(SPACE, "p", None, &nowhere, "v2", false, hash(7), 8),
        Err(PageClickRefusal::NoIdentity)
    );
}

#[test]
fn a_held_record_is_in_force_until_the_file_catches_up_or_goes_past() {
    let empty = TrustFile::empty();
    let record = made(&["a.example"]);
    let mut records = PageRecords::default();
    let write = records.hold(&empty, record.clone());
    assert_eq!(records.get(&empty, SPACE, "p"), Some(&record));

    // A second change is made before the first is written.
    let wider = PageRecord {
        hosts: hosts(&["a.example", "b.example"]),
        ..record.clone()
    };
    let second = records.hold(&empty, wider.clone());
    let one = write.apply(&empty).unwrap();
    assert_eq!(records.get(&one, SPACE, "p"), Some(&wider));
    let two = second.apply(&one).unwrap();
    records.settle(&two);
    assert_eq!(records.get(&two, SPACE, "p"), Some(&wider));

    // The command line revoked it meanwhile: a write made before that is refused, and the held
    // record is no longer in force.
    let third = records.hold(&two, record.clone());
    let revoked = PageWrite::Revoke {
        record: PageRecord {
            grant: PageGrant::Revoked,
            ..wider
        },
        number: 1,
    }
    .apply(&two)
    .unwrap();
    assert_eq!(third.apply(&revoked), None);
    let grant = |records: &PageRecords| records.get(&revoked, SPACE, "p").map(|r| r.grant);
    assert_eq!(grant(&records), Some(PageGrant::Revoked));
    records.settle(&revoked);
    assert_eq!(grant(&records), Some(PageGrant::Revoked));
}

#[test]
fn a_revoke_holds_even_when_nothing_can_be_written() {
    let empty = TrustFile::empty();
    let mut records = PageRecords::default();
    records.hold(&empty, made(&[]));
    assert!(records.revoke(&empty, SPACE, "p").is_some());
    records.settle(&empty);
    let grant = records.get(&empty, SPACE, "p").map(|r| r.grant);
    assert_eq!(grant, Some(PageGrant::Revoked));
    // Asked again, it is written again.
    assert!(records.revoke(&empty, SPACE, "p").is_some());
    assert!(records.revoke(&empty, SPACE, "other").is_none());

    let file = empty.with_page(made(&[]));
    let mut records = PageRecords::default();
    let forget = records.forget(&file, SPACE, "p").unwrap();
    assert!(forget.apply(&file).unwrap().pages().is_empty());
    let newer = empty.with_page(PageRecord {
        key: hash(4),
        ..made(&[])
    });
    assert_eq!(forget.apply(&newer), Some(newer.clone()));
}

#[test]
fn a_revoke_beats_every_write_asked_for_before_it() {
    let empty = TrustFile::empty();
    let grant =
        |records: &PageRecords, file: &TrustFile| records.get(file, SPACE, "p").map(|r| r.grant);
    let user = PageRecord {
        origin: Origin::User,
        ..made(&[])
    };

    // An agent's record and a click are being written.
    let mut records = PageRecords::default();
    let agents = records.hold(&empty, made(&[]));
    let click = records.clicked();
    let clicked = records.approve(&empty, click, user.clone());
    let revoke = records.revoke(&empty, SPACE, "p").unwrap();
    let mut file = agents.apply(&empty).unwrap();
    records.settle(&file);
    assert_eq!(grant(&records, &file), Some(PageGrant::Revoked));
    file = clicked.apply(&file).unwrap();
    records.settle(&file);
    assert!(!records.click_ended(click, true));
    assert_eq!(grant(&records, &file), Some(PageGrant::Revoked));

    // Its own write fails: the page stays closed whatever the file says, until a later click is
    // written.
    file = file.with_page(PageRecord {
        at_ms: 99,
        ..user.clone()
    });
    records.settle(&file);
    assert_eq!(grant(&records, &file), Some(PageGrant::Revoked));
    let click = records.clicked();
    let again = records.approve(&file, click, user.clone());
    assert_eq!(grant(&records, &file), Some(PageGrant::Revoked));
    file = again.apply(&file).unwrap();
    records.settle(&file);
    assert!(records.click_ended(click, true));
    assert_eq!(grant(&records, &file), Some(PageGrant::Changes));

    // The first of two revokes landing doesn't let a click between them open the page.
    let PageWrite::Revoke { number, .. } = revoke else {
        panic!("{revoke:?}");
    };
    records.revoke(&file, SPACE, "p").unwrap();
    records.revoke_landed(SPACE, "p", number);
    file = file.with_page(PageRecord { at_ms: 100, ..user });
    records.settle(&file);
    assert_eq!(grant(&records, &file), Some(PageGrant::Revoked));
}

fn record_json() -> Value {
    json!({
        "space": SPACE, "panel": "p", "folder": "12-34", "origin": "agent", "grant": "changes",
        "hosts": ["a.example"], "version": hash(1), "key": hash(2), "at_ms": 3
    })
}

fn parse(pages: Vec<Value>) -> Result<TrustFile, TrustFileErrorKind> {
    let text = json!({ "version": 1, "pages": pages }).to_string();
    parse_trust_file(text.as_bytes()).map_err(|error| error.kind)
}

#[test]
fn page_records_parse_strictly_and_encode_back() {
    let file = parse(vec![record_json()]).unwrap();
    assert_eq!(file.page(SPACE, "p").unwrap().hosts, hosts(&["a.example"]));
    assert_eq!(parse_trust_file(file.encode().as_bytes()), Ok(file));
    assert!(!TrustFile::empty().encode().contains("pages"));
    for (field, value) in [
        ("space", json!("relative")),
        ("panel", json!("")),
        ("panel", json!("a\nb")),
        ("folder", json!("")),
        ("folder", json!("12:34")),
        ("folder", json!("1".repeat(65))),
        ("origin", json!("found")),
        ("grant", json!("all")),
        ("hosts", json!("a.example")),
        ("hosts", json!([1])),
        ("hosts", json!(["localhost"])),
        ("version", json!("v1")),
        ("key", json!("K")),
        ("at_ms", json!(-1)),
        ("extra", json!(true)),
    ] {
        let mut record = record_json();
        record[field] = value;
        assert_eq!(
            parse(vec![record]),
            Err(TrustFileErrorKind::Page),
            "{field}"
        );
    }
    for field in record_json().as_object().unwrap().keys() {
        let mut record = record_json();
        record.as_object_mut().unwrap().remove(field);
        assert_eq!(
            parse(vec![record]),
            Err(TrustFileErrorKind::Page),
            "{field}"
        );
    }
    assert_eq!(
        parse(vec![record_json(), record_json()]),
        Err(TrustFileErrorKind::Page)
    );
}

#[test]
fn past_the_cap_the_oldest_page_record_goes() {
    let records = |count: usize| -> Vec<Value> {
        (0..count)
            .map(|n| {
                let mut record = record_json();
                record["panel"] = json!(format!("p{n}"));
                record["at_ms"] = json!(n + 1);
                record
            })
            .collect()
    };
    let full = parse(records(PAGE_RECORDS_MAX)).unwrap();
    assert_eq!(
        parse(records(PAGE_RECORDS_MAX + 1)),
        Err(TrustFileErrorKind::Page)
    );
    let next = full.with_page(PageRecord {
        at_ms: 1_000_000,
        ..made(&[])
    });
    assert_eq!(next.pages().len(), PAGE_RECORDS_MAX);
    assert!(next.page(SPACE, "p0").is_none());
    assert!(next.page(SPACE, "p1").is_some());
    assert!(next.page(SPACE, "p").is_some());
}

#[test]
fn a_page_record_is_written_beside_the_approvals_and_a_lost_race_is_told() {
    let dir = ShortTempDir::new();
    let trust =
        FsHostTrust::unwatched_checked(dir.path(), Arc::new(|_: &str| {}), build_view_check());
    trust
        .record(ManifestApproval {
            hash: hash(5),
            space: SPACE.to_owned(),
            panel: "q".to_owned(),
            origin: Origin::User,
            at_ms: 1,
            settings: Default::default(),
        })
        .unwrap();
    let record = made(&["a.example"]);
    let put = |record: &PageRecord, over: Vec<Option<PageRecord>>| PageWrite::Put {
        record: record.clone(),
        over,
    };
    trust.write_page(put(&record, vec![None])).unwrap();
    let file = trust.current().file;
    assert_eq!(file.page(SPACE, "p"), Some(&record));
    assert_eq!(file.manifests().len(), 1);

    let other = PageRecord {
        version: hash(8),
        ..record.clone()
    };
    assert_eq!(
        trust.write_page(put(&other, vec![None])),
        Err(TrustWriteError::Changed)
    );
    assert_eq!(trust.current().file.page(SPACE, "p"), Some(&record));
    trust
        .write_page(put(&other, vec![Some(record.clone())]))
        .unwrap();
    assert_eq!(trust.current().file.page(SPACE, "p"), Some(&other));
}
