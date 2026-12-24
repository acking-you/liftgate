use liftgate_types::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole};
use liftgate_types::session_key::ResentHistory;

use crate::pool::ConversationHashes;

fn message(role: CanonicalRole, parts: &[&str]) -> CanonicalMessage {
    let parts = parts.iter().map(|&t| CanonicalPart::Text(t.to_owned()));
    CanonicalMessage {
        role,
        parts: parts.collect(),
    }
}

#[test]
fn a_session_is_kept_by_what_wrongstack_sends_again() {
    use CanonicalRole::{Assistant, User};
    let ask = message(User, &["Fix it"]);
    let done = message(Assistant, &["Done."]);
    let state = message(User, &["[live_context]", "[plan]\na"]);
    let aside = message(User, &["[nextsteps_required]\nReply with one of:"]);
    let steps = message(Assistant, &["<nextsteps>1</nextsteps>"]);
    let more = message(Assistant, &["More."]);

    let rule = "After [live_context], the blocks contain live session state.";
    let repeat = "Only the latest [live_context] snapshot describes current live state;";
    let sends_once = ResentHistory::of_instructions(Some(rule));
    let repeats = ResentHistory::of_instructions(Some(&format!("{rule}\n\n{repeat}")));
    for (history, sent, comes_back) in [
        (sends_once, vec![&ask, &done], vec![&ask, &done]),
        (sends_once, vec![&ask, &done, &aside], vec![&ask, &done]),
        (
            sends_once,
            vec![&ask, &done, &aside, &steps],
            vec![&ask, &done],
        ),
        (
            sends_once,
            vec![&ask, &done, &state, &more],
            vec![&ask, &done, &more],
        ),
        (
            sends_once,
            vec![&ask, &done, &state, &more, &aside, &steps],
            vec![&ask, &done, &more],
        ),
        (
            repeats,
            vec![&ask, &state, &done],
            vec![&ask, &state, &done],
        ),
        (
            repeats,
            vec![&ask, &state, &done, &aside, &steps],
            vec![&ask, &state, &done],
        ),
    ] {
        let hashes = |history, messages: &[&CanonicalMessage]| {
            let messages: Vec<_> = messages.iter().copied().cloned().collect();
            ConversationHashes::new(history, &messages)
        };
        let next = hashes(history, &comes_back);
        let (len, hash) = hashes(history, &sent).resent();
        assert_eq!((len, Some(hash)), (comes_back.len(), next.prefix(len)));

        let other = hashes(ResentHistory::default(), &sent);
        assert_eq!(other.resent(), (sent.len(), other.whole()));
    }
}
