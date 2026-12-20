// Focused Client implementation slice.
use super::*;

mod ondemand;
mod prefetch;
mod resources;
mod snapshot;

impl Client {
    pub fn maininit(&mut self) {
        self.maininit_with_progress(None);
    }

    pub fn maininit_with_progress(&mut self, mut progress: ProgressCb<'_>) {
        if self.already_started {
            return;
        }
        self.already_started = true;
        // TS produces `errorLoading` only inside `maininit`; `Client::new`'s
        // pre-maininit unpack may have set it (and framerate 1) for a cache
        // that `maininit` can repair, so reset both before fetching.
        self.error_loading = false;
        self.shell.set_framerate(50);
        self.report_progress(&mut progress, "Loading...", 0);
        let Some(checksums) = self.fetch_jag_checksums(&mut progress) else {
            if self.shell.state != -2 {
                self.error_loading = true;
                self.shell.set_framerate(1);
            }
            return;
        };
        self.jag_checksum = checksums;
        if !self.init_fetch_resources(&mut progress) {
            return;
        }
        self.init_load_cache();
        self.init_load_resources();
        if !self.init_load_on_demand(&mut progress) {
            return;
        }
        let snapshot_loaded = self.init_snapshot();
        self.init_prefetch(&mut progress, snapshot_loaded);
        self.report_progress(&mut progress, "Preparing game engine", 100);
    }

    pub(crate) fn fetch_jag_checksums(
        &mut self,
        progress: &mut ProgressCb<'_>,
    ) -> Option<[i32; 9]> {
        let mut wait = self.fetch_retry_wait;
        let mut retries = 0;
        let result = loop {
            if self.shell.state == -2 {
                break None;
            }
            self.report_progress(progress, "Connecting to web server", 10);
            if self.shell.state == -2 {
                break None;
            }
            let (transport, host, port) = self.session_asset_endpoint();
            let fetched = if self.session_profile.is_some() {
                Self::get_jag_checksums_for(transport, &host, port)
            } else {
                Self::get_jag_checksums(&host, port)
            };
            let error = match fetched {
                Ok(checksums) => {
                    if self
                        .session_profile
                        .as_ref()
                        .and_then(|profile| profile.expected_crc())
                        .is_some_and(|expected| expected != checksums)
                    {
                        self.report_progress(progress, "Cache identity mismatch", 10);
                        break None;
                    }
                    break Some(checksums);
                }
                Err(error) => error,
            };
            retries += 1;
            if retries >= 10 {
                // Java deob 11252-11257 / TS 730-733: at `retries >= 10`
                // the countdown message becomes "Game updated - please
                // reload page".
                self.report_progress(progress, "Game updated - please reload page", 10);
                break None;
            }
            if !self.retry_countdown(progress, wait, error, 10) {
                break None;
            }
            wait = (wait * 2).min(Duration::from_secs(60));
        };
        result
    }

    pub(crate) fn retry_countdown(
        &mut self,
        progress: &mut ProgressCb<'_>,
        wait: Duration,
        message: &str,
        pct: i32,
    ) -> bool {
        let ticks = wait.as_secs().max(1);
        let step = wait / ticks as u32;
        for remaining in (1..=ticks).rev() {
            if self.shell.state == -2 {
                return false;
            }
            self.report_progress(
                progress,
                &format!("{message} - Will retry in {remaining} secs."),
                pct,
            );
            if self.shell.state == -2 {
                return false;
            }
            thread::sleep(step);
        }
        true
    }

    pub(crate) fn fetch_jag_file(
        &mut self,
        progress: &mut ProgressCb<'_>,
        display: &str,
        pct: i32,
        filename: &str,
        index: usize,
        checksums: &[i32; 9],
    ) -> Option<Vec<u8>> {
        let mut wait = self.fetch_retry_wait;
        let mut retries = 0;
        loop {
            if self.shell.state == -2 {
                return None;
            }
            self.report_progress(progress, &format!("Requesting {display}"), pct);
            if self.shell.state == -2 {
                return None;
            }
            let cache_dir = self.session_cache_dir();
            let (transport, host, port) = self.session_asset_endpoint();
            let bytes = if self.session_profile.is_some() {
                Self::get_jag_file_for(JagFileSpec {
                    transport,
                    cache_dir: &cache_dir,
                    host: &host,
                    port,
                    filename,
                    index,
                    checksums,
                })
            } else {
                Self::get_jag_file(&cache_dir, &host, port, filename, index, checksums)
            };
            if let Some(bytes) = bytes {
                return Some(bytes);
            }
            retries += 1;
            if retries >= 10 {
                self.report_progress(progress, "Game updated - please reload page", pct);
                return None;
            }
            if !self.retry_countdown(progress, wait, "Error loading", pct) {
                return None;
            }
            wait = (wait * 2).min(Duration::from_secs(60));
        }
    }
}
