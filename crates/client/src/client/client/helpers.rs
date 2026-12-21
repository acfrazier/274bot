// Free helpers shared by client implementation modules.
use super::*;

/// `combatColourCode` from Client.ts (9868-9897): the @-colour prefix for
/// the level-relative combat level shown on npc/player menu options.
pub(crate) fn combat_colour_code(viewer_level: i32, other_level: i32) -> &'static str {
    let diff = viewer_level - other_level;
    match diff {
        _ if diff < -9 => "@red@",
        _ if diff < -6 => "@or3@",
        _ if diff < -3 => "@or2@",
        _ if diff < 0 => "@or1@",
        _ if diff > 9 => "@gre@",
        _ if diff > 6 => "@gr3@",
        _ if diff > 3 => "@gr2@",
        _ if diff > 0 => "@gr1@",
        _ => "@yel@",
    }
}

#[derive(Clone, Copy)]
pub(crate) enum DetachedMovementTarget {
    Player { index: usize, x: i32, z: i32 },
    Npc { index: usize, x: i32, z: i32 },
}

/// The `Midi` backend for a fresh client: rustysynth behind `audio`, headless
/// `NullMidi` otherwise. Shared with the audio-output thread, which renders
/// through the same instance (`Midi::render`).
pub(crate) fn midi_backend(cache_dir: &str) -> Arc<Mutex<dyn Midi>> {
    #[cfg(feature = "audio")]
    {
        Arc::new(Mutex::new(crate::sound::RustyMidi::new(cache_dir)))
    }
    #[cfg(not(feature = "audio"))]
    {
        let _ = cache_dir;
        Arc::new(Mutex::new(crate::sound::NullMidi))
    }
}

pub(crate) type LoadedCache = (Cache, Vec<Option<Box<IfType>>>, Vec<Option<Arc<IfTypeMut>>>);

pub(crate) type ProgressCb<'a> = Option<&'a mut dyn FnMut(&mut Client, &str, i32)>;

/// A login socket failure. The title keeps the original client's
/// "Error connecting to server." line; the receipt keeps the cause.
pub(crate) fn io_error(stage: LoginStage, error: &std::io::Error) -> LoginError {
    transport_error(LoginTransportError::from_io(stage, error))
}

pub(crate) fn transport_error(transport: LoginTransportError) -> LoginError {
    LoginError {
        transport: Some(transport),
        ..LoginError::response(-1, "", "Error connecting to server.")
    }
}

/// The TS title button hit test: a left click within ±75×±20 of the
/// button's centre (the `titlebutton` sprite is 150×40).
pub(crate) fn title_button_clicked(
    button: i32,
    x: i32,
    y: i32,
    centre_x: i32,
    centre_y: i32,
) -> bool {
    button == 1
        && x >= centre_x - 75
        && x <= centre_x + 75
        && y >= centre_y - 20
        && y <= centre_y + 20
}

/// `Client.levelExperience` from client-ts: cumulative XP thresholds for
/// levels 1..99, computed in the TS static initializer.
pub(crate) fn level_experience() -> &'static [i32; 99] {
    static TABLE: OnceLock<[i32; 99]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = [0i32; 99];
        let mut acc: i32 = 0;
        for (i, entry) in table.iter_mut().enumerate() {
            let level = (i + 1) as f64;
            // TS `(level + Math.pow(2.0, level / 7.0) * 300.0) | 0`
            let delta = (level + 2.0f64.powf(level / 7.0) * 300.0) as i32;
            acc += delta;
            // TS `(acc / 4) | 0`
            *entry = acc / 4;
        }
        table
    })
}

/// Grow-on-write store matching the TS plain-array assignment `var[id] = v`
/// (plain arrays extend on out-of-range writes).
pub(crate) fn grow_write(table: &mut Vec<i32>, id: i32, value: i32) {
    let index = id as usize;
    if index >= table.len() {
        table.resize(index + 1, 0);
    }
    table[index] = value;
}

pub(crate) fn ensure_index<T, F>(
    table: &mut Vec<T>,
    index: usize,
    max: usize,
    make: F,
) -> Option<&mut T>
where
    F: FnMut() -> T,
{
    if index >= max {
        return None;
    }
    if index >= table.len() {
        table.resize_with(index + 1, make);
    }
    table.get_mut(index)
}

