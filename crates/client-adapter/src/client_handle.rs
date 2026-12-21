//! Adapted live `Client` handle owned by `client-adapter`.
//!
//! Every read and mutation goes through a named method grouped by concern in
//! the child modules (only test fixtures borrow the raw `client::client::Client`),
//! while implementing `api::interact::Driver` and bridging `api` domain types
//! (`ClientRevision`, `Transport`, `CheatAdmission`, `CheatSend`).

use std::sync::Arc;

use api::{CheatAdmission, CheatSend, ClientGens, ClientRevision, Transport};
use client::client::client::AssetFetchError;
use client::client::{Client as RawClient, ClientConfig};
use client::config::{Cache, IfType, IfTypeMut};
use client::session::ClientSessionProfile;
use client::ClientAdoptionError;

use crate::convert::{
    from_client_cheat_admission, from_client_cheat_send, from_client_gens, from_client_revision,
    to_client_revision, to_client_transport,
};

#[cfg(feature = "audio")]
mod audio;
mod episode;
mod frame;
mod interface;
mod outbound;
mod render;
mod session;
mod world;

/// Adapted client instance bridging `crates/client` into the 274bot workspace.
pub struct Client(Box<RawClient>);

impl Client {
    /// Wrap a raw `client::client::Client`.
    pub fn from_raw(inner: RawClient) -> Self {
        Self(Box::new(inner))
    }

    /// Consume this handle and return the raw `client::client::Client` (test fixtures only).
    #[cfg(any(test, feature = "test-support"))]
    pub fn into_raw(self) -> RawClient {
        *self.0
    }

    /// Borrow the underlying raw `client::client::Client` (test fixtures only).
    #[cfg(any(test, feature = "test-support"))]
    pub fn as_raw(&self) -> &RawClient {
        &self.0
    }

    pub(crate) fn raw(&self) -> &RawClient {
        &self.0
    }

    /// Mutably borrow the underlying raw `client::client::Client` (test fixtures only).
    #[cfg(any(test, feature = "test-support"))]
    pub fn as_raw_mut(&mut self) -> &mut RawClient {
        &mut self.0
    }

    pub(crate) fn raw_mut(&mut self) -> &mut RawClient {
        &mut self.0
    }

    /// Default construction: revision 274.
    pub fn new(config: ClientConfig) -> Self {
        Self::new_with_revision(config, ClientRevision::R274)
    }

    /// Construct with an explicit protocol revision bound for the session.
    pub fn new_with_revision(config: ClientConfig, revision: ClientRevision) -> Self {
        Self::new_with_revision_and_http_port(config, revision, 80)
    }

    /// Construct with an explicit protocol revision and web-origin port.
    pub fn new_with_revision_and_http_port(
        config: ClientConfig,
        revision: ClientRevision,
        http_port: u16,
    ) -> Self {
        Self(RawClient::new_with_revision_and_http_port_boxed(
            config,
            to_client_revision(revision),
            http_port,
        ))
    }

    /// Host construct over shared immutable tables (revision 274).
    pub fn from_shared(
        config: ClientConfig,
        cache: Arc<Cache>,
        ifaces: Arc<Vec<Option<Box<IfType>>>>,
        ifaces_mut: impl Into<Arc<Vec<Option<Arc<IfTypeMut>>>>>,
    ) -> Self {
        Self::from_shared_with_revision(config, cache, ifaces, ifaces_mut, ClientRevision::R274)
    }

    /// Host construct over shared immutable tables with an explicit revision.
    pub fn from_shared_with_revision(
        config: ClientConfig,
        cache: Arc<Cache>,
        ifaces: Arc<Vec<Option<Box<IfType>>>>,
        ifaces_mut: impl Into<Arc<Vec<Option<Arc<IfTypeMut>>>>>,
        revision: ClientRevision,
    ) -> Self {
        Self(RawClient::from_shared_with_revision_boxed(
            config,
            cache,
            ifaces,
            ifaces_mut,
            to_client_revision(revision),
        ))
    }

    /// Construct over shared immutable tables with a frozen session profile.
    pub fn from_shared_with_profile(
        config: ClientConfig,
        cache: Arc<Cache>,
        ifaces: Arc<Vec<Option<Box<IfType>>>>,
        ifaces_mut: impl Into<Arc<Vec<Option<Arc<IfTypeMut>>>>>,
        profile: Arc<ClientSessionProfile>,
    ) -> Result<Self, String> {
        RawClient::from_shared_with_profile_boxed(config, cache, ifaces, ifaces_mut, profile)
            .map(Self)
    }

