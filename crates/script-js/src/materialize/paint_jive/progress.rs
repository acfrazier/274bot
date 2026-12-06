//! Skill progress: the baselines a session starts from, the gained XP per
//! skill, the level table and the level rows the paint shows.

use std::collections::HashMap;
use std::sync::LazyLock;

use super::format::{fmt_duration, fmt_locale, fmt_xp_hr, js_max, js_min, js_number};
use super::js::{js_f64, js_i32_array, js_obj_i32, js_obj_string, js_opt_i32, set};
use super::ops::{js_paint_ops, PaintOp};
use super::text::paint_skill_short;
use super::{DEFAULT_EMPTY, MAX_LEVEL, STATE};
use crate::materialize::js_values::{js_string, js_string_array, js_string_arg};

#[derive(Clone)]
struct SkillGain {
    skill: String,
    level: i32,
    xp: i32,
    gained: i32,
}

struct LevelRow {
    label: String,
    fraction: f64,
    cells: [String; 3],
}

struct Progress {
    level: f64,
    fraction: f64,
    remaining: f64,
}

pub(super) fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments,
    op: &str,
) -> Result<v8::Local<'s, v8::Value>, String> {
    match op {
        "construct" => construct(scope),
        "begin" => begin(scope, args),
        "progress" => progress_op(scope, args),
        "gains" => gains_op(scope, args),
        "levelRow" => level_row_op(scope, args),
        "paintLevels" => paint_levels_op(scope, args),
        "xpAtLevel" => xp_at_level_op(scope, args),
        "levelProgress" => level_progress_op(scope, args),
        "etaHours" => eta_hours_op(scope, args),
        other => Err(format!("unknown paint jive op {other}")),
    }
}

fn construct<'s>(scope: &mut v8::PinScope<'s, '_>) -> Result<v8::Local<'s, v8::Value>, String> {
    let id = STATE.with(|s| {
        let mut st = s.borrow_mut();
        let id = st.next_id.saturating_add(1);
        st.next_id = id;
        st.baselines.entry(id).or_default();
        id
    });
    Ok(v8::Number::new(scope, f64::from(id)).into())
}

fn begin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let id = js_opt_i32(scope, args.get(1), 0) as u32;
    let skills = js_string_array(scope, args.get(2))?;
    let xps = js_i32_array(scope, args.get(3))?;
    STATE.with(|s| {
        let mut st = s.borrow_mut();
        let map = st.baselines.entry(id).or_default();
        map.clear();
        for (skill, xp) in skills.into_iter().zip(xps) {
            map.insert(skill, xp);
        }
    });
    Ok(v8::undefined(scope).into())
}

fn progress_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let gains = collect_progress(scope, args)?;
    js_gains(scope, &gains)
}

fn gains_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let mut gains = collect_progress(scope, args)?;
    gains.retain(|g| g.gained > 0);
    gains.sort_by_key(|a| std::cmp::Reverse(a.gained));
    js_gains(scope, &gains)
}

fn level_row_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let gain = js_gain(scope, args.get(1))?;
    let mins = js_f64(scope, args.get(2), 0.0);
    js_level_row(scope, &level_row(&gain, mins))
}

fn paint_levels_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let gains = js_gain_array(scope, args.get(1))?;
    let mins = js_f64(scope, args.get(2), 0.0);
    let reserve = js_opt_i32(scope, args.get(3), 0);
    let empty = if args.get(4).is_null_or_undefined() {
        DEFAULT_EMPTY.to_string()
    } else {
        js_string_arg(scope, args.get(4))
    };
    let rows_left = js_opt_i32(scope, args.get(5), 0);
    js_paint_ops(
        scope,
        &paint_level_ops(&gains, mins, reserve, &empty, rows_left),
    )
}

fn xp_at_level_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let level = js_f64(scope, args.get(1), 0.0);
    Ok(v8::Number::new(scope, xp_at_level(level)).into())
}

fn level_progress_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let level = js_f64(scope, args.get(1), 0.0);
    let xp = js_f64(scope, args.get(2), 0.0);
    js_progress(scope, &level_progress(level, xp))
}

