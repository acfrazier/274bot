//! Headed watch ticks for the legacy capacity probes (`null_raster` and
//! `stress50` / `stress50_full`).

use std::time::Duration;

use super::state::{LiveNull, LiveStress};

/// Headed watch: wait until both slots are scene 2, print RSS/counters, PASS.
/// Does **not** freeze-assert (operator may click the rail). Null freeze is
/// the headless `scenario` integration-test twin.
pub(super) fn live_null_tick(
    live: &mut LiveNull,
    statuses: &frontend_core::StatusBuf,
) -> Option<String> {
    if live.passed {
        return None;
    }
    let ready = statuses
        .iter()
        .filter(|status| status.ingame() && status.scene_state() == 2)
        .count();
    if ready < 2 {
        if live.started.elapsed() >= Duration::from_secs(120) {
            return Some(format!(
                "live null_raster: {ready}/2 slot(s) ingame scene 2 after 120s"
            ));
        }
        return None;
    }
    let rss = frontend_core::live::process_rss_kib();
    let Some(test2) = statuses.get("test2") else {
        return Some("live null_raster: missing test2".into());
    };
    let Some(test) = statuses.get("test") else {
        return Some("live null_raster: missing test".into());
    };
    println!("live null_raster: rss={rss}");
    println!(
        "live null_raster test2 bytes={}/{}",
        test2.bytes_in(),
        test2.bytes_out()
    );
    println!(
        "live null_raster test  bytes={}/{}",
        test.bytes_in(),
        test.bytes_out()
    );
    println!("PASS: live null_raster");
    live.saw_scene2 = true;
    live.passed = true;
    None
}

/// Headed watch: count Clients that are up — every slot is a full Client,
/// so "up" is `ingame && scene_state==2` for all of them. Announce 1, 10,
/// then 50. At 50 print PASS (with RSS) and stay open. Timeout 600s. Does
/// **not** freeze-assert (operator may click). Does **not** fail on RSS
/// magnitude — `stress50` is the release RAM check; `stress50_full` is
/// the same wall with every renderer at 50 fps.
pub(super) fn live_stress_tick(
    live: &mut LiveStress,
    statuses: &frontend_core::StatusBuf,
) -> Option<String> {
    if live.passed {
        return None;
    }
    let name = live.name;
    let n = statuses.iter().filter(|status| status.is_up()).count();
    if n >= 1 && live.last_announced < 1 {
        println!("live {name}: 1/50 up");
        live.last_announced = 1;
    }
    if n >= 10 && live.last_announced < 10 {
        println!("live {name}: 10/50 up");
        live.last_announced = 10;
    }
    if n >= 50 {
        let rss = frontend_core::live::process_rss_kib();
        let workers = client_adapter::io::OnDemand::live_workers_for(&live.host, live.port);
        let tcp = frontend_core::live::count_tcp_to(&live.host, live.port);
        let tcp_s = tcp.map(|c| c.to_string()).unwrap_or_else(|| "?".into());
        println!("PASS: live {name} rss={rss} up={n}/50 ondemand={workers} tcp={tcp_s}");
        live.last_announced = 50;
        live.passed = true;
        return None;
    }
    if live.started.elapsed() >= Duration::from_secs(600) {
        return Some(format!("live {name}: {n}/50 up after 600s"));
    }
    None
}
