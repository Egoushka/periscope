//! Files for `<input type="file">`: set on the element, or handed to the chooser a click opens.

use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use periscope_driver::{FrameRef, PageEvents};
use serde_json::{json, Value};
use tokio::time::{timeout_at, Instant};

use crate::error::{Error, ErrorKind, Result};
use crate::frames::{held_expression, split_frames};
use crate::locator::{Locator, READ};
use crate::page::Page;

/// One file to upload: a file (or, for a `webkitdirectory` input, a directory) on this machine, or its content.
#[derive(Debug, Clone)]
pub enum InputFile {
    Path(PathBuf),
    Content { name: String, mime_type: String, bytes: Vec<u8> },
}

const FACTS: &str = "function() { return { file: this.tagName === 'INPUT' && this.type === 'file', multiple: this.multiple, directory: !!this.webkitdirectory }; }";

const SET: &str = "function(files) {
  const list = new DataTransfer();
  for (const f of files) list.items.add(new File([Uint8Array.from(atob(f.base64), (c) => c.charCodeAt(0))], f.name, { type: f.mimeType }));
  this.files = list.files;
  this.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
  this.dispatchEvent(new Event('change', { bubbles: true }));
}";

const CHANGED: &str = "function() { return new Promise((done) => this.addEventListener('change', () => done(), { once: true })); }";

impl Page {
    /// Puts `files` on the input that `object` refers to, as if a person had chosen them.
    async fn put_files(&self, frame: Option<&FrameRef>, object: &str, files: &[InputFile]) -> Result<()> {
        let page = &self.inner.page;
        let on = |function: &'static str, arguments: Value| async move {
            let p = json!({"functionDeclaration": function, "objectId": object, "arguments": arguments, "returnByValue": true, "userGesture": true});
            let mut r = page.protocol_call_in(frame, "Runtime.callFunctionOn", p).await?;
            match r["exceptionDetails"]["exception"]["description"].as_str() {
                Some(why) => Err(Error::new(ErrorKind::Script, why.to_string())),
                None => Ok(r["result"]["value"].take()),
            }
        };
        let input = on(FACTS, json!([])).await?;
        if input["file"] != true {
            return Err(Error::invalid("the element is not an <input type=\"file\">"));
        }
        let directory = input["directory"] == true;
        if files.len() > 1 && input["multiple"] != true && !directory {
            return Err(Error::invalid("a file input without \"multiple\" takes one file"));
        }
        let mut paths = Vec::new();
        let mut contents = Vec::new();
        for f in files {
            match f {
                InputFile::Path(p) => {
                    let full = std::fs::canonicalize(p).map_err(|e| Error::invalid(format!("{}: {e}", p.display())))?;
                    if full.is_dir() != directory {
                        let wants = if directory { "a webkitdirectory input takes the path of a directory" } else { "a directory needs an input with webkitdirectory" };
                        return Err(Error::invalid(format!("{wants}: {}", p.display())));
                    }
                    paths.push(full);
                }
                InputFile::Content { name, mime_type, bytes } => {
                    contents.push(json!({"name": name, "mimeType": mime_type, "base64": base64::engine::general_purpose::STANDARD.encode(bytes)}));
                }
            }
        }
        if !paths.is_empty() && !contents.is_empty() {
            return Err(Error::invalid("paths and contents cannot be mixed in one call"));
        }
        if directory && (paths.len() > 1 || !contents.is_empty()) {
            return Err(Error::invalid("a webkitdirectory input takes the path of one directory"));
        }
        if paths.is_empty() {
            on(SET, json!([{"value": contents}])).await?;
        } else {
            // The browser reads the files itself and tells the page (`input`, `change`).
            let set = page.protocol_call_in(frame, "DOM.setFileInputFiles", json!({"objectId": object, "files": paths}));
            if directory {
                // The browser lists a directory after it has answered: the files are there once `change` fires. The
                // listener's call is sent first, so it cannot miss the event.
                let changed = page.protocol_call_in(frame, "Runtime.callFunctionOn", json!({"functionDeclaration": CHANGED, "objectId": object, "awaitPromise": true}));
                tokio::try_join!(biased; changed, set)?;
            } else {
                set.await?;
            }
        }
        Ok(())
    }

    /// The file choosers this page's clicks open from now on. No dialog opens; the chooser waits for `set_files`.
    pub async fn file_choosers(&self) -> Result<FileChoosers> {
        let events = self.events();
        self.intercept_file_choosers().await?;
        Ok(FileChoosers { events, page: self.clone() })
    }

    pub(crate) async fn intercept_file_choosers(&self) -> Result<()> {
        self.inner.page.protocol_call_in(None, "Page.setInterceptFileChooserDialog", json!({"enabled": true})).await?;
        Ok(())
    }
}

impl Locator {
    /// Puts files on a file input, or on the one its label belongs to. Waits for the element to be attached; it may
    /// be hidden. No files clears the input.
    pub async fn set_input_files(&self, files: &[InputFile]) -> Result<()> {
        let what = "set_input_files";
        let a = self.act(what, READ, json!({"name": "fileInput"})).await?;
        let frame = a.scope.frame.as_ref();
        let (_, steps) = split_frames(&self.steps)?;
        let page = &self.page.inner.page;
        let Some(object) = page.element_object(frame, &held_expression(&steps, "fileInput"), self.limit()).await? else {
            return Err(self.prefixed(what, Error::new(ErrorKind::Script, "the element went away")));
        };
        let set = self.page.put_files(frame, &object, files).await;
        page.release_element(frame, &object).await;
        set.map_err(|e| self.prefixed(what, e))
    }
}

/// A file chooser a page tried to open.
#[derive(Clone)]
pub struct FileChooser {
    page: Page,
    node: i64,
    multiple: bool,
}

impl FileChooser {
    pub(crate) fn new(page: Page, node: i64, multiple: bool) -> FileChooser {
        FileChooser { page, node, multiple }
    }

    pub fn is_multiple(&self) -> bool {
        self.multiple
    }

    pub async fn set_files(&self, files: &[InputFile]) -> Result<()> {
        let driver = &self.page.inner.page;
        let r = driver.protocol_call_in(None, "DOM.resolveNode", json!({"backendNodeId": self.node})).await?;
        let object = r["object"]["objectId"].as_str().ok_or_else(|| Error::new(ErrorKind::Script, "the file input went away"))?;
        let set = self.page.put_files(None, object, files).await;
        driver.release_element(None, object).await;
        set.map_err(|e| Error::new(e.kind, format!("file_chooser.set_files: {}", e.message)))
    }
}

/// File choosers as they are opened. Made before the click that opens one.
pub struct FileChoosers {
    events: PageEvents,
    page: Page,
}

impl FileChoosers {
    pub async fn next(&mut self, limit: Duration) -> Result<FileChooser> {
        let deadline = Instant::now() + limit;
        loop {
            match timeout_at(deadline, self.events.next()).await {
                Ok(Some(e)) if e.method == "Page.fileChooserOpened" => {
                    // A chooser opened with `showOpenFilePicker` has no input behind it.
                    if let Some(node) = e.params["backendNodeId"].as_i64() {
                        return Ok(FileChooser::new(self.page.clone(), node, e.params["mode"] == "selectMultiple"));
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => return Err(Error::new(ErrorKind::Closed, "the page closed while waiting for a file chooser")),
                Err(_) => return Err(Error::new(ErrorKind::Timeout, format!("Timeout {}ms exceeded while waiting for a file chooser", limit.as_millis()))),
            }
        }
    }
}
