//! Engines known to this control plane, which are available, and what one more context costs on each.
use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Fetch,
    Moli,
    Lightpanda,
    Chromium,
    Firefox,
    /// The system web view of the app this control plane runs inside. It is there only in a hosted registry.
    Webkit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Fetch,
    Light,
    Full,
}

pub const ALL: [Engine; 6] = [
    Engine::Fetch,
    Engine::Moli,
    Engine::Lightpanda,
    Engine::Chromium,
    Engine::Firefox,
    Engine::Webkit,
];

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Engine::Fetch => "fetch",
            Engine::Moli => "moli",
            Engine::Lightpanda => "lightpanda",
            Engine::Chromium => "chromium",
            Engine::Firefox => "firefox",
            Engine::Webkit => "webkit",
        }
    }

    pub fn parse(s: &str) -> Option<Engine> {
        ALL.into_iter().find(|e| e.name() == s.to_ascii_lowercase())
    }

    /// Whether a session's host rules can hold on this engine: its exit proxy must know which session a
    /// connection belongs to. Firefox takes no proxy per session here, Lightpanda takes one but sends a page's
    /// WebSockets through the engine-wide one (1.0.7, measured by periscope-e2e `shield`), and the fetch tier has no
    /// browser network.
    pub fn enforces_host_rules(self) -> bool {
        matches!(self, Engine::Chromium | Engine::Moli)
    }

    pub fn tier(self) -> Tier {
        match self {
            Engine::Fetch => Tier::Fetch,
            Engine::Moli | Engine::Lightpanda => Tier::Light,
            Engine::Chromium | Engine::Firefox | Engine::Webkit => Tier::Full,
        }
    }

    pub fn protocol(self) -> &'static str {
        match self {
            Engine::Fetch => "none",
            Engine::Firefox => "bidi",
            Engine::Webkit => "native",
            _ => "cdp",
        }
    }

    /// Whether a person can see and drive pages here: needs layout and a screencast or screenshots.
    pub fn can_host_input(self) -> bool {
        !matches!(self, Engine::Fetch | Engine::Lightpanda)
    }

    fn env_suffix(self) -> String {
        self.name().to_ascii_uppercase()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Driver {
    Agent,
    Human,
}

/// A shared secret that never prints.
#[derive(Clone, PartialEq)]
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub engine: Engine,
    pub base_url: Option<String>,
    pub stats_url: Option<String>,
    /// `PERISCOPE_ENGINE_TOKEN`: sent as `Authorization: Bearer` to the engine's debugging port and /stats.
    pub token: Option<Secret>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    pub name: &'static str,
    pub tier: Tier,
    pub protocol: &'static str,
    /// An address is set for it. Says nothing about whether it answers.
    pub configured: bool,
    /// A session can be opened on it now: configured, and the last probe reached it.
    pub available: bool,
    /// Why a configured engine is not available, in the words `session_open` would use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub footprint_mb: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct Registry {
    engines: Vec<EngineConfig>,
    /// The one engine the surrounding app provides itself; then no other engine is there.
    hosted: Option<Engine>,
}

fn default_stats(base: &str) -> Option<String> {
    let mut u = Url::parse(base).ok()?;
    u.set_port(Some(9223)).ok()?;
    u.set_path("");
    Some(u.to_string().trim_end_matches('/').to_string())
}

impl Registry {
    pub fn from_env() -> Self {
        let vars: HashMap<String, String> = std::env::vars().collect();
        Self::from_vars(&vars)
    }

