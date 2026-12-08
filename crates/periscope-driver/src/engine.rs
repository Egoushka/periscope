use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Engine {
    Chromium,
    Firefox,
    Moli,
    Lightpanda,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Protocol {
    Cdp,
    Bidi,
}

impl Engine {
    /// Moli also speaks BiDi, but `periscope-driver` reaches it over CDP.
    pub fn protocol(self) -> Protocol {
        match self {
            Engine::Firefox => Protocol::Bidi,
            _ => Protocol::Cdp,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Engine::Chromium => "chromium",
            Engine::Firefox => "firefox",
            Engine::Moli => "moli",
            Engine::Lightpanda => "lightpanda",
        }
    }

    /// Whether `Page::screencast` can work at all (moli needs `--layout`; Firefox polls screenshots).
    pub fn supports_screencast(self) -> bool {
        !matches!(self, Engine::Lightpanda)
    }
}

impl FromStr for Engine {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "chromium" | "chrome" => Ok(Engine::Chromium),
            "firefox" => Ok(Engine::Firefox),
            "moli" => Ok(Engine::Moli),
            "lightpanda" => Ok(Engine::Lightpanda),
            other => Err(format!("unknown engine: {other}")),
        }
    }
}
