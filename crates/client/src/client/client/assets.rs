// Focused Client implementation slice.
use super::*;

#[derive(Debug, Clone, Copy)]
pub struct JagFileSpec<'a> {
    pub transport: crate::Transport,
    pub cache_dir: &'a str,
    pub host: &'a str,
    pub port: u16,
    pub filename: &'a str,
    pub index: usize,
    pub checksums: &'a [i32; 9],
}

impl Client {
    pub(crate) fn unpack_jagfx(cache_dir: &str, lowmem: bool, revision: ClientRevision) -> JagFX {
        if revision.is_377() {
            JagFX::load_shared_377(cache_dir, lowmem)
        } else {
            JagFX::load_shared(cache_dir, lowmem)
        }
    }

    pub(crate) fn load_cache_revision(
        cache_dir: &str,
        lowmem: bool,
        revision: ClientRevision,
    ) -> Result<LoadedCache, ()> {
        if revision.is_377() {
            return crate::config::runtime_377::load_cache_377(cache_dir, lowmem)
                .map(|mut loaded| {
                    loaded.cache.revision_377 = Some(Box::new(crate::config::CacheRevision377 {
                        config: loaded.cache_fields_377,
                        interfaces: loaded.interface_fields_377,
                    }));
                    (loaded.cache, loaded.ifaces, loaded.ifaces_mut)
                })
                .map_err(|error| {
                    eprintln!("377 cache: {error}");
                });
        }
        Self::load_cache(cache_dir)
    }

    pub(crate) fn load_cache(cache_dir: &str) -> Result<LoadedCache, ()> {
        let cache_present = JAG_FILES
            .iter()
            .any(|name| Path::new(&format!("{cache_dir}/{name}")).is_file());
        if !cache_present {
            return Ok((Cache::default(), Vec::new(), Vec::new()));
        }
        let bytes = std::fs::read(format!("{cache_dir}/config")).map_err(|_| ())?;
        let cache = unpack_cache(bytes)?;
        let (ifaces, ifaces_mut) = load_interfaces(cache_dir);
        Ok((cache, ifaces, ifaces_mut))
    }
}

fn unpack_cache(bytes: Vec<u8>) -> Result<Cache, ()> {
    catch_unwind(AssertUnwindSafe(|| Cache::unpack(&JagFile::new(bytes)))).map_err(|_| ())
}

type InterfaceTables = (Vec<Option<Box<IfType>>>, Vec<Option<Arc<IfTypeMut>>>);
type MutableInterfaceTables = (Vec<Option<Box<IfType>>>, Vec<Option<Box<IfTypeMut>>>);

fn load_interfaces(cache_dir: &str) -> InterfaceTables {
    let Ok(bytes) = std::fs::read(format!("{cache_dir}/interface")) else {
        return (Vec::new(), Vec::new());
    };
    let Ok((ifaces, ifaces_mut)) = unpack_interfaces(bytes) else {
        return (Vec::new(), Vec::new());
    };
    let ifaces_mut = share_interfaces(ifaces_mut);
    (ifaces, ifaces_mut)
}

fn share_interfaces(interfaces: Vec<Option<Box<IfTypeMut>>>) -> Vec<Option<Arc<IfTypeMut>>> {
    interfaces.into_iter().map(share_interface).collect()
}

fn share_interface(slot: Option<Box<IfTypeMut>>) -> Option<Arc<IfTypeMut>> {
    slot.map(|slot| Arc::new(*slot))
}

fn unpack_interfaces(bytes: Vec<u8>) -> Result<MutableInterfaceTables, ()> {
    catch_unwind(AssertUnwindSafe(|| IfType::unpack(&JagFile::new(bytes)))).map_err(|_| ())
}

impl Client {
    pub(crate) fn http_get(
        host: &str,
        port: u16,
        path: &str,
        proof: BodyProof,
    ) -> Result<Vec<u8>, AssetFetchError> {
        Self::http_get_plain(host, port, path, proof)
    }

    pub(crate) fn http_get_for(
        transport: crate::Transport,
        host: &str,
        port: u16,
        path: &str,
        proof: BodyProof,
    ) -> Result<Vec<u8>, AssetFetchError> {
        Self::http_get_to(transport, host, (host, port), path, proof)
    }