pub(crate) fn ensure_slot<T, F>(
    table: &mut Vec<Option<Box<T>>>,
    index: usize,
    max: usize,
    make: F,
) -> Option<&mut Option<Box<T>>>
where
    F: FnOnce() -> Box<T>,
{
    if index >= max {
        return None;
    }
    if index >= table.len() {
        table.resize_with(index + 1, || None);
    }
    let slot = table.get_mut(index)?;
    if slot.is_none() {
        *slot = Some(make());
    }
    Some(slot)
}

pub(crate) fn set_indexed_i32(table: &mut Vec<i32>, index: usize, max: usize, value: i32) {
    if index >= max {
        return;
    }
    if index >= table.len() {
        table.resize(index + 1, 0);
    }
    table[index] = value;
}

pub(crate) fn copy_indexed_i32(table: &mut Vec<i32>, max: usize, source: &[i32]) {
    for (index, &value) in source.iter().enumerate() {
        if index >= max {
            break;
        }
        set_indexed_i32(table, index, max, value);
    }
}

pub(crate) fn set_slot<T>(
    table: &mut Vec<Option<Box<T>>>,
    index: usize,
    max: usize,
    value: Option<Box<T>>,
) {
    if index >= max {
        return;
    }
    if index >= table.len() {
        table.resize_with(index + 1, || None);
    }
    table[index] = value;
}

pub(crate) fn take_slot<T>(
    table: &mut Vec<Option<Box<T>>>,
    index: usize,
    max: usize,
) -> Option<Box<T>> {
    ensure_index(table, index, max, || None).and_then(|slot| slot.take())
}

pub fn seed_entity_arrays(client: &mut super::Client) {
    seed_entity_arrays_bounded(
        client,
        MAX_NPC_COUNT,
        MAX_PLAYER_COUNT,
        REMOVAL_CAPACITY,
        PICK_CAPACITY,
    );
    client.menu_option.resize_with(MENU_CAPACITY, String::new);
    client.menu_action.resize(MENU_CAPACITY, 0);
    client.menu_param_a.resize(MENU_CAPACITY, 0);
    client.menu_param_b.resize(MENU_CAPACITY, 0);
    client.menu_param_c.resize(MENU_CAPACITY, 0);
}

pub fn seed_entity_arrays_bounded(
    client: &mut super::Client,
    npc_max: usize,
    player_max: usize,
    removal_max: usize,
    pick_max: usize,
) {
    client.npc.resize_with(npc_max, || None);
    client.players.resize_with(player_max, || None);
    client.player_ids.resize(player_max, 0);
    client.npc_ids.resize(npc_max, 0);
    client.entity_removal_ids.resize(removal_max, 0);
    client.entity_update_ids.resize(player_max, 0);
    client
        .player_appearance_buffer
        .resize_with(player_max, || None);
    client.pick_typecodes.resize(pick_max, 0);
}

/// Stand-in for Java `(int)(Math.random() * 99999999)`: a non-negative
/// value below 100_000_000 for the login Isaac seed.
pub(crate) fn login_random() -> i32 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut x = nanos ^ COUNTER.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed);
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    let r = x.wrapping_mul(0x2545_f491_4f6c_dd1d);
    ((r >> 32) % 99_999_999) as i32
}

/// Per-client login uid for the 274 handshake RSA block (Java 274
/// `loginUid`): clock nanos XOR an `AtomicU64` (like `login_random`), retried
/// if the mix lands on 0 or the old shared `1337` constant. The counter
/// advances on every attempt so concurrent `Client::new` cannot collide on
/// the same tick and a 0/1337 retry cannot livelock.
pub(crate) fn login_uid() -> i32 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    loop {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let mut x = now ^ COUNTER.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed);
        x ^= x >> 16;
        x = x.wrapping_mul(0x7feb_352d);
        x ^= x >> 15;
        x = x.wrapping_mul(0x846c_a68b);
        x ^= x >> 16;
        let uid = x as i32;
        if uid != 0 && uid != 1337 {
            return uid;
        }
    }
}
