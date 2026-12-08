//! Bearer tiers for /mcp. A tier with no configured token is refused, never open.
use crate::safety::Policy;
use crate::util::ct_eq;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// Yehor's own sessions: act and profiles.
    Owner,
    /// Reader agents: read sessions without a profile.
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("missing or invalid bearer token")]
    Unauthorized,
    #[error("{0}")]
    Forbidden(String),
}

#[derive(Debug, Clone, Default)]
pub struct Auth {
    owner: Option<String>,
    agent: Option<String>,
}

impl Auth {
    /// Empty strings count as unset.
    pub fn new(owner: Option<String>, agent: Option<String>) -> Self {
        Auth { owner: owner.filter(|s| !s.is_empty()), agent: agent.filter(|s| !s.is_empty()) }
    }

    pub fn from_env() -> Self {
        Self::new(std::env::var("PERISCOPE_OWNER_TOKEN").ok(), std::env::var("PERISCOPE_AGENT_TOKEN").ok())
    }

    /// `header` is the raw `Authorization` value.
    pub fn authenticate(&self, header: Option<&str>) -> Result<Tier, AuthError> {
        let token = header.and_then(|h| h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer "))).map(str::trim).unwrap_or("");
        if token.is_empty() {
            return Err(AuthError::Unauthorized);
        }
        // Both comparisons always run so timing does not reveal which tier exists.
        let owner = self.owner.as_ref().is_some_and(|t| ct_eq(t.as_bytes(), token.as_bytes()));
        let agent = self.agent.as_ref().is_some_and(|t| ct_eq(t.as_bytes(), token.as_bytes()));
        if owner {
            Ok(Tier::Owner)
        } else if agent {
            Ok(Tier::Agent)
        } else {
            Err(AuthError::Unauthorized)
        }
    }
}

impl Tier {
    pub fn may_open(self, policy: Policy, has_profile: bool) -> Result<(), AuthError> {
        match self {
            Tier::Owner => Ok(()),
            Tier::Agent if policy == Policy::Act => Err(AuthError::Forbidden("this token may only open read sessions".into())),
            Tier::Agent if has_profile => Err(AuthError::Forbidden("this token may not use profiles".into())),
            Tier::Agent => Ok(()),
        }
    }
}

/// Agent name for the audit trail from `X-Periscope-Agent`; control characters and long values are cut.
pub fn agent_name(header: Option<&str>) -> String {
    let n: String = header.unwrap_or("").chars().filter(|c| !c.is_control()).take(64).collect();
    if n.trim().is_empty() { "agent".into() } else { n.trim().to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth() -> Auth {
        Auth::new(Some("own".into()), Some("rdr".into()))
    }

    #[test]
    fn tiers() {
        assert_eq!(auth().authenticate(Some("Bearer own")), Ok(Tier::Owner));
        assert_eq!(auth().authenticate(Some("Bearer rdr")), Ok(Tier::Agent));
        assert_eq!(auth().authenticate(Some("Bearer nope")), Err(AuthError::Unauthorized));
        assert_eq!(auth().authenticate(None), Err(AuthError::Unauthorized));
        assert_eq!(auth().authenticate(Some("own")), Err(AuthError::Unauthorized));
        assert_eq!(auth().authenticate(Some("Bearer ")), Err(AuthError::Unauthorized));
    }

    #[test]
    fn unconfigured_fails_closed() {
        let a = Auth::new(None, Some(String::new()));
        assert_eq!(a.authenticate(Some("Bearer ")), Err(AuthError::Unauthorized));
        assert_eq!(a.authenticate(Some("Bearer anything")), Err(AuthError::Unauthorized));
        let only_agent = Auth::new(None, Some("rdr".into()));
        assert_eq!(only_agent.authenticate(Some("Bearer rdr")), Ok(Tier::Agent));
    }

    #[test]
    fn open_rules() {
        assert!(Tier::Owner.may_open(Policy::Act, true).is_ok());
        assert!(Tier::Agent.may_open(Policy::Read, false).is_ok());
        assert!(Tier::Agent.may_open(Policy::Act, false).is_err());
        assert!(Tier::Agent.may_open(Policy::Read, true).is_err());
    }

    #[test]
    fn names() {
        assert_eq!(agent_name(None), "agent");
        assert_eq!(agent_name(Some("claude\n")), "claude");
    }
}
