//! What a client changes in its history between two requests of one conversation.

use liftgate_request_context as context;

use super::{is_developer_instructions_wrapper, strip_unstable_harness_noise};
use crate::canonical::{CanonicalMessage, CanonicalPart, CanonicalRole};

/// How to read the history of one client. Only WrongStack, known by its system prompt, changes
/// what it already sent. In any other history, text that looks like its blocks is the person's own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResentHistory {
    wrongstack: bool,
}

impl ResentHistory {
    /// `messages` starts where the conversation starts, with the instructions if it has any.
    #[must_use]
    pub fn of(messages: &[CanonicalMessage]) -> Self {
        let instructions = messages
            .first()
            .filter(|first| first.role == CanonicalRole::User)
            .into_iter()
            .flat_map(|first| &first.parts)
            .find_map(|part| match part {
                CanonicalPart::Text(text)
                    if is_developer_instructions_wrapper(text)
                        && context::explains_live_context(text) =>
                {
                    Some(text.as_str())
                }
                _ => None,
            });
        Self::of_instructions(instructions)
    }

    #[must_use]
    pub fn of_instructions(system: Option<&str>) -> Self {
        Self {
            wrongstack: system.is_some_and(context::explains_live_context),
        }
    }

    /// The parts that come back with the next request, and the live state sent with this one only.
    #[must_use]
    pub fn split_live_context(
        self,
        message: &CanonicalMessage,
    ) -> (&[CanonicalPart], &[CanonicalPart]) {
        let start = (self.wrongstack && message.role == CanonicalRole::User)
            .then(|| {
                context::live_context_start(message.parts.iter().map(|part| match part {
                    CanonicalPart::Text(text) => Some(text.as_str()),
                    _ => None,
                }))
            })
            .flatten();
        message.parts.split_at(start.unwrap_or(message.parts.len()))
    }

    /// The message's own parts, without live state.
    #[must_use]
    pub fn lasting_parts(self, message: &CanonicalMessage) -> &[CanonicalPart] {
        self.split_live_context(message).0
    }

    /// Whether `message` holds nothing but live state. It may come back or not.
    #[must_use]
    pub fn is_live_only(self, message: &CanonicalMessage) -> bool {
        let (lasting, live) = self.split_live_context(message);
        lasting.is_empty() && !live.is_empty()
    }

    /// A text part as the client resends it, without what [`strip_unstable_harness_noise`]
    /// removes. Two texts with the same stable text name the same point of a conversation.
    #[must_use]
    pub fn stable_text(self, role: CanonicalRole, text: &str) -> String {
        if self.wrongstack && role == CanonicalRole::Assistant {
            strip_unstable_harness_noise(&context::without_next_steps(text))
        } else {
            strip_unstable_harness_noise(text)
        }
    }

    /// What an answer says, to know it again. The gateway cuts the line breaks between the texts of
    /// an answer, and a client can join them.
    #[must_use]
    pub fn stable_answer<'a>(self, parts: impl IntoIterator<Item = &'a CanonicalPart>) -> String {
        let mut said = String::new();
        for part in parts {
            if let CanonicalPart::Text(text) = part {
                let text = self.stable_text(CanonicalRole::Assistant, text);
                said.extend(text.split(['\r', '\n']));
            }
        }
        said.trim().to_owned()
    }

    /// Whether `message` holds nothing but a question on the side, which the client leaves out of
    /// the next request together with its answer.
    #[must_use]
    pub fn is_side_question(self, message: &CanonicalMessage) -> bool {
        self.wrongstack
            && message.role == CanonicalRole::User
            && matches!(self.lasting_parts(message), [CanonicalPart::Text(text)]
                if context::asks_for_next_steps(text))
    }

    /// The conversation that goes on after `messages`, when the last one is a side question.
    #[must_use]
    pub fn before_side_question(
        self,
        messages: &[CanonicalMessage],
    ) -> Option<&[CanonicalMessage]> {
        let (question, conversation) = messages.split_last()?;
        (self.is_side_question(question) && conversation.last()?.role == CanonicalRole::Assistant)
            .then_some(conversation)
    }
}
