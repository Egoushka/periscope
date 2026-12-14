//! The library as messages. A client in any language sends `{"id", "method", "params"}` and gets back
//! `{"id", "result"}` or `{"id", "error": {"kind", "message"}}`. Pages, contexts and locators are string ids the
//! server hands out; arguments and results are plain JSON. `docs/test/library.md` lists every method.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::browser::{Browser, Context};
use crate::error::{Error, Result};
use crate::expect::{expect, expect_page};
use crate::locator::Locator;
use crate::options::{LaunchOptions, Timeouts};
use crate::page::Page;
use crate::steps::{Step, TextMatch, WaitState};

#[derive(Default)]
struct Registry {
    browser: Option<Browser>,
    contexts: HashMap<String, Context>,
    pages: HashMap<String, Page>,
    locators: HashMap<String, Locator>,
    next: u64,
}

/// One browser and everything made from it, driven by messages.
#[derive(Default)]
pub struct Server {
    reg: Mutex<Registry>,
}

fn field<'a>(p: &'a Value, key: &str) -> Result<&'a Value> {
    p.get(key).filter(|v| !v.is_null()).ok_or_else(|| Error::invalid(format!("missing parameter \"{key}\"")))
}

fn text<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    field(p, key)?.as_str().ok_or_else(|| Error::invalid(format!("parameter \"{key}\" must be a string")))
}

fn typed<T: DeserializeOwned>(p: &Value, key: &str) -> Result<T> {
    serde_json::from_value(field(p, key)?.clone()).map_err(|e| Error::invalid(format!("parameter \"{key}\": {e}")))
}

