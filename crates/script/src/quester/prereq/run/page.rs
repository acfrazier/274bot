//! Chat-modal page reads shared by the prerequisite owners.
use crate::native::ActionContext;
use crate::quester::families::dialogue::PageAcknowledgement;
use api::snapshot::{chat_page_matches, ChatModalView, Observed};

pub(super) fn page(cx: &ActionContext<'_>) -> PageAcknowledgement {
    cx.snapshot()
        .chat_modal()
        .map_or_else(PageAcknowledgement::default, page_capture)
}

fn page_capture(chat: Observed<ChatModalView<'_>>) -> PageAcknowledgement {
    PageAcknowledgement::capture(
        chat.value.root,
        chat.value.continue_component_id >= 0,
        api::snapshot::chat_page_fingerprint(
            chat.value.texts,
            chat.value
                .options
                .iter()
                .map(|option| (option.component_id, option.text.as_str())),
        ),
    )
}
pub(super) fn chat_open(cx: &ActionContext<'_>) -> bool {
    cx.snapshot()
        .chat_modal()
        .is_some_and(|chat| chat.value.root != -1 || chat.value.continue_component_id >= 0)
}
pub(super) fn contains(cx: &ActionContext<'_>, text: &str) -> bool {
    cx.snapshot()
        .chat_modal()
        .is_some_and(|chat| chat_page_matches(chat.value.texts, text))
}