    pub(crate) fn http_get_to(
        transport: crate::Transport,
        host: &str,
        target: impl std::net::ToSocketAddrs,
        path: &str,
        proof: BodyProof,
    ) -> Result<Vec<u8>, AssetFetchError> {
        if transport.uses_tls() {
            Self::https_get_to(host, target, path, None, proof)
        } else {
            Self::http_get_plain_to(host, target, path, proof)
        }
    }

    pub(crate) fn http_get_plain(
        host: &str,
        port: u16,
        path: &str,
        proof: BodyProof,
    ) -> Result<Vec<u8>, AssetFetchError> {
        Self::http_get_plain_to(host, (host, port), path, proof)
    }

    pub(crate) fn http_get_plain_to(
        host: &str,
        target: impl std::net::ToSocketAddrs,
        path: &str,
        proof: BodyProof,
    ) -> Result<Vec<u8>, AssetFetchError> {
        use std::io::Write;
        let connect = || -> io::Result<std::net::TcpStream> {
            let mut stream = std::net::TcpStream::connect(target)?;
            stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            write!(stream, "GET {path} HTTP/1.0\r\nHost: {host}\r\n\r\n")?;
            Ok(stream)
        };
        let mut stream = connect().map_err(|_| AssetFetchError::Connection)?;
        let (received, end) = Self::read_reply(&mut stream);
        reply_body(&received, end, proof)
    }

    pub(crate) fn read_reply(stream: &mut impl io::Read) -> (Vec<u8>, ReplyEnd) {
        let mut received = Vec::new();
        // `read_to_end` leaves the bytes it read in `received` when it fails.
        let end = match stream.read_to_end(&mut received) {
            Ok(_) => ReplyEnd::Closed,
            Err(_) => ReplyEnd::Broken,
        };
        (received, end)
    }

    pub(crate) fn https_get(
        host: &str,
        port: u16,
        path: &str,
        login_key_timeout: Option<Duration>,
        proof: BodyProof,
    ) -> Result<Vec<u8>, AssetFetchError> {
        Self::https_get_to(host, (host, port), path, login_key_timeout, proof)
    }

    pub(crate) fn https_get_to(
        host: &str,
        target: impl std::net::ToSocketAddrs,
        path: &str,
        login_key_timeout: Option<Duration>,
        proof: BodyProof,
    ) -> Result<Vec<u8>, AssetFetchError> {
        let mut stream = connect_https(host, target, path, login_key_timeout)
            .ok_or(AssetFetchError::Connection)?;
        let (received, end) = Self::read_reply(&mut stream);
        reply_body(&received, end, proof)
    }
}