fn flag(p: &Value, key: &str) -> bool {
    p.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn limit(p: &Value) -> Option<Duration> {
    p.get("timeoutMs").and_then(Value::as_u64).map(Duration::from_millis)
}

/// A bare string means an exact match; an object is a full `TextMatch`.
fn matching(p: &Value, key: &str) -> Result<TextMatch> {
    match field(p, key)? {
        Value::String(s) => Ok(TextMatch::exact(s.as_str())),
        _ => typed(p, key),
    }
}

impl Server {
    pub fn new() -> Server {
        Server::default()
    }

    /// Answers one request message. Never panics on a bad message: it answers with an `invalid` error.
    pub async fn handle(&self, request: Value) -> Value {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let method = request.get("method").and_then(Value::as_str).unwrap_or("").to_string();
        let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
        match self.dispatch(&method, &params).await {
            Ok(result) => json!({"id": id, "result": result}),
            Err(e) => json!({"id": id, "error": e}),
        }
    }

    fn put<T>(&self, prefix: &str, value: T, table: impl FnOnce(&mut Registry) -> &mut HashMap<String, T>) -> String {
        let mut reg = self.reg.lock().unwrap();
        reg.next += 1;
        let id = format!("{prefix}{}", reg.next);
        table(&mut reg).insert(id.clone(), value);
        id
    }

    fn browser(&self) -> Result<Browser> {
        self.reg.lock().unwrap().browser.clone().ok_or_else(|| Error::invalid("no browser: call browser.launch first"))
    }

    fn context(&self, p: &Value) -> Result<Context> {
        let id = text(p, "context")?;
        self.reg.lock().unwrap().contexts.get(id).cloned().ok_or_else(|| Error::invalid(format!("unknown context \"{id}\"")))
    }

    fn page(&self, p: &Value) -> Result<Page> {
        let id = text(p, "page")?;
        self.reg.lock().unwrap().pages.get(id).cloned().ok_or_else(|| Error::invalid(format!("unknown page \"{id}\"")))
    }

    fn locator(&self, p: &Value) -> Result<Locator> {
        let id = text(p, "locator")?;
        let l = self.reg.lock().unwrap().locators.get(id).cloned().ok_or_else(|| Error::invalid(format!("unknown locator \"{id}\"")))?;
        Ok(match limit(p) {
            Some(t) => l.with_timeout(t),
            None => l,
        })
    }

    async fn dispatch(&self, method: &str, p: &Value) -> Result<Value> {
        match method {
            "browser.launch" => {
                if self.reg.lock().unwrap().browser.is_some() {
                    return Err(Error::invalid("a browser is already running: call browser.close first"));
                }
                let mut o = LaunchOptions::new(typed::<Timeouts>(p, "timeouts")?);
                o.test_id_attribute = p.get("testIdAttribute").and_then(Value::as_str).map(str::to_string);
                o.bin = p.get("bin").and_then(Value::as_str).map(Into::into);
                if p.get("args").is_some() {
                    o.extra_args = typed(p, "args")?;
                }
                let b = Browser::launch(o).await?;
                let version = b.version();
                self.reg.lock().unwrap().browser = Some(b);
                Ok(json!({"version": version}))
            }
            "browser.connect" => {
                let b = Browser::connect(text(p, "endpoint")?, typed(p, "timeouts")?, p.get("testIdAttribute").and_then(Value::as_str).map(str::to_string)).await?;
                let version = b.version();
                self.reg.lock().unwrap().browser = Some(b);
                Ok(json!({"version": version}))
            }
            "browser.close" => {
                let b = self.reg.lock().unwrap().browser.take();
                if let Some(b) = b {
                    b.close().await?;
                }
                let mut reg = self.reg.lock().unwrap();
                reg.contexts.clear();
                reg.pages.clear();
                reg.locators.clear();
                Ok(json!({}))
            }
            "context.new" => {
                let c = self.browser()?.new_context().await?;
                Ok(json!({"context": self.put("c", c, |r| &mut r.contexts)}))
            }
            "context.close" => {
                self.context(p)?.close().await?;
                self.reg.lock().unwrap().contexts.remove(text(p, "context")?);
                Ok(json!({}))
            }
            "context.cookies" => Ok(json!({"cookies": self.context(p)?.cookies().await?})),
            "page.new" => {
                let page = self.context(p)?.new_page().await?;
                Ok(json!({"page": self.put("p", page, |r| &mut r.pages)}))
            }
            "page.close" => {
                self.page(p)?.close().await?;
                self.reg.lock().unwrap().pages.remove(text(p, "page")?);
                Ok(json!({}))
            }
            "page.goto" => self.page(p)?.goto(text(p, "url")?).await.map(|_| json!({})),
            "page.url" => Ok(json!({"url": self.page(p)?.url().await?})),
            "page.title" => Ok(json!({"title": self.page(p)?.title().await?})),
            "page.evaluate" => Ok(json!({"value": self.page(p)?.evaluate(text(p, "function")?, p.get("arg").cloned()).await?})),
            "page.screenshot" => Ok(json!({"base64": base64::engine::general_purpose::STANDARD.encode(self.page(p)?.screenshot().await?)})),
            "locator.create" => {
                let step: Step = typed(p, "step")?;
                let parent = text(p, "parent")?;
                let made = {
                    let reg = self.reg.lock().unwrap();
                    match (reg.pages.get(parent), reg.locators.get(parent)) {
                        (Some(page), _) => Locator::new(page.clone(), vec![step]),
                        (None, Some(l)) => l.chain(step),
                        _ => return Err(Error::invalid(format!("unknown page or locator \"{parent}\""))),
                    }
                };
                Ok(json!({"locator": self.put("l", made, |r| &mut r.locators)}))
            }
            "locator.describe" => Ok(json!({"description": self.locator(p)?.describe()})),
            "handle.release" => {
                let id = text(p, "id")?;
                let mut reg = self.reg.lock().unwrap();
                reg.locators.remove(id);
                Ok(json!({}))
            }
            m if m.starts_with("locator.") => self.act(&m["locator.".len()..], p).await,
            m if m.starts_with("expect.") => self.assert(&m["expect.".len()..], p).await,
            other => Err(Error::invalid(format!("unknown method \"{other}\""))),
        }
    }

    async fn act(&self, name: &str, p: &Value) -> Result<Value> {
        let l = self.locator(p)?;
        let nothing = |r: Result<()>| r.map(|_| json!({}));
        match name {
            "click" => nothing(l.click().await),
            "hover" => nothing(l.hover().await),
            "fill" => nothing(l.fill(text(p, "text")?).await),
            "type" => nothing(l.type_text(text(p, "text")?).await),
            "press" => nothing(l.press(text(p, "key")?).await),
            "check" => nothing(l.check().await),
            "uncheck" => nothing(l.uncheck().await),
            "setChecked" => nothing(l.set_checked(flag(p, "checked")).await),
            "selectOption" => {
                let values: Vec<String> = typed(p, "values")?;
                let refs: Vec<&str> = values.iter().map(String::as_str).collect();
                Ok(json!({"values": l.select_option(&refs).await?}))
            }
            "textContent" => Ok(json!({"value": l.text_content().await?})),
            "innerText" => Ok(json!({"value": l.inner_text().await?})),
            "getAttribute" => Ok(json!({"value": l.get_attribute(text(p, "name")?).await?})),
            "inputValue" => Ok(json!({"value": l.input_value().await?})),
            "isVisible" => Ok(json!({"value": l.is_visible().await?})),
            "isChecked" => Ok(json!({"value": l.is_checked().await?})),
            "count" => Ok(json!({"value": l.count().await?})),
            "evaluate" => Ok(json!({"value": l.evaluate(text(p, "function")?, p.get("arg").cloned()).await?})),
            "screenshot" => Ok(json!({"base64": base64::engine::general_purpose::STANDARD.encode(l.screenshot().await?)})),
            "waitFor" => nothing(l.wait_for(typed::<WaitState>(p, "state")?).await),
            other => Err(Error::invalid(format!("unknown method \"locator.{other}\""))),
        }
    }

    async fn assert(&self, name: &str, p: &Value) -> Result<Value> {
        if matches!(name, "toHaveUrl" | "toHaveTitle") {
            let mut e = expect_page(&self.page(p)?);
            if flag(p, "not") {
                e = e.not();
            }
            if let Some(t) = limit(p) {
                e = e.timeout(t);
            }
            let want = matching(p, "expected")?;
            let done = if name == "toHaveUrl" { e.to_have_url(want).await } else { e.to_have_title(want).await };
            return done.map(|_| json!({}));
        }
        let mut e = expect(&self.locator(p)?);
        if flag(p, "not") {
            e = e.not();
        }
        if let Some(t) = limit(p) {
            e = e.timeout(t);
        }
        let done = match name {
            "toBeVisible" => e.to_be_visible().await,
            "toBeHidden" => e.to_be_hidden().await,
            "toBeEnabled" => e.to_be_enabled().await,
            "toBeDisabled" => e.to_be_disabled().await,
            "toBeEditable" => e.to_be_editable().await,
            "toBeChecked" => e.to_be_checked().await,
            "toHaveText" => e.to_have_text(matching(p, "expected")?).await,
            "toContainText" => e.to_contain_text(text(p, "expected")?).await,
            "toHaveValue" => e.to_have_value(matching(p, "expected")?).await,
            "toHaveCount" => e.to_have_count(typed(p, "expected")?).await,
            "toHaveAttribute" => e.to_have_attribute(text(p, "name")?, matching(p, "expected")?).await,
            other => return Err(Error::invalid(format!("unknown method \"expect.{other}\""))),
        };
        done.map(|_| json!({}))
    }
}
