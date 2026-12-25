//! Flows on disk: one `.jsonl` file each, in the person's own directory, readable by their owner only.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{Flow, MAX_BYTES, Method, Var, valid_name};
use crate::people;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("no flow of that name")]
    NotFound,
    #[error("a flow of that name exists already; delete it or use another name")]
    Taken,
    #[error("{0}")]
    Invalid(String),
    #[error("cannot read or write the flow: {0}")]
    Io(#[from] std::io::Error),
}

/// What a list shows of one flow. Recorded values appear only as the defaults, which the MCP tool drops.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub name: String,
    pub recorded_by: super::By,
    pub hosts: Vec<String>,
    pub steps: usize,
    pub person_steps: usize,
    pub vars: std::collections::BTreeMap<String, Var>,
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(data_dir: &Path, person: &str) -> Store {
        Store {
            dir: people::data_root(data_dir, person).join("flows"),
        }
    }

    fn path(&self, name: &str) -> Result<PathBuf, StoreError> {
        if !valid_name(name) {
            return Err(StoreError::Invalid(
                "name must be letters, digits, '.', '_' or '-'".into(),
            ));
        }
        Ok(self.dir.join(format!("{name}.jsonl")))
    }

    pub fn exists(&self, name: &str) -> Result<bool, StoreError> {
        Ok(self.path(name)?.exists())
    }

    pub fn text(&self, name: &str) -> Result<String, StoreError> {
        let path = self.path(name)?;
        match std::fs::metadata(&path) {
            Ok(m) if m.len() > MAX_BYTES as u64 => {
                Err(StoreError::Invalid("the flow file is too large".into()))
            }
            Ok(_) => Ok(std::fs::read_to_string(path)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(StoreError::NotFound),
            Err(e) => Err(e.into()),
        }
    }

    /// The flow, which must be the one its file is named for.
    pub fn load(&self, name: &str) -> Result<Flow, StoreError> {
        let mut flow = Flow::parse(&self.text(name)?).map_err(StoreError::Invalid)?;
        flow.head.name = name.into();
        Ok(flow)
    }

    fn write(&self, path: &Path, text: &str, new: bool) -> Result<(), StoreError> {
        std::fs::create_dir_all(&self.dir)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true);
        if new {
            options.create_new(true);
        } else {
            options.create(true).truncate(true);
        }
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => StoreError::Taken,
            _ => e.into(),
        })?;
        file.write_all(text.as_bytes())?;
        Ok(())
    }

    /// Saves a recording; it never takes the place of a flow that is there.
    pub fn create(&self, flow: &Flow) -> Result<(), StoreError> {
        let text = flow.to_jsonl();
        Flow::parse(&text).map_err(StoreError::Invalid)?;
        self.write(&self.path(&flow.head.name)?, &text, true)
    }

    /// Saves a file the owner wrote or edited.
    pub fn put(&self, name: &str, text: &str) -> Result<(), StoreError> {
        Flow::parse(text).map_err(StoreError::Invalid)?;
        self.write(&self.path(name)?, text, false)
    }

    pub fn delete(&self, name: &str) -> Result<(), StoreError> {
        match std::fs::remove_file(self.path(name)?) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(StoreError::NotFound),
            other => Ok(other?),
        }
    }

    /// Every flow that can be read, by name.
    pub fn list(&self) -> Result<Vec<Summary>, StoreError> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut out: Vec<Summary> = entries
            .filter_map(Result::ok)
            .filter_map(|e| {
                let name = e.file_name().to_str()?.strip_suffix(".jsonl")?.to_string();
                let flow = self.load(&name).ok()?;
                Some(Summary {
                    name,
                    recorded_by: flow.head.recorded_by,
                    person_steps: flow
                        .steps
                        .iter()
                        .filter(|s| s.method == Method::Person)
                        .count(),
                    steps: flow.steps.len(),
                    hosts: flow.head.hosts,
                    vars: flow.head.vars,
                })
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::{By, Header, Step};

    fn flow(name: &str) -> Flow {
        let mut step = Step::new(Method::GoBack);
        step.timeout_ms = Some(5);
        Flow {
            head: Header {
                name: name.into(),
                recorded_by: By::Agent,
                ..Header::default()
            },
            steps: vec![step],
        }
    }

    #[test]
    fn a_saved_flow_is_private_to_its_person_and_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let mine = Store::new(dir.path(), people::BUILT_IN);
        mine.create(&flow("a")).unwrap();
        assert!(matches!(mine.create(&flow("a")), Err(StoreError::Taken)));
        assert_eq!(mine.list().unwrap().len(), 1);
        assert!(Store::new(dir.path(), "guest").list().unwrap().is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("flows/a.jsonl"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(matches!(mine.load("../a"), Err(StoreError::Invalid(_))));
        mine.delete("a").unwrap();
        assert!(matches!(mine.load("a"), Err(StoreError::NotFound)));
    }
}
