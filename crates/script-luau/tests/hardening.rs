//! Failure modes of the Luau sandbox that a hostile or careless script can
//! reach (ADR 0023 items 12, 26, 28 and 30). Each test starts a real run from
//! `LuauSurfaceFactory` and lets a script do the thing that must not work.
//!
//! - A request that the allocator refused must end the run with `luau-memory`,
//!   in whatever form the VM reports it, also when the script catches it.
//! - No library call converts a string to a number, so one call cannot hold
//!   the VM for many conversions with no check.
//! - The VM library converts no more values at a binding than the cap of a
//!   library call.

pub mod support;

use script::surface::{LentOutcome, SurfaceRun, TickOutcome};
use support::{snapshot, spawn, stop, tick};

/// A run whose first tick builds `fixture` and whose second tick runs `body`.
/// The second tick logs `after` when `body` ends in any way that the script
/// can observe.
fn two_tick_source(fixture: &str, body: &str) -> String {
    format!(
        "{fixture}\nlocal armed = false\nreturn {{\n    tick = function()\n        \
         if not armed then armed = true return end\n        {body}\n        \
         api.log('after')\n    end,\n}}\n"
    )
}

fn armed_run(fixture: &str, body: &str) -> Box<dyn SurfaceRun> {
    let mut run = spawn(&two_tick_source(fixture, body));
    assert_eq!(
        tick(&mut *run, &snapshot(1)),
        LentOutcome::Accepted,
        "the fixture tick"
    );
    run.drain_tick_outcomes();
    run
}

/// The second tick must end the run with the memory verdict, and no statement
/// after the refused request may run.
fn assert_refusal_is_terminal(name: &str, fixture: &str, body: &str) {
    let mut run = armed_run(fixture, body);
    let outcome = tick(&mut *run, &snapshot(2));
    let logs = run.drain_logs();
    let LentOutcome::Failed(failure) = outcome else {
        panic!("{name}: the script continued after a refused request: {outcome:?} {logs:?}");
    };
    assert_eq!(failure.code.as_ref(), "luau-memory", "{name}: {failure:?}");
    assert!(logs.is_empty(), "{name}: script code ran on: {logs:?}");
    assert_eq!(
        tick(&mut *run, &snapshot(3)),
        LentOutcome::Refused,
        "{name}: a tripped run takes no later dispatch"
    );
}

/// The stack of a library result cannot grow, so the VM's C interface reports
/// a stack overflow. The allocator refused that growth: the script may not
/// catch the report and go on (`VM/src/lapi.cpp:158-193`). The text fixtures
/// ask for 600,000 slots, under the count limit of the C stack (1,000,000),
/// and hold 9 MiB of live heap, so the allocator is the one that refuses.
#[test]
fn refused_stack_growth_of_a_library_result_is_terminal_when_caught() {
    let unpack = "local values = table.create(540000, 0)";
    let text = "local pad = buffer.create(9 * 1024 * 1024)\nlocal text = string.rep('x', 600000)";
    for (name, fixture, body) in [
        (
            "table.unpack",
            unpack,
            "pcall(function() return select('#', table.unpack(values)) end)",
        ),
        (
            "table.unpack in xpcall",
            unpack,
            "xpcall(function() return select('#', table.unpack(values)) end, \
             function(message) return message end)",
        ),
        (
            "table.unpack in nested pcall",
            unpack,
            "pcall(pcall, pcall, function() return select('#', table.unpack(values)) end)",
        ),
        (
            "string.byte",
            text,
            "pcall(function() return select('#', string.byte(text, 1, -1)) end)",
        ),
        (
            "string method byte",
            text,
            "pcall(function() return select('#', text:byte(1, -1)) end)",
        ),
        (
            "utf8.codepoint",
            text,
            "pcall(function() return select('#', utf8.codepoint(text, 1, -1)) end)",
        ),
    ] {
        assert_refusal_is_terminal(name, fixture, body);
    }
}

/// The same report with no protected call reaches the host as an ordinary
/// error. It is still a refused request, not a tick error that the run
/// survives.
#[test]
fn refused_stack_growth_of_a_library_result_is_terminal_when_uncaught() {
    assert_refusal_is_terminal(
        "uncaught table.unpack",
        "local values = table.create(540000, 0)",
        "local count = select('#', table.unpack(values))",
    );
}

/// The iterators that `ipairs` and `utf8.codes` return can be called by hand,
/// and the native ones read their second argument with a conversion that
/// accepts a string. The returned iterators refuse that string, and a `for`
/// loop over either function is unchanged (ADR 0023 item 26).
#[test]
fn returned_iterators_refuse_a_string_for_the_numeric_argument() {
    let mut run = armed_run(
        "",
        "local next_item = ipairs({'x'})\n        \
         local ok_i, message_i = pcall(next_item, {'x'}, '0')\n        \
         api.log('ipairs ' .. tostring(ok_i) .. ' ' .. tostring(string.find(message_i, 'string is not allowed for a numeric argument', 1, true) ~= nil))\n        \
         local next_code = utf8.codes('abc')\n        \
         local ok_c, message_c = pcall(next_code, 'abc', '1')\n        \
         api.log('codes ' .. tostring(ok_c) .. ' ' .. tostring(string.find(message_c, 'string is not allowed for a numeric argument', 1, true) ~= nil))\n        \
         local seen = {}\n        \
         for index, value in ipairs({'a', 'b'}) do table.insert(seen, index .. value) end\n        \
         for position, code in utf8.codes('ab') do table.insert(seen, position .. ':' .. code) end\n        \
         local index, value = next_item({'x'}, 0)\n        \
         local position, code = next_code('abc', 0)\n        \
         api.log(table.concat(seen, ',') .. ' ' .. index .. value .. ' ' .. position .. ':' .. code)",
    );
    let outcome = tick(&mut *run, &snapshot(2));
    let logs = run.drain_logs();
    assert_eq!(outcome, LentOutcome::Accepted, "{logs:?}");
    assert_eq!(
        logs,
        [
            "ipairs false true",
            "codes false true",
            "1a,2b,1:97,2:98 1x 1:97",
            "after"
        ]
    );
}

