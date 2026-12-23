use serde::{Deserialize, Serialize};

use super::{Recovery, XmlIssue};

/// Why an actual tool-bearing turn used XML, independent of the configured switch.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FallbackReason {
    McpDisabled,
    ListenerUnavailable,
    DesktopPluginUnsupported,
    DesktopPluginFailed,
    SessionWithoutPlugin,
    /// The provider is a chat, which takes tools no other way.
    ChatOnly,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XmlEvent {
    Started,
    Parsed {
        calls: usize,
        duplicates: usize,
        recovered: usize,
    },
    Rejected {
        issue: XmlIssue,
        recovery: Recovery,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct XmlCounters {
    pub turns: u64,
    /// Unique valid calls parsed, including calls withheld by batch preflight.
    pub calls: u64,
    pub duplicates: u64,
    pub truncations: u64,
    pub recovered_envelopes: u64,
    pub dropped_tails: u64,
    pub corrections: u64,
    pub aborts: u64,
}

impl XmlCounters {
    pub fn record(&mut self, event: XmlEvent) {
        match event {
            XmlEvent::Started => self.turns += 1,
            XmlEvent::Parsed {
                calls,
                duplicates,
                recovered,
            } => {
                self.calls += calls as u64;
                self.duplicates += duplicates as u64;
                self.truncations += recovered as u64;
                self.recovered_envelopes += recovered as u64;
            }
            XmlEvent::Rejected { issue, recovery } => {
                self.truncations += u64::from(issue == XmlIssue::Truncated);
                match recovery {
                    Recovery::KeepDelivered => self.dropped_tails += 1,
                    Recovery::RequestCorrection => self.corrections += 1,
                    Recovery::Abort => self.aborts += 1,
                }
            }
        }
    }
}
