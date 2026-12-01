//! The built-in skills through the real `combine mcp` binary, against an in-process daemon.

mod shim_support;

use std::time::Duration;

use combined::rpc::ServeOptions;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use shim_support::{PanelServer, PanelServerConfig, Shim, ShimEnv, TestDiagramCheck};

const SKILLS_EXTENSION: &str = "io.modelcontextprotocol/skills";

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
    assert_eq!(skills.len(), 4, "{listed}");

    for entry in skills {
        let uri = entry["uri"].as_str().expect("skill uri");
        let got = shim.request_modern("skills/get", json!({"uri": uri}));
        assert_eq!(&got["result"]["skill"], entry, "{got}");

        for resource in entry["resources"].as_array().expect("resources") {
            let uri = resource["uri"].as_str().expect("resource uri");
            let read = shim.request_modern("resources/read", json!({"uri": uri}));
            let content = &read["result"]["contents"][0];
            let text = content["text"].as_str().unwrap_or_else(|| panic!("{read}"));
            assert_eq!(
                resource["digest"],
                Value::String(format!("sha256:{}", sha256_hex(text))),
                "{uri}"
            );
            assert_eq!(resource["size"].as_u64(), Some(text.len() as u64), "{uri}");
            let mime = if uri.ends_with("/SKILL.md") {
                "text/markdown"
            } else {
                "application/json"
            };
            assert_eq!(content["mimeType"], mime, "{uri}");
        }
    }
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