    /// Protocol revision bound to this client.
    pub fn revision(&self) -> ClientRevision {
        from_client_revision(self.0.revision())
    }

    /// Host-owned cheat admission on this client.
    pub fn cheat_admission(&self) -> CheatAdmission {
        from_client_cheat_admission(self.0.cheat_admission())
    }

    /// Update host-owned cheat admission on this client.
    pub fn set_cheat_admission(&mut self, admission: CheatAdmission) {
        self.0
            .set_cheat_admission(crate::convert::to_client_cheat_admission(admission));
    }

    /// Send a `::` cheat command through the client's admission boundary.
    pub fn send_cheat(&mut self, cmd: &str) -> CheatSend {
        from_client_cheat_send(self.0.send_cheat(cmd))
    }

    /// Snapshot of the client's current generation counters as `api::ClientGens`.
    pub fn api_gens(&self) -> ClientGens {
        from_client_gens(self.0.gens)
    }

    /// Session-start generation watermark as `api::ClientGens`.
    pub fn api_session_start_gens(&self) -> ClientGens {
        from_client_gens(self.0.session_start_gens())
    }

    /// Adopt live session state from another compatible client handle.
    pub fn adopt_from(&mut self, other: &mut Self) -> Result<(), ClientAdoptionError> {
        self.0.adopt_from(&mut other.0)
    }

    /// Fetch the login RSA modulus from the web origin.
    pub fn fetch_login_modulus_for(transport: Transport, host: &str, port: u16) -> Option<String> {
        RawClient::fetch_login_modulus_for(to_client_transport(transport), host, port)
    }

    /// Fetch the login RSA modulus with structured error reporting.
    pub fn fetch_login_modulus_checked(
        transport: Transport,
        host: &str,
        port: u16,
    ) -> Result<String, AssetFetchError> {
        RawClient::fetch_login_modulus_checked(to_client_transport(transport), host, port)
    }

    /// Fetch jag CRC checksums from the web origin.
    pub fn get_jag_checksums_for(
        transport: Transport,
        host: &str,
        port: u16,
    ) -> Result<[i32; 9], &'static str> {
        RawClient::get_jag_checksums_for(to_client_transport(transport), host, port)
    }

    /// Fetch jag CRC checksums with structured error reporting.
    pub fn get_jag_checksums_checked(
        transport: Transport,
        host: &str,
        port: u16,
    ) -> Result<[i32; 9], AssetFetchError> {
        RawClient::get_jag_checksums_checked(to_client_transport(transport), host, port)
    }
}

/// Origin and cache destination for a single JAG archive fetch.
#[derive(Clone, Copy, Debug)]
pub struct JagFetch<'a> {
    /// Transport protocol (`Tcp` / `Wss`).
    pub transport: Transport,
    /// Local cache directory path.
    pub cache_dir: &'a str,
    /// Origin hostname.
    pub host: &'a str,
    /// Origin HTTP(S) port.
    pub port: u16,
}

impl Client {
    /// Fetch one jag file from disk or the web origin.
    pub fn get_jag_file_for(
        fetch: JagFetch<'_>,
        filename: &str,
        index: usize,
        checksums: &[i32; 9],
    ) -> Option<Vec<u8>> {
        RawClient::get_jag_file_for(client::JagFileSpec {
            transport: to_client_transport(fetch.transport),
            cache_dir: fetch.cache_dir,
            host: fetch.host,
            port: fetch.port,
            filename,
            index,
            checksums,
        })
    }

    /// Fetch one jag file with structured error reporting.
    pub fn get_jag_file_checked(
        fetch: JagFetch<'_>,
        filename: &str,
        index: usize,
        checksums: &[i32; 9],
    ) -> Result<Vec<u8>, AssetFetchError> {
        RawClient::get_jag_file_checked(client::JagFileSpec {
            transport: to_client_transport(fetch.transport),
            cache_dir: fetch.cache_dir,
            host: fetch.host,
            port: fetch.port,
            filename,
            index,
            checksums,
        })
    }
}

impl Client {
    /// Whether applet coordinate `(x, y)` lies inside the 3D world viewport.
    pub fn world_viewport_hit(x: i32, y: i32) -> bool {
        RawClient::world_viewport_hit(x, y)
    }

    /// Translate applet coordinate `(x, y)` into minimap-relative offsets when hit.
    pub fn minimap_hit(x: i32, y: i32) -> Option<(i32, i32)> {
        RawClient::minimap_hit(x, y)
    }
}

impl From<RawClient> for Client {
    fn from(inner: RawClient) -> Self {
        Self::from_raw(inner)
    }
}