fn connect_https(
    host: &str,
    target: impl std::net::ToSocketAddrs,
    path: &str,
    login_key_timeout: Option<Duration>,
) -> Option<crate::tls::TlsStream<std::net::TcpStream>> {
    use std::io::Write;
    let tcp = connect_tls_tcp(target, login_key_timeout)?;
    configure_tls_tcp(&tcp, login_key_timeout)?;
    let config = tls_client_config().ok()?;
    let mut stream = crate::tls::connect_with(config, host, tcp).ok()?;
    write!(
        stream,
        "GET {path} HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    Some(stream)
}

fn connect_tls_tcp(
    target: impl std::net::ToSocketAddrs,
    login_key_timeout: Option<Duration>,
) -> Option<std::net::TcpStream> {
    if let Some(timeout) = login_key_timeout {
        target
            .to_socket_addrs()
            .ok()?
            .find_map(|addr| std::net::TcpStream::connect_timeout(&addr, timeout).ok())
    } else {
        std::net::TcpStream::connect(target).ok()
    }
}

fn configure_tls_tcp(tcp: &std::net::TcpStream, login_key_timeout: Option<Duration>) -> Option<()> {
    tcp.set_read_timeout(Some(login_key_timeout.unwrap_or(Duration::from_secs(8))))
        .ok()?;
    if let Some(timeout) = login_key_timeout {
        tcp.set_write_timeout(Some(timeout)).ok()?;
    }
    Some(())
}

impl Client {
    pub fn login_modulus_from_client_js(body: &[u8]) -> Option<String> {
        let mut start = 0;
        while start < body.len() {
            if !body[start].is_ascii_digit() {
                start += 1;
                continue;
            }
            let end = start
                + body[start..]
                    .iter()
                    .take_while(|b| b.is_ascii_digit())
                    .count();
            if end - start >= 250 {
                return std::str::from_utf8(&body[start..end])
                    .ok()
                    .map(str::to_owned);
            }
            start = end;
        }
        None
    }

    pub fn fetch_login_modulus_for(
        transport: crate::Transport,
        host: &str,
        port: u16,
    ) -> Option<String> {
        Self::fetch_login_modulus_checked(transport, host, port).ok()
    }

    pub fn fetch_login_modulus_checked(
        transport: crate::Transport,
        host: &str,
        port: u16,
    ) -> Result<String, AssetFetchError> {
        let body = if transport.uses_tls() {
            Self::https_get(
                host,
                port,
                "/client/client.js",
                Some(Duration::from_secs(2)),
                BodyProof::LoginKey,
            )?
        } else {
            Self::http_get_plain(host, port, "/client/client.js", BodyProof::LoginKey)?
        };
        let key = Self::login_modulus_from_client_js(&body).ok_or(AssetFetchError::Checksum)?;
        match key.len().cmp(&LOGIN_MODULUS_DIGITS) {
            std::cmp::Ordering::Less => Err(AssetFetchError::Incomplete),
            std::cmp::Ordering::Equal => Ok(key),
            std::cmp::Ordering::Greater => Err(AssetFetchError::Checksum),
        }
    }

    pub(crate) fn get_jag_checksums(host: &str, port: u16) -> Result<[i32; 9], &'static str> {
        let body = Self::http_get(host, port, "/crc", BodyProof::Checksums)
            .map_err(AssetFetchError::message)?;
        Self::parse_jag_checksums(&body)
    }

    pub fn get_jag_checksums_for(
        transport: crate::Transport,
        host: &str,
        port: u16,
    ) -> Result<[i32; 9], &'static str> {
        Self::get_jag_checksums_checked(transport, host, port).map_err(AssetFetchError::message)
    }

    pub fn get_jag_checksums_checked(
        transport: crate::Transport,
        host: &str,
        port: u16,
    ) -> Result<[i32; 9], AssetFetchError> {
        Self::get_jag_checksums_at(transport, host, (host, port))
    }

    pub(crate) fn get_jag_checksums_at(
        transport: crate::Transport,
        host: &str,
        target: impl std::net::ToSocketAddrs,
    ) -> Result<[i32; 9], AssetFetchError> {
        let body = Self::http_get_to(transport, host, target, "/crc", BodyProof::Checksums)?;
        Self::parse_jag_checksums(&body).map_err(|_| AssetFetchError::Checksum)
    }

    pub(crate) fn parse_jag_checksums(body: &[u8]) -> Result<[i32; 9], &'static str> {
        if body.len() < 40 {
            return Err("checksum problem");
        }
        let mut p = Packet::new(body[..40].to_vec());
        let mut checksum = [0i32; 9];
        for slot in &mut checksum {
            *slot = p.g4();
        }
        let expected = p.g4();
        let mut calculated: i32 = 1234;
        for c in checksum {
            calculated = calculated.wrapping_shl(1).wrapping_add(c);
        }
        if expected != calculated {
            return Err("checksum problem");
        }
        Ok(checksum)
    }

    pub fn get_jag_file(
        cache_dir: &str,
        host: &str,
        port: u16,
        filename: &str,
        index: usize,
        checksums: &[i32; 9],
    ) -> Option<Vec<u8>> {
        Self::get_jag_file_for(JagFileSpec {
            transport: crate::Transport::Tcp,
            cache_dir,
            host,
            port,
            filename,
            index,
            checksums,
        })
    }

    pub fn get_jag_file_for(spec: JagFileSpec<'_>) -> Option<Vec<u8>> {
        Self::get_jag_file_checked(spec).ok()
    }

    pub fn get_jag_file_checked(spec: JagFileSpec<'_>) -> Result<Vec<u8>, AssetFetchError> {
        let &crc = spec
            .checksums
            .get(spec.index)
            .ok_or(AssetFetchError::Checksum)?;
        let cached = std::fs::read(format!("{}/{}", spec.cache_dir, spec.filename)).ok();
        if let Some(bytes) = cached {
            if Packet::getcrc(&bytes, 0, bytes.len()) == crc {
                return Ok(bytes);
            }
        }
        let bytes = Self::http_get_for(
            spec.transport,
            spec.host,
            spec.port,
            &format!("/{}{crc}", spec.filename),
            BodyProof::Crc(crc),
        )?;
        Self::accept_jag_download(spec.cache_dir, spec.filename, crc, bytes)
    }

    pub(crate) fn accept_jag_download(
        cache_dir: &str,
        filename: &str,
        crc: i32,
        bytes: Vec<u8>,
    ) -> Result<Vec<u8>, AssetFetchError> {
        if Packet::getcrc(&bytes, 0, bytes.len()) != crc {
            return Err(AssetFetchError::Checksum);
        }
        let _ = std::fs::create_dir_all(cache_dir);
        let _ = std::fs::write(format!("{cache_dir}/{filename}"), &bytes);
        Ok(bytes)
    }

    pub(crate) fn read_jag_checksums(cache_dir: &str) -> [i32; 9] {
        let mut checksum = [0i32; 9];
        for (slot, name) in JAG_FILES.iter().enumerate() {
            if let Ok(bytes) = std::fs::read(format!("{cache_dir}/{name}")) {
                checksum[slot + 1] = Packet::getcrc(&bytes, 0, bytes.len());
            }
        }
        checksum
    }

    pub(crate) fn load_on_demand(
        config: &ClientConfig,
        profile: Option<&ClientSessionProfile>,
        revision: ClientRevision,
    ) -> Result<Option<OnDemand>, String> {
        let cache_dir = profile
            .map(|profile| profile.cache_dir().to_string_lossy().into_owned())
            .unwrap_or_else(|| config.cache_dir.clone());
        let Some(bytes) = read_versionlist(&cache_dir)? else {
            return Ok(None);
        };
        catch_unwind(AssertUnwindSafe(|| {
            let versionlist = JagFile::new(bytes);
            match profile {
                Some(profile) => load_bound_on_demand(&versionlist, profile, &cache_dir),
                None => Ok(load_unbound_on_demand(&versionlist, config, revision)),
            }
        }))
        .map_err(|_| "invalid bound versionlist".to_string())?
    }
}

