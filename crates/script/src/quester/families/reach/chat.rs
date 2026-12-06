use super::CANT_REACH;
use crate::native::ActionContext;

pub fn last_chat_seq(cx: &ActionContext<'_>) -> i32 {
    let snapshot = cx.snapshot();
    let Some(lines) = snapshot.chat_lines(0) else {
        return 0;
    };
    lines
        .value
        .iter()
        .map(|line| line.sequence)
        .max()
        .unwrap_or(0)
}

pub(in crate::quester) fn saw_cant_reach(cx: &ActionContext<'_>, since: i32) -> bool {
    saw_game_message(cx, since, CANT_REACH)
}

pub(crate) fn saw_game_message(cx: &ActionContext<'_>, since: i32, message: &str) -> bool {
    let snapshot = cx.snapshot();
    let Some(lines) = snapshot.chat_lines(since) else {
        return false;
    };
    let seen = lines.value.iter().any(|line| {
        line.username.is_none() && line.type_ == 0 && starts_with_ignore_case(&line.text, message)
    });
    seen
}

fn starts_with_ignore_case(text: &str, message: &str) -> bool {
    text.get(..message.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(message))
}
