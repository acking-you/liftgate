use std::{collections::BTreeMap, fmt};

use liftgate_types::{
    config::{GatewayEndpoint, is_endpoint_local_keyword},
    error::ValidationError,
};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess, Visitor},
};
use thiserror::Error;

const MAX_PROFILES: usize = 64;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub endpoint: GatewayEndpoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

impl fmt::Debug for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Profile")
            .field("endpoint", &self.endpoint)
            .field("authenticated", &self.credential.is_some())
            .finish()
    }
}

/// A credential belongs to one exact scheme/host/port. Aliases never move it to another origin.
#[derive(Clone, Default, Debug, Serialize)]
#[serde(transparent)]
pub struct Profiles(BTreeMap<String, Profile>);

// Do not deserialize into a BTreeMap first. That would silently overwrite
// duplicate credentials and allocate all entries before checking the limit.
impl<'de> Deserialize<'de> for Profiles {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SavedProfiles;

        impl<'de> Visitor<'de> for SavedProfiles {
            type Value = Profiles;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of saved Liftgate gateways")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Profiles, M::Error> {
                let mut profiles = Profiles::default();
                while let Some(name) = map.next_key::<String>()? {
                    if profiles.0.len() >= MAX_PROFILES {
                        return Err(de::Error::custom(ProfileError::Full));
                    }
                    let profile = map.next_value::<Profile>()?;
                    if name != profile.endpoint.base_url() && !valid_alias(&name) {
                        return Err(de::Error::custom(ProfileError::Name));
                    }
                    if profiles.named(&name).is_some()
                        || profiles.by_endpoint(&profile.endpoint).is_some()
                    {
                        return Err(de::Error::custom("duplicate remote name or endpoint"));
                    }
                    profiles.0.insert(name, profile);
                }
                Ok(profiles)
            }
        }

        deserializer.deserialize_map(SavedProfiles)
    }
}

#[derive(Debug, Error)]
pub enum ProfileError {
    #[error("use a short, unique remote name made of letters, digits, underscores and hyphens")]
    Name,
    #[error("remote name already belongs to a different gateway. Choose another name")]
    Conflict,
    #[error("unknown remote. Run `lg remote list` to see saved gateways")]
    Unknown,
    #[error("at most {MAX_PROFILES} saved remotes are supported")]
    Full,
    #[error(transparent)]
    Endpoint(#[from] ValidationError),
}

/// A bare remote IP or domain is the HTTPS dashboard. Preserve loopback, local
/// ports and explicit legacy HTTP destinations, including pb-mapper endpoints.
pub fn parse_endpoint(value: &str) -> Result<GatewayEndpoint, ProfileError> {
    let raw = value.trim();
    if raw.contains("://") || raw.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(GatewayEndpoint::try_new(raw)?);
    }
    let parsed = GatewayEndpoint::try_new(raw)?;
    let explicit_port = if raw.starts_with('[') {
        raw.contains("]:")
    } else {
        raw.contains(':')
    };
    let local = parsed.host().eq_ignore_ascii_case("localhost")
        || parsed
            .socket_addr()
            .is_some_and(|addr| addr.ip().is_loopback());
    if parsed.port() == 443 || (!local && !explicit_port) {
        Ok(GatewayEndpoint::try_new(format!("https://{raw}"))?)
    } else {
        Ok(parsed)
    }
}

fn valid_alias(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && !name.bytes().all(|b| b.is_ascii_digit())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && !is_endpoint_local_keyword(name)
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "add"
                | "use"
                | "list"
                | "ls"
                | "remove"
                | "rm"
                | "show"
                | "status"
                | "st"
                | "localhost"
        )
}

impl Profiles {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn entries(&self) -> impl Iterator<Item = (&str, &Profile)> {
        self.0
            .iter()
            .map(|(name, profile)| (name.as_str(), profile))
    }

    pub fn by_endpoint(&self, endpoint: &GatewayEndpoint) -> Option<(&str, &Profile)> {
        self.entries()
            .find(|(_, profile)| &profile.endpoint == endpoint)
    }

    pub fn named(&self, name: &str) -> Option<&Profile> {
        self.0.get(name)
    }

    /// Accept exactly the same origin spellings when switching or removing
    /// an automatically named profile as when pairing it.
    pub fn saved(&self, raw: &str) -> Result<(&str, &Profile), ProfileError> {
        if let Some((name, profile)) = self.0.get_key_value(raw) {
            return Ok((name, profile));
        }
        let endpoint = parse_endpoint(raw)?;
        self.by_endpoint(&endpoint).ok_or(ProfileError::Unknown)
    }