fn read_versionlist(cache_dir: &str) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(format!("{cache_dir}/versionlist")) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("failed to read bound versionlist: {error}")),
    }
}

fn load_bound_on_demand(
    versionlist: &JagFile,
    profile: &ClientSessionProfile,
    cache_dir: &str,
) -> Result<Option<OnDemand>, String> {
    OnDemand::new_bound(
        versionlist,
        OnDemandBinding {
            transport: profile.transport(),
            revision: profile.revision(),
            host: profile.game_host(),
            port: profile.game_port(),
            cache_dir,
            content_id: profile.content_id(),
            file_store_dir: profile.file_store_dir().and_then(|path| path.to_str()),
        },
        profile
            .ondemand_persist_dir()
            .and_then(|path| path.to_str()),
        profile.map_archive().cloned(),
    )
    .map(Some)
}

fn load_unbound_on_demand(
    versionlist: &JagFile,
    config: &ClientConfig,
    revision: ClientRevision,
) -> Option<OnDemand> {
    OnDemand::new_with_revision(
        versionlist,
        &config.host,
        config.port,
        &config.cache_dir,
        Arc::new(AtomicBool::new(false)),
        revision,
    )
}

impl Client {
    pub fn set_progress(&mut self, message: &str, percent: i32) {
        self.last_progress_percent = percent;
        self.last_progress_message = message.to_string();
    }

    pub(crate) fn report_progress(
        &mut self,
        progress: &mut ProgressCb<'_>,
        message: &str,
        percent: i32,
    ) {
        self.set_progress(message, percent);
        if let Some(cb) = progress.as_deref_mut() {
            cb(self, message, percent);
        }
    }

    pub(crate) fn prefetch_on_demand(&mut self) -> &mut OnDemand {
        self.on_demand
            .as_mut()
            .expect("maininit prefetch runs only with a loaded OnDemand")
    }
}