    pub fn from_vars(vars: &HashMap<String, String>) -> Self {
        let get = |k: String| {
            vars.get(&k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let engines = ALL
            .into_iter()
            .map(|e| {
                // Neither has an address: fetch is built in, and a web view comes with a hosted registry.
                if matches!(e, Engine::Fetch | Engine::Webkit) {
                    return EngineConfig {
                        engine: e,
                        base_url: None,
                        stats_url: None,
                        token: None,
                    };
                }
                let base_url = get(format!("PERISCOPE_ENGINE_{}", e.env_suffix()));
                let stats_url = get(format!("PERISCOPE_ENGINE_STATS_{}", e.env_suffix()))
                    .or_else(|| base_url.as_deref().and_then(default_stats));
                EngineConfig {
                    engine: e,
                    base_url,
                    stats_url,
                    token: get("PERISCOPE_ENGINE_TOKEN".into()).map(Secret),
                }
            })
            .collect();
        Registry { engines, hosted: None }
    }

    /// A registry for an app that shows the pages itself: `engine` is the only one, and no address is involved.
    pub fn hosted(engine: Engine) -> Self {
        Registry {
            hosted: Some(engine),
            ..Self::from_vars(&HashMap::new())
        }
    }

    /// Host names of every configured engine and stats URL; page traffic must never reach them.
    pub fn service_hosts(&self) -> Vec<String> {
        self.engines
            .iter()
            .flat_map(|c| [c.base_url.as_deref(), c.stats_url.as_deref()])
            .flatten()
            .filter_map(|u| {
                Url::parse(u)
                    .ok()
                    .and_then(|u| u.host_str().map(String::from))
            })
            .collect()
    }

    pub fn config(&self, e: Engine) -> Option<&EngineConfig> {
        self.engines.iter().find(|c| c.engine == e)
    }

    /// Fetch is always there; the rest need a configured URL. Configured is not reachable: `Manager::engines` probes.
    pub fn configured(&self, e: Engine) -> bool {
        match self.hosted {
            Some(h) => e == h,
            None => e == Engine::Fetch || self.config(e).is_some_and(|c| c.base_url.is_some()),
        }
    }

    /// `unreachable` holds, per configured engine that a probe could not reach, the reason.
    pub fn infos(
        &self,
        costs: &CostBook,
        unreachable: &HashMap<Engine, String>,
    ) -> Vec<EngineInfo> {
        ALL.into_iter()
            // A server has no web view to offer, so it does not list one.
            .filter(|e| *e != Engine::Webkit || self.hosted == Some(Engine::Webkit))
            .map(|e| {
                let configured = self.configured(e);
                let reason = if configured {
                    unreachable.get(&e).cloned()
                } else {
                    None
                };
                EngineInfo {
                    name: e.name(),
                    tier: e.tier(),
                    protocol: e.protocol(),
                    configured,
                    available: configured && reason.is_none(),
                    reason,
                    footprint_mb: costs.get(e).map(|b| b / (1024 * 1024)),
                }
            })
            .collect()
    }

    /// Engines to try for `auto`, first available wins. Agents start light and read-only fallbacks to fetch; people need a full view.
    pub fn auto_order(&self, driver: Driver) -> Vec<Engine> {
        let order: &[Engine] = match driver {
            Driver::Agent => &[
                Engine::Moli,
                Engine::Lightpanda,
                Engine::Chromium,
                Engine::Firefox,
                Engine::Webkit,
                Engine::Fetch,
            ],
            Driver::Human => &[Engine::Chromium, Engine::Moli, Engine::Firefox, Engine::Webkit],
        };
        order
            .iter()
            .copied()
            .filter(|e| self.configured(*e))
            .collect()
    }

    /// Available full-tier engines in escalation preference.
    pub fn full_engines(&self) -> Vec<Engine> {
        [Engine::Chromium, Engine::Firefox]
            .into_iter()
            .filter(|e| self.configured(*e))
            .collect()
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq)]
struct Mean {
    mean: f64,
    n: u64,
}

/// Running mean of what one context cost on each engine, kept across restarts.
#[derive(Debug, Default)]
pub struct CostBook {
    costs: HashMap<String, Mean>,
    path: Option<PathBuf>,
}

impl CostBook {
    pub fn in_memory() -> Self {
        Self::default()
    }

    pub fn load(data_dir: &std::path::Path) -> Self {
        let path = data_dir.join("engine-costs.json");
        let costs = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        CostBook {
            costs,
            path: Some(path),
        }
    }

    pub fn get(&self, e: Engine) -> Option<u64> {
        self.costs
            .get(e.name())
            .filter(|m| m.n > 0)
            .map(|m| m.mean.round() as u64)
    }

    /// RSS growth across creating a context; a shrink or no change is noise and is not recorded.
    pub fn measure(before: Option<u64>, after: Option<u64>) -> Option<u64> {
        match (before, after) {
            (Some(b), Some(a)) if a > b => Some(a - b),
            _ => None,
        }
    }

    pub fn record(&mut self, e: Engine, bytes: u64) {
        let m = self.costs.entry(e.name().to_string()).or_default();
        m.n += 1;
        m.mean += (bytes as f64 - m.mean) / m.n as f64;
        if let Some(p) = &self.path {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(b) = serde_json::to_vec(&self.costs) {
                let tmp = p.with_extension("tmp");
                if std::fs::write(&tmp, b).is_ok() {
                    let _ = std::fs::rename(&tmp, p);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn availability_from_env() {
        let r = Registry::from_vars(&vars(&[
            ("PERISCOPE_ENGINE_CHROMIUM", "http://chromium:9222"),
            ("PERISCOPE_ENGINE_MOLI", ""),
        ]));
        assert!(r.configured(Engine::Fetch));
        assert!(r.configured(Engine::Chromium));
        assert!(!r.configured(Engine::Moli));
        assert!(!r.configured(Engine::Firefox));
        assert_eq!(
            r.config(Engine::Chromium).unwrap().stats_url.as_deref(),
            Some("http://chromium:9223")
        );
    }

    #[test]
    fn token_comes_from_env_and_stays_out_of_debug() {
        let r = Registry::from_vars(&vars(&[
            ("PERISCOPE_ENGINE_CHROMIUM", "http://c:9222"),
            ("PERISCOPE_ENGINE_TOKEN", " s3cret "),
        ]));
        let c = r.config(Engine::Chromium).unwrap();
        assert_eq!(c.token.as_ref().map(Secret::expose), Some("s3cret"));
        assert!(!format!("{c:?}").contains("s3cret"));
        assert!(
            Registry::from_vars(&vars(&[]))
                .config(Engine::Chromium)
                .unwrap()
                .token
                .is_none()
        );
    }

    #[test]
    fn explicit_stats_url_wins() {
        let r = Registry::from_vars(&vars(&[
            ("PERISCOPE_ENGINE_FIREFOX", "http://f:9222"),
            ("PERISCOPE_ENGINE_STATS_FIREFOX", "http://stats:1"),
        ]));
        assert_eq!(
            r.config(Engine::Firefox).unwrap().stats_url.as_deref(),
            Some("http://stats:1")
        );
    }

    #[test]
    fn host_rules_hold_only_where_the_proxy_knows_the_session() {
        let holds: Vec<Engine> = ALL.into_iter().filter(|e| e.enforces_host_rules()).collect();
        assert_eq!(holds.len(), 2, "{holds:?}");
        assert!(holds.contains(&Engine::Chromium) && holds.contains(&Engine::Moli));
    }

    #[test]
    fn auto_order_per_driver() {
        let all = Registry::from_vars(&vars(&[
            ("PERISCOPE_ENGINE_CHROMIUM", "http://c:9222"),
            ("PERISCOPE_ENGINE_FIREFOX", "http://f:9222"),
            ("PERISCOPE_ENGINE_MOLI", "http://m:9222"),
            ("PERISCOPE_ENGINE_LIGHTPANDA", "http://l:9222"),
        ]));
        assert_eq!(
            all.auto_order(Driver::Agent),
            vec![
                Engine::Moli,
                Engine::Lightpanda,
                Engine::Chromium,
                Engine::Firefox,
                Engine::Fetch
            ]
        );
        assert_eq!(
            all.auto_order(Driver::Human),
            vec![Engine::Chromium, Engine::Moli, Engine::Firefox]
        );
        let none = Registry::from_vars(&vars(&[]));
        assert_eq!(none.auto_order(Driver::Agent), vec![Engine::Fetch]);
        assert!(none.auto_order(Driver::Human).is_empty());
        assert!(none.full_engines().is_empty());
    }

    #[test]
    fn a_hosted_registry_has_the_apps_web_view_and_nothing_else() {
        let app = Registry::hosted(Engine::Webkit);
        assert_eq!(app.auto_order(Driver::Agent), vec![Engine::Webkit]);
        assert_eq!(app.auto_order(Driver::Human), vec![Engine::Webkit]);
        assert!(!app.configured(Engine::Fetch));
        let listed = |r: &Registry| {
            r.infos(&CostBook::in_memory(), &HashMap::new()).iter().map(|e| e.name).collect::<Vec<_>>()
        };
        assert!(listed(&app).contains(&"webkit"));
        let server = Registry::from_vars(&vars(&[("PERISCOPE_ENGINE_WEBKIT", "http://w:1")]));
        assert!(!server.configured(Engine::Webkit) && !listed(&server).contains(&"webkit"));
    }

    #[test]
    fn infos_shape() {
        let r = Registry::from_vars(&vars(&[("PERISCOPE_ENGINE_LIGHTPANDA", "http://l:9222")]));
        let mut costs = CostBook::in_memory();
        costs.record(Engine::Lightpanda, 50 * 1024 * 1024);
        let v = serde_json::to_value(r.infos(&costs, &HashMap::new())).unwrap();
        let lp = v
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "lightpanda")
            .unwrap();
        assert_eq!(lp["tier"], "light");
        assert_eq!(lp["footprintMb"], 50);
        assert_eq!(lp["available"], true);
        assert!(lp.get("reason").is_none());
        // Configured but not answering (issue 24): never "available".
        let down = HashMap::from([
            (
                Engine::Lightpanda,
                "lightpanda is unreachable: connect: /json/version answered 403".to_string(),
            ),
            (Engine::Moli, "x".to_string()),
        ]);
        let v = serde_json::to_value(r.infos(&costs, &down)).unwrap();
        let lp = v
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "lightpanda")
            .unwrap();
        assert_eq!(
            (lp["configured"].clone(), lp["available"].clone()),
            (true.into(), false.into())
        );
        assert_eq!(
            lp["reason"],
            "lightpanda is unreachable: connect: /json/version answered 403"
        );
        let moli = v
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "moli")
            .unwrap();
        assert_eq!(
            (moli["configured"].clone(), moli["available"].clone()),
            (false.into(), false.into())
        );
        assert!(moli.get("reason").is_none());
        let f = v
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "fetch")
            .unwrap();
        assert_eq!(f["protocol"], "none");
        assert!(f["footprintMb"].is_null());
    }

    #[test]
    fn cost_mean_persists() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = CostBook::load(dir.path());
        assert_eq!(c.get(Engine::Moli), None);
        c.record(Engine::Moli, 100);
        c.record(Engine::Moli, 300);
        assert_eq!(c.get(Engine::Moli), Some(200));
        assert_eq!(CostBook::load(dir.path()).get(Engine::Moli), Some(200));
    }

    #[test]
    fn measure_ignores_noise() {
        assert_eq!(CostBook::measure(Some(10), Some(25)), Some(15));
        assert_eq!(CostBook::measure(Some(10), Some(5)), None);
        assert_eq!(CostBook::measure(None, Some(5)), None);
    }

    #[test]
    fn input_hosting() {
        assert!(!Engine::Fetch.can_host_input());
        assert!(!Engine::Lightpanda.can_host_input());
        assert!(Engine::Moli.can_host_input());
        assert!(Engine::Firefox.can_host_input());
    }
}
