#[path = "common/isolation.rs"]
mod isolation;

use client::client::ClientRevision;
use isolation::IsolatedClient;

#[test]
fn constructor_fast_closes_the_isolated_crc_origin() {
    let client = IsolatedClient::new(ClientRevision::R274, None);

    assert!(
        client.accepted_http_connections() > 0,
        "the client must request /crc from the isolated origin"
    );
}
