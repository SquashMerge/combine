//! The built-in skills through the real `combine mcp` binary, against an in-process daemon.

mod shim_support;

use std::time::Duration;

use combined::core::RecordType;
use combined::rpc::ServeOptions;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use shim_support::{PanelServer, PanelServerConfig, Shim, ShimEnv, TestDiagramCheck};

const SKILLS_EXTENSION: &str = "io.modelcontextprotocol/skills";
const VIEW_GUIDE_URI: &str = "skill://combine/plugins/references/view-language.md";

/// A server with a terminal in its project folder, whose space the daemon already lists.
fn server() -> PanelServer {
    let server = PanelServer::start(PanelServerConfig {
        options: ServeOptions {
            mcp_wait: Duration::from_millis(200),
            mcp_poll: Duration::from_millis(10),
            ..ServeOptions::default()
        },
        diagram: TestDiagramCheck::Fake,
        ..PanelServerConfig::default()
    });
    server.spawn_terminal();
    server.wait_listed(std::path::Path::new(&server.space.0));
    server
}

/// A shim for the project folder, once its space has read its panels.
fn shim_for(server: &PanelServer) -> Shim {
    let mut shim = Shim::spawn(server, ShimEnv::new(server));
    shim.wait_loaded();
    shim
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

// AC16

#[test]
fn skills_are_listed_got_read_and_verified_through_the_shim() {
    let server = server();
    let mut shim = shim_for(&server);

    let discover = shim.request_modern("server/discover", json!({}));
    let capabilities = &discover["result"]["capabilities"];
    assert_eq!(
        capabilities["extensions"][SKILLS_EXTENSION],
        json!({}),
        "{discover}"
    );
    assert_eq!(capabilities["resources"], json!({}), "{discover}");

    let listed = shim.request_modern("skills/list", json!({}));
    let skills = listed["result"]["skills"].as_array().expect("skills");
    let names = ["panels", "loaders", "space-events", "plugins", "web-pages"];
    assert_eq!(skills.len(), names.len(), "{listed}");

    let mut all_uris = Vec::new();
    for (entry, name) in skills.iter().zip(names) {
        let uri = entry["uri"].as_str().expect("skill uri");
        assert_eq!(uri, format!("skill://combine/{name}/SKILL.md"));
        let got = shim.request_modern("skills/get", json!({"uri": uri}));
        assert_eq!(&got["result"]["skill"], entry, "{got}");

        let mut expected = vec![uri.to_owned()];
        if name == "loaders" {
            expected.extend(
                RecordType::ALL
                    .iter()
                    .map(|rt| format!("skill://combine/loaders/references/{}.json", rt.short())),
            );
            expected.push("skill://combine/loaders/references/envelope.json".to_owned());
            expected.push("skill://combine/loaders/references/streaming.md".to_owned());
        } else if name == "plugins" {
            expected.push(VIEW_GUIDE_URI.to_owned());
            expected.push("skill://combine/plugins/references/pages.md".to_owned());
        }
        let resources = entry["resources"].as_array().expect("resources");
        let uris: Vec<&str> = resources
            .iter()
            .map(|resource| resource["uri"].as_str().expect("resource uri"))
            .collect();
        assert_eq!(uris, expected, "{name}");
        all_uris.extend(expected);

        for (resource, uri) in resources.iter().zip(uris) {
            let read = shim.request_modern("resources/read", json!({"uri": uri}));
            let content = &read["result"]["contents"][0];
            let text = content["text"].as_str().unwrap_or_else(|| panic!("{read}"));
            assert_eq!(content["uri"], uri);
            assert_eq!(
                resource["digest"],
                Value::String(format!("sha256:{}", sha256_hex(text))),
                "{uri}"
            );
            assert_eq!(resource["size"].as_u64(), Some(text.len() as u64), "{uri}");
            let mime = if uri == VIEW_GUIDE_URI {
                assert_eq!(
                    text.as_bytes(),
                    include_bytes!(
                        "../../combined/src/mcp_server/skills/plugins/references/view-language.md"
                    )
                );
                "text/markdown"
            } else if uri.ends_with(".md") {
                "text/markdown"
            } else {
                "application/json"
            };
            assert_eq!(content["mimeType"], mime, "{uri}");
        }
    }

    let listed = shim.request_modern("resources/list", json!({}));
    let uris: Vec<&str> = listed["result"]["resources"]
        .as_array()
        .expect("resources")
        .iter()
        .map(|resource| resource["uri"].as_str().expect("resource uri"))
        .collect();
    assert_eq!(uris, all_uris, "{listed}");
}

// AC15

#[test]
fn a_legacy_client_gets_no_skills_through_the_shim() {
    let server = server();
    let mut shim = shim_for(&server);

    let uri = "skill://combine/panels/SKILL.md";
    for (method, params) in [
        ("skills/list", json!({})),
        ("skills/get", json!({"uri": uri})),
        ("resources/read", json!({"uri": uri})),
    ] {
        let reply = shim.request(method, params);
        assert_eq!(reply["error"]["code"], -32601, "{method}: {reply}");
    }
}