fn eta_hours_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let remaining = js_f64(scope, args.get(1), 0.0);
    let xp_per_hour = js_f64(scope, args.get(2), 0.0);
    match eta_hours(remaining, xp_per_hour) {
        Some(hours) => Ok(v8::Number::new(scope, hours).into()),
        None => Ok(v8::null(scope).into()),
    }
}

/// The gained XP of each skill since the session's baseline, in the order
/// the caller listed them.
fn collect_progress(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
) -> Result<Vec<SkillGain>, String> {
    let id = js_opt_i32(scope, args.get(1), 0) as u32;
    let skills = js_string_array(scope, args.get(2))?;
    let xps = js_i32_array(scope, args.get(3))?;
    let levels = js_i32_array(scope, args.get(4))?;
    Ok(STATE.with(|s| {
        let st = s.borrow();
        skill_gains(skills, &xps, &levels, st.baselines.get(&id))
    }))
}

fn skill_gains(
    skills: Vec<String>,
    xps: &[i32],
    levels: &[i32],
    start: Option<&HashMap<String, i32>>,
) -> Vec<SkillGain> {
    skills
        .into_iter()
        .enumerate()
        .map(|(i, skill)| {
            let xp = xps.get(i).copied().unwrap_or(0);
            let level = levels.get(i).copied().unwrap_or(1);
            let gained = gained_xp(start, &skill, xp);
            SkillGain {
                skill,
                level,
                xp,
                gained,
            }
        })
        .collect()
}

/// XP gained since the baseline, or 0 when the skill has no baseline.
fn gained_xp(start: Option<&HashMap<String, i32>>, skill: &str, xp: i32) -> i32 {
    start
        .and_then(|m| m.get(skill).copied())
        .map(|base| xp - base)
        .unwrap_or(0)
}

fn paint_level_ops(
    gains: &[SkillGain],
    mins: f64,
    reserve: i32,
    empty: &str,
    rows_left: i32,
) -> Vec<PaintOp> {
    if gains.is_empty() {
        return vec![PaintOp::Text(empty.to_string())];
    }
    let room = ((i64::from(rows_left) - i64::from(reserve)) / 2).max(0) as usize;
    gains
        .iter()
        .take(room)
        .flat_map(|g| {
            let row = level_row(g, mins);
            [
                PaintOp::Bar(row.label, row.fraction),
                PaintOp::Row(row.cells.to_vec()),
            ]
        })
        .collect()
}

fn level_row(g: &SkillGain, mins: f64) -> LevelRow {
    let prog = level_progress(f64::from(g.level), f64::from(g.xp));
    let per_hour = if mins > 0.5 {
        format!("{}/hr", fmt_xp_hr(f64::from(g.gained), mins))
    } else {
        "xp/hr n/a".to_string()
    };
    let label = format!("{} {}", paint_skill_short(&g.skill), js_number(prog.level));
    if prog.level >= f64::from(MAX_LEVEL) {
        return LevelRow {
            label,
            fraction: 1.0,
            cells: [per_hour, "maxed".to_string(), String::new()],
        };
    }
    let rate = if mins > 0.5 {
        (f64::from(g.gained) / mins) * 60.0
    } else {
        0.0
    };
    let eta_cell = match eta_hours(prog.remaining, rate) {
        None => "eta n/a".to_string(),
        Some(hours) => format!("eta {}", fmt_duration(hours * 60.0)),
    };
    LevelRow {
        label,
        fraction: prog.fraction,
        cells: [
            per_hour,
            format!("{} to go", fmt_locale(prog.remaining)),
            eta_cell,
        ],
    }
}

/// `levelProgress` from the reference `levelProgress.ts`: the caller's level
/// comes back untouched, the table lookup clamps, and 99 is maxed. `xpAtLevel`
/// reads 0 for an index the table has no entry for, exactly as the old array
/// did.
fn level_progress(level: f64, xp: f64) -> Progress {
    if level >= f64::from(MAX_LEVEL) {
        return Progress {
            level: f64::from(MAX_LEVEL),
            fraction: 1.0,
            remaining: 0.0,
        };
    }
    let base = xp_at_level(level);
    let next = xp_at_level(level + 1.0);
    let span = next - base;
    let into = js_min(js_max(0.0, xp - base), span);
    Progress {
        level,
        fraction: if span > 0.0 { into / span } else { 1.0 },
        remaining: js_max(0.0, next - xp),
    }
}

