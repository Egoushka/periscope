//! Screens a page can be pictured on, and the throwaway page that is one of them. CDP emulation, Chromium only:
//! the other engines either ignore it or cannot set all four of viewport, pixel ratio, touch and user agent.

use serde_json::json;

use crate::browser::Context;
use crate::engine::Engine;
use crate::error::{Error, Result};
use crate::page::Page;
use crate::types::StorageState;

/// Width and height are CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Device {
    pub name: &'static str,
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    /// Lays the page out as a phone or tablet does: the `viewport` meta tag counts, scrollbars overlay.
    pub mobile: bool,
    pub touch: bool,
}

/// derive: portrait CSS sizes and pixel ratios of a current phone (390x844 @3) and tablet (820x1180 @2), and the
/// two most common desktop screens (1366x768, 1920x1080).
pub const DEVICES: [Device; 4] = [
    Device { name: "phone", width: 390, height: 844, scale: 3, mobile: true, touch: true },
    Device { name: "tablet", width: 820, height: 1180, scale: 2, mobile: true, touch: true },
    Device { name: "laptop", width: 1366, height: 768, scale: 1, mobile: false, touch: false },
    Device { name: "desktop", width: 1920, height: 1080, scale: 1, mobile: false, touch: false },
];

impl Device {
    pub fn by_name(name: &str) -> Option<Device> {
        DEVICES.into_iter().find(|d| d.name == name)
    }

    /// Chrome's reduced user-agent string for this kind of screen, at the engine's own major version.
    fn user_agent(&self, major: &str) -> String {
        let (system, mobile) = match self.name {
            "phone" => ("Linux; Android 10; K", " Mobile"),
            "tablet" => ("Linux; Android 10; K", ""),
            _ => ("X11; Linux x86_64", ""),
        };
        format!("Mozilla/5.0 ({system}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0{mobile} Safari/537.36")
    }
}

impl Context {
    /// A page that shows itself as `device`, in a new context holding copies of `state`'s cookies and
    /// localStorage and behind `proxy` when given. Nothing it loads or stores reaches this context. It is still
    /// `about:blank`: the caller adds its request filter, then loads. IndexedDB and sessionStorage are not copied.
    /// The caller closes the returned context.
    pub async fn device_page(&self, device: &Device, proxy: Option<&str>, state: &StorageState) -> Result<(Context, Page)> {
        if self.engine() != Engine::Chromium {
            return Err(Error::Unsupported(format!(
                "{} cannot show a page as another device; open the session on chromium",
                self.engine().name()
            )));
        }
        let ctx = self.sibling(proxy).await?;
        match set_up(&ctx, device, state).await {
            Ok(page) => Ok((ctx, page)),
            Err(e) => {
                let _ = ctx.close().await;
                Err(e)
            }
        }
    }
}

async fn set_up(ctx: &Context, device: &Device, state: &StorageState) -> Result<Page> {
    ctx.set_cookies(&state.cookies).await?;
    let page = ctx.new_page().await?;
    let version = ctx.version();
    let major = version.split('/').nth(1).and_then(|v| v.split('.').next()).unwrap_or("0");
    page.protocol_call(
        "Emulation.setDeviceMetricsOverride",
        json!({"width": device.width, "height": device.height, "deviceScaleFactor": device.scale, "mobile": device.mobile}),
    )
    .await?;
    page.protocol_call("Emulation.setTouchEmulationEnabled", json!({"enabled": device.touch})).await?;
    let platform = if device.mobile { "Android" } else { "Linux" };
    page.protocol_call(
        "Emulation.setUserAgentOverride",
        json!({"userAgent": device.user_agent(major), "userAgentMetadata": {
            "brands": [{"brand": "Chromium", "version": major}],
            "platform": platform, "platformVersion": "", "architecture": "", "model": "", "mobile": device.name == "phone",
        }}),
    )
    .await?;
    // Written before the page's own scripts, without loading any other page to do it.
    for o in state.origins.iter().filter(|o| !o.local_storage.is_empty()) {
        let data = json!({"origin": o.origin, "items": o.local_storage});
        let script = format!("(d=>{{if(location.origin===d.origin)for(const[k,v]of d.items)localStorage.setItem(k,v)}})({data})");
        page.add_init_script_for_new_documents(&script).await?;
    }
    Ok(page)
}
