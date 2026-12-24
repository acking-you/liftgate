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

    let wrongstack = ResentHistory::of_instructions(Some(
        "After [live_context], the blocks contain live session state.",
    ));
    for (sent, comes_back) in [
        (vec![&ask, &done], vec![&ask, &done]),
        (vec![&ask, &done, &aside], vec![&ask, &done]),
        (vec![&ask, &done, &aside, &steps], vec![&ask, &done]),
        (vec![&ask, &done, &state, &more], vec![&ask, &done, &more]),
    ] {
        let hashes = |history, messages: &[&CanonicalMessage]| {
            let messages: Vec<_> = messages.iter().copied().cloned().collect();
            ConversationHashes::new(history, &messages)
        };
        let next = hashes(wrongstack, &comes_back);
        let (len, hash) = hashes(wrongstack, &sent).resent();
        assert_eq!((len, Some(hash)), (comes_back.len(), next.prefix(len)));

        let other = hashes(ResentHistory::default(), &sent);
        assert_eq!(other.resent(), (sent.len(), other.whole()));
    }
}