/// A refused request inside `onStop` is the failure of the hook, also when
/// the hook catches the report.
#[test]
fn refused_stack_growth_in_the_stop_hook_is_the_hook_failure() {
    let mut run = spawn(
        r#"
        local values = table.create(540000, 0)
        return {
            tick = function() end,
            onStop = function()
                pcall(function() return select('#', table.unpack(values)) end)
                api.log('after')
            end,
        }
        "#,
    );
    assert_eq!(tick(&mut *run, &snapshot(1)), LentOutcome::Accepted);
    let done = stop(run);
    assert_eq!(
        done.hook_failure
            .as_ref()
            .map(|failure| failure.code.as_ref()),
        Some("luau-memory"),
        "{done:?}"
    );
    assert!(done.logs.is_empty(), "the hook ran on: {:?}", done.logs);
}

/// The texts that the guard treats as a refused request are literals of the
/// pinned VM. A count-limited stack overflow of script code keeps its source
/// position and stays an error that the script can catch.
#[test]
fn a_call_depth_overflow_of_script_code_stays_catchable() {
    let mut run = armed_run(
        "local function dive(depth) return 1 + dive(depth + 1) end",
        "local ok, message = pcall(dive, 1)\n        \
         api.log(tostring(ok) .. ' ' .. tostring(string.find(message, 'stack overflow', 1, true) ~= nil))",
    );
    assert_eq!(tick(&mut *run, &snapshot(2)), LentOutcome::Accepted);
    assert_eq!(run.drain_logs(), ["false true", "after"]);
    assert_eq!(
        run.drain_tick_outcomes(),
        [TickOutcome::Success {
            tick: 2,
            generation: 1
        }]
    );
}

/// One `string.format` call converted each string argument of a numeric
/// specifier to a number: 512 conversions of 12 MiB with no check between
/// them, seconds past the dispatch deadline. A string for a numeric specifier
/// is an error of the script (ADR 0023 item 26).
#[test]
fn format_refuses_a_string_for_a_numeric_specifier() {
    let mut run = armed_run(
        "local digits = string.rep('1', 12 * 1024 * 1024)\n\
         local specifiers = string.rep('%d', 512)\n\
         local arguments = table.create(512, digits)",
        "local ok, message = pcall(string.format, specifiers, table.unpack(arguments))\n        \
         api.log(tostring(ok) .. ' ' .. tostring(message))\n        \
         for _, specifier in { '%d', '%i', '%u', '%c', '%x', '%X', '%o', '%e', '%E', '%f', '%g', '%G', '%5.2f' } do\n            \
         local refused, text = pcall(string.format, specifier, '7')\n            \
         assert(not refused and string.find(text, 'string is not allowed for a numeric argument', 1, true), specifier)\n        \
         end\n        \
         api.log(string.format('%d %5.1f %s %q %x', 7, 1.5, '8', '9', 255))",
    );
    let outcome = tick(&mut *run, &snapshot(2));
    let logs = run.drain_logs();
    assert_eq!(outcome, LentOutcome::Accepted, "{logs:?}");
    assert_eq!(logs.len(), 3, "{logs:?}");
    assert!(
        logs[0].starts_with("false ")
            && logs[0].contains("string.format: string is not allowed for a numeric argument"),
        "{logs:?}"
    );
    assert_eq!(logs[1], "7   1.5 8 \"9\" ff");
    assert_eq!(logs[2], "after");
}

/// A binding that takes every argument, and the format validator, get no more
/// values than the argument cap of a library call. The VM library holds one
/// reference for each value that it converts.
#[test]
fn bindings_that_take_every_argument_refuse_counts_above_the_library_cap() {
    let mut run = armed_run(
        "local values = table.create(8001, 'x')",
        "for name, call in { log = api.log, print = print } do\n            \
         local ok, message = pcall(call, table.unpack(values))\n            \
         api.log(name .. ' ' .. tostring(ok) .. ' ' .. tostring(message))\n        \
         end\n        \
         local ok, message = pcall(string.format, '%s', table.unpack(values))\n        \
         api.log('format ' .. tostring(ok) .. ' ' .. tostring(message))\n        \
         api.log(select('#', table.unpack(values, 1, 8000)))",
    );
    let outcome = tick(&mut *run, &snapshot(2));
    let mut logs = run.drain_logs();
    assert_eq!(outcome, LentOutcome::Accepted, "{logs:?}");
    assert_eq!(logs.len(), 5, "{logs:?}");
    logs[..2].sort();
    for (line, name) in logs.iter().zip(["log", "print", "format"]) {
        assert!(
            line.starts_with(&format!("{name} false ")) && line.contains("N_v (8000)"),
            "{line}"
        );
    }
    assert_eq!(&logs[3..], ["8000", "after"]);
}