    pub fn resolve(&self, raw: &str) -> Result<Profile, ProfileError> {
        if let Some(saved) = self.named(raw) {
            return Ok(saved.clone());
        }
        let endpoint = parse_endpoint(raw)?;
        let credential = self
            .by_endpoint(&endpoint)
            .and_then(|(_, saved)| saved.credential.clone());
        Ok(Profile {
            endpoint,
            credential,
        })
    }

    /// Validate before prompting or pairing. Saving an existing endpoint under
    /// an explicit alias renames the record, never duplicates its credential.
    pub fn name_for(
        &self,
        alias: Option<&str>,
        endpoint: &GatewayEndpoint,
    ) -> Result<String, ProfileError> {
        let old = self.by_endpoint(endpoint);
        if old.is_none() && self.0.len() >= MAX_PROFILES {
            return Err(ProfileError::Full);
        }
        let name = if let Some(alias) = alias {
            if !valid_alias(alias) {
                return Err(ProfileError::Name);
            }
            alias
        } else if let Some((name, _)) = old {
            name
        } else {
            endpoint.base_url()
        };
        if self
            .named(name)
            .is_some_and(|saved| saved.endpoint != *endpoint)
        {
            return Err(ProfileError::Conflict);
        }
        Ok(name.to_owned())
    }

    pub fn save(&mut self, alias: Option<&str>, profile: Profile) -> Result<(), ProfileError> {
        let name = self.name_for(alias, &profile.endpoint)?;
        self.0.retain(|_, p| p.endpoint != profile.endpoint);
        self.0.insert(name, profile);
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> Result<Profile, ProfileError> {
        let key = self.saved(name)?.0.to_owned();
        self.0.remove(&key).ok_or(ProfileError::Unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_credentials_follow_the_exact_origin_across_alias_changes()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut profiles = Profiles::default();
        let saved = Profile {
            endpoint: parse_endpoint("192.0.2.7")?,
            credential: Some("fixture".to_owned()),
        };
        profiles.save(None, saved.clone())?;
        let mut profiles: Profiles = serde_json::from_slice(&serde_json::to_vec(&profiles)?)?;
        profiles.save(Some("sg"), saved.clone())?;
        let encoded = serde_json::to_string(&saved)?;
        for key in ["use", "8787", "https://192.0.2.8"] {
            assert!(
                serde_json::from_str::<Profiles>(&format!(r#"{{"{key}":{encoded}}}"#)).is_err()
            );
        }
        for duplicate in ["sg", "other"] {
            let invalid = format!(r#"{{"sg":{encoded},"{duplicate}":{encoded}}}"#);
            assert!(serde_json::from_str::<Profiles>(&invalid).is_err());
        }
        let mut limit = serde_json::Map::new();
        for n in 0..=MAX_PROFILES {
            limit.insert(
                format!("g{n}"),
                serde_json::json!({"endpoint":format!("https://r{n}.example.org")}),
            );
        }
        assert!(serde_json::from_value::<Profiles>(limit.into()).is_err());
        for raw in [
            "sg",
            "192.0.2.7",
            "192.0.2.7:443",
            "192.0.2.7:443/v1",
            "https://192.0.2.7:443/v1",
        ] {
            let found = profiles.resolve(raw)?;
            assert_eq!(found.endpoint.base_url(), "https://192.0.2.7");
            assert_eq!(found.credential, saved.credential);
        }
        for raw in [
            "http://192.0.2.7:443",
            "192.0.2.7:8787",
            "https://192.0.2.7:8443",
            "192.0.2.8",
            "8787",
        ] {
            assert!(profiles.resolve(raw)?.credential.is_none());
        }
        let other = profiles.resolve("8787")?;
        assert_eq!(other.endpoint.base_url(), "http://127.0.0.1:8787");
        assert!(matches!(
            profiles.save(Some("sg"), other),
            Err(ProfileError::Conflict)
        ));
        assert!(!format!("{profiles:?}").contains("fixture"));
        profiles.save(Some("aws"), saved)?;
        assert!(profiles.named("sg").is_none());
        assert_eq!(profiles.saved("192.0.2.7")?.0, "aws");
        profiles.remove("192.0.2.7")?;
        assert!(profiles.resolve("192.0.2.7")?.credential.is_none());
        Ok(())
    }
}
