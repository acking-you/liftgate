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
    let hashes = |history, messages: &[&CanonicalMessage]| {
        let messages: Vec<_> = messages.iter().copied().cloned().collect();
        ConversationHashes::new(history, &messages)
    };
    let next = message(User, &["Go on"]);
    // What the session has read, and what comes back of it.
    for (read, back) in [
        (vec![&ask, &done], vec![&ask, &done]),
        (vec![&ask, &done, &aside], vec![&ask, &done]),
        (vec![&ask, &done, &aside, &steps], vec![&ask, &done]),
        // Sent once, or repeated where it was.
        (vec![&ask, &done, &state, &more], vec![&ask, &done, &more]),
        (
            vec![&ask, &done, &state, &more],
            vec![&ask, &done, &state, &more],
        ),
        // Before a side question, with and without its answer.
        (
            vec![&ask, &state, &done, &aside, &steps],
            vec![&ask, &state, &done],
        ),
        (vec![&ask, &state, &done, &aside, &steps], vec![&ask, &done]),
        (
            vec![&ask, &done, &state, &more, &aside],
            vec![&ask, &done, &more],
        ),
    ] {
        let (len, hash) = hashes(wrongstack, &read).resent();
        for new in [vec![&next], vec![&state], vec![&aside]] {
            let request = [back.as_slice(), &new].concat();
            assert_eq!(
                hashes(wrongstack, &request).after(len, hash),
                Some(back.len())
            );
        }

        let other = hashes(ResentHistory::default(), &read);
        assert_eq!(other.resent(), (read.len(), other.whole()));
    }
}
