use super::Invalid;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

pub const DIFFICULTY: &str = include_str!("../../../bench/data/difficulty.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Scale {
    points_per_level: u8,
    tiers: [Band; 10],
}
#[derive(Deserialize)]
struct Band {
    id: String,
    zh: String,
    max: u8,
}
static SCALE: LazyLock<Scale> = LazyLock::new(|| {
    serde_json::from_str(DIFFICULTY).expect("bundled difficulty scale has ten tiers")
});

/// Stable task metadata. Trial outcomes never change the difficulty of an existing task.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(try_from = "[u8; 4]")]
pub struct Difficulty {
    score: u8,
    #[serde(skip_deserializing)]
    pub tier: &'static str,
    #[serde(skip)]
    pub tier_zh: &'static str,
    factors: [u8; 4],
}

impl TryFrom<[u8; 4]> for Difficulty {
    type Error = Invalid;
    fn try_from(factors: [u8; 4]) -> Result<Self, Invalid> {
        if factors.iter().any(|&level| level > 5) || factors == [0; 4] {
            return Err(Invalid(
                "Expected four difficulty levels from 0 to 5 with a positive sum",
            ));
        }
        let score = factors.iter().sum::<u8>() * SCALE.points_per_level;
        let band = SCALE
            .tiers
            .iter()
            .find(|band| score <= band.max)
            .ok_or(Invalid("Difficulty exceeds the scale"))?;
        Ok(Self {
            score,
            tier: &band.id,
            tier_zh: &band.zh,
            factors,
        })
    }
}

pub fn tier(name: &str) -> Option<&'static str> {
    SCALE
        .tiers
        .iter()
        .find(|b| b.id.eq_ignore_ascii_case(name) || b.zh == name)
        .map(|b| b.id.as_str())
}