/// `etaHours` from the reference: null only for a spent or idle rate. A
/// non-finite rate is the caller's number and comes back as one.
fn eta_hours(remaining: f64, xp_per_hour: f64) -> Option<f64> {
    if remaining <= 0.0 || xp_per_hour <= 0.0 {
        return None;
    }
    Some(remaining / xp_per_hour)
}

static XP_TABLE: LazyLock<[i32; 100]> = LazyLock::new(|| {
        let mut out = [0; 100];
        let mut points = 0.0;
        for level in 1..MAX_LEVEL {
            points += (f64::from(level) + 300.0 * 2.0_f64.powf(f64::from(level) / 7.0)).floor();
            out[(level + 1) as usize] = (points / 4.0).floor() as i32;
        }
        out
});

fn xp_table() -> &'static [i32; 100] {
    &XP_TABLE
}

/// `XP_AT_LEVEL[Math.min(99, Math.max(1, Math.floor(level)))] ?? 0`.
fn xp_at_level(level: f64) -> f64 {
    let index = js_min(f64::from(MAX_LEVEL), js_max(1.0, level.floor()));
    if !index.is_finite() || index.fract() != 0.0 || !(1.0..=f64::from(MAX_LEVEL)).contains(&index)
    {
        return 0.0;
    }
    f64::from(xp_table()[index as usize])
}

fn js_gain(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> Result<SkillGain, String> {
    Ok(SkillGain {
        skill: js_obj_string(scope, value, "skill", ""),
        level: js_obj_i32(scope, value, "level", 1),
        xp: js_obj_i32(scope, value, "xp", 0),
        gained: js_obj_i32(scope, value, "gained", 0),
    })
}

fn js_gain_array(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
) -> Result<Vec<SkillGain>, String> {
    if value.is_null_or_undefined() {
        return Ok(Vec::new());
    }
    let arr = value
        .to_object(scope)
        .and_then(|o| v8::Local::<v8::Array>::try_from(o).ok())
        .ok_or_else(|| "expected gains array".to_string())?;
    let len = arr.length();
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        let item = arr
            .get_index(scope, i)
            .ok_or_else(|| "gains get failed".to_string())?;
        out.push(js_gain(scope, item)?);
    }
    Ok(out)
}

fn js_progress<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    progress: &Progress,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let obj = v8::Object::new(scope);
    let level = v8::Number::new(scope, progress.level).into();
    set(scope, obj, "level", level)?;
    let fraction = v8::Number::new(scope, progress.fraction).into();
    set(scope, obj, "fraction", fraction)?;
    let remaining = v8::Number::new(scope, progress.remaining).into();
    set(scope, obj, "remaining", remaining)?;
    Ok(obj.into())
}

fn js_gains<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    gains: &[SkillGain],
) -> Result<v8::Local<'s, v8::Value>, String> {
    let arr = v8::Array::new(scope, gains.len() as i32);
    for (i, g) in gains.iter().enumerate() {
        let obj = v8::Object::new(scope);
        let skill = js_string(scope, &g.skill)?;
        set(scope, obj, "skill", skill)?;
        let level = v8::Number::new(scope, f64::from(g.level)).into();
        set(scope, obj, "level", level)?;
        let xp = v8::Number::new(scope, f64::from(g.xp)).into();
        set(scope, obj, "xp", xp)?;
        let gained = v8::Number::new(scope, f64::from(g.gained)).into();
        set(scope, obj, "gained", gained)?;
        arr.set_index(scope, i as u32, obj.into())
            .ok_or_else(|| "v8 array set failed".to_string())?;
    }
    Ok(arr.into())
}

fn js_level_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &LevelRow,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let obj = v8::Object::new(scope);
    let label = js_string(scope, &row.label)?;
    set(scope, obj, "label", label)?;
    let fraction = v8::Number::new(scope, row.fraction).into();
    set(scope, obj, "fraction", fraction)?;
    let cells = v8::Array::new(scope, 3);
    for (i, cell) in row.cells.iter().enumerate() {
        let value = js_string(scope, cell)?;
        cells
            .set_index(scope, i as u32, value)
            .ok_or_else(|| "v8 cell set failed".to_string())?;
    }
    set(scope, obj, "cells", cells.into())?;
    Ok(obj.into())
}
