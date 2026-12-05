use super::errors::PacketError;
use super::send::integer;

/// One complete mouse telemetry record. Callers cannot provide encoded bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseMoveRecord {
    /// Two-byte relative movement, with fewer than eight duplicate samples.
    Delta {
        /// Duplicate samples, 0 through 7.
        duplicates: u8,
        /// Horizontal delta, -32 through 31.
        dx: i8,
        /// Vertical delta, -32 through 31.
        dy: i8,
    },
    /// Three-byte absolute movement, with fewer than eight duplicate samples.
    Absolute {
        /// Duplicate samples, 0 through 7.
        duplicates: u8,
        /// Viewport x, 0 through 764.
        x: u16,
        /// Viewport y, 0 through 502.
        y: u16,
    },
    /// Four-byte absolute movement after 8 through 2047 duplicate samples.
    Repeated {
        /// Duplicate samples, 8 through 2047.
        duplicates: u16,
        /// Viewport x, 0 through 764.
        x: u16,
        /// Viewport y, 0 through 502.
        y: u16,
    },
    /// An off-viewport sample, encoded with the client's coordinate sentinel.
    Outside {
        /// Duplicate samples, 0 through 2047.
        duplicates: u16,
    },
}

/// The complete fourteen-byte minimap trailer, including fixed client markers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MinimapTrailer {
    /// Signed click x relative to the minimap centre.
    pub click_x: i8,
    /// Signed click y relative to the minimap centre.
    pub click_y: i8,
    /// Camera yaw.
    pub camera_yaw: u16,
    /// The client's camera anti-cheat angle byte.
    pub camera_anticheat_angle: u8,
    /// The client's minimap zoom byte.
    pub minimap_zoom: u8,
    /// Fine-coordinate player x.
    pub player_x: u16,
    /// Fine-coordinate player z.
    pub player_z: u16,
    /// Whether the client selected a nearest reachable tile.
    pub nearest: bool,
}

/// Structured `ANTICHEAT_CYCLELOGIC1` optional markers and random byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CycleLogic1 {
    /// Include the leading 11499 word.
    pub prefix: bool,
    /// Include marker 139.
    pub marker139: bool,
    /// Include marker 94.
    pub marker94: bool,
    /// Include marker 65.
    pub marker65: bool,
    /// The random byte.
    pub random: u8,
}

/// Structured `ANTICHEAT_CYCLELOGIC2` optional markers and random fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CycleLogic2 {
    /// Include the leading 16791 word.
    pub prefix: bool,
    /// Include the 35025 word before the final constant.
    pub suffix: bool,
    /// The first random word.
    pub random_word_a: u16,
    /// The second random word.
    pub random_word_b: u16,
    /// The final random byte.
    pub random_tail: u8,
}

pub(super) fn mouse_record(record: MouseMoveRecord) -> Result<(u32, usize), PacketError> {
    match record {
        MouseMoveRecord::Delta { duplicates, dx, dy } => delta_record(duplicates, dx, dy),
        MouseMoveRecord::Absolute { duplicates, x, y } => absolute_record(duplicates, x, y),
        MouseMoveRecord::Repeated { duplicates, x, y } => repeated_record(duplicates, x, y),
        MouseMoveRecord::Outside { duplicates } => outside_record(duplicates),
    }
}

fn viewport_coordinate(x: u16, y: u16) -> Result<u32, PacketError> {
    integer("x", i32::from(x), 0, 764)?;
    integer("y", i32::from(y), 0, 502)?;
    Ok(u32::from(y) * 765 + u32::from(x))
}

fn delta_record(duplicates: u8, dx: i8, dy: i8) -> Result<(u32, usize), PacketError> {
    integer("duplicates", i32::from(duplicates), 0, 7)?;
    integer("dx", i32::from(dx), -32, 31)?;
    integer("dy", i32::from(dy), -32, 31)?;
    Ok((
        (u32::from(duplicates) << 12)
            | (((i32::from(dx) + 32) as u32) << 6)
            | (i32::from(dy) + 32) as u32,
        2,
    ))
}

fn absolute_record(duplicates: u8, x: u16, y: u16) -> Result<(u32, usize), PacketError> {
    integer("duplicates", i32::from(duplicates), 0, 7)?;
    Ok((
        0x80_0000 | (u32::from(duplicates) << 19) | viewport_coordinate(x, y)?,
        3,
    ))
}

fn repeated_record(duplicates: u16, x: u16, y: u16) -> Result<(u32, usize), PacketError> {
    integer("duplicates", i32::from(duplicates), 8, 2047)?;
    Ok((
        0xc000_0000 | (u32::from(duplicates) << 19) | viewport_coordinate(x, y)?,
        4,
    ))
}

fn outside_record(duplicates: u16) -> Result<(u32, usize), PacketError> {
    integer("duplicates", i32::from(duplicates), 0, 2047)?;
    if duplicates < 8 {
        Ok((0x80_0000 | (u32::from(duplicates) << 19) | 524287, 3))
    } else {
        Ok((0xc000_0000 | (u32::from(duplicates) << 19) | 524287, 4))
    }
}
