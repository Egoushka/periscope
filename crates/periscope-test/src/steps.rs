use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MatchKind {
    /// The whole text, whitespace collapsed.
    Exact,
    /// A part of the text.
    Contains,
    /// A JavaScript regular expression.
    Regex,
}

/// How a text is compared. Text read from a page has its whitespace collapsed first; attribute values and input
/// values are compared as they are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextMatch {
    pub kind: MatchKind,
    pub value: String,
    #[serde(default)]
    pub ignore_case: bool,
    /// Regex flags; `g` and `y` are ignored.
    #[serde(default)]
    pub flags: String,
}

impl TextMatch {
    pub fn exact(value: impl Into<String>) -> TextMatch {
        TextMatch { kind: MatchKind::Exact, value: value.into(), ignore_case: false, flags: String::new() }
    }

    pub fn contains(value: impl Into<String>) -> TextMatch {
        TextMatch { kind: MatchKind::Contains, value: value.into(), ignore_case: false, flags: String::new() }
    }

    pub fn regex(pattern: impl Into<String>, flags: impl Into<String>) -> TextMatch {
        TextMatch { kind: MatchKind::Regex, value: pattern.into(), ignore_case: false, flags: flags.into() }
    }

    pub fn ignoring_case(mut self) -> TextMatch {
        self.ignore_case = true;
        self
    }

    /// How a failed assertion names what it expected.
    pub(crate) fn expected(&self) -> String {
        match self.kind {
            MatchKind::Exact => format!("{:?}{}", self.value, self.case_note()),
            MatchKind::Contains => format!("containing {:?}{}", self.value, self.case_note()),
            MatchKind::Regex => format!("/{}/{}", self.value, self.flags),
        }
    }

    fn case_note(&self) -> &'static str {
        if self.ignore_case {
            " (ignoring case)"
        } else {
            ""
        }
    }

    fn argument(&self) -> String {
        match self.kind {
            MatchKind::Exact => format!("{:?}, exact", self.value),
            MatchKind::Contains if self.ignore_case => format!("{:?}", self.value),
            MatchKind::Contains => format!("{:?}, case-sensitive substring", self.value),
            MatchKind::Regex => format!("/{}/{}", self.value, self.flags),
        }
    }
}

impl From<&str> for TextMatch {
    fn from(s: &str) -> TextMatch {
        TextMatch::exact(s)
    }
}

impl From<String> for TextMatch {
    fn from(s: String) -> TextMatch {
        TextMatch::exact(s)
    }
}

impl From<&String> for TextMatch {
    fn from(s: &String) -> TextMatch {
        TextMatch::exact(s.as_str())
    }
}

/// One link of a locator chain. A locator is the page it belongs to and a list of these, resolved afresh on every
/// attempt, so it never goes stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Step {
    Css {
        selector: String,
    },
    Role {
        role: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<TextMatch>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checked: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        disabled: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expanded: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pressed: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected: Option<bool>,
        #[serde(default)]
        include_hidden: bool,
    },
    Text {
        text: TextMatch,
    },
    Label {
        text: TextMatch,
    },
    Placeholder {
        text: TextMatch,
    },
    TestId {
        id: String,
    },
    /// Keeps (or with `negate`, drops) the elements whose text matches.
    HasText {
        text: TextMatch,
        #[serde(default)]
        negate: bool,
    },
    /// The element at `index`; a negative index counts from the end.
    Nth {
        index: i64,
    },
    /// By the `title` attribute.
    Title {
        text: TextMatch,
    },
    /// By the `alt` attribute.
    Alt {
        text: TextMatch,
    },
    /// Keeps (or with `negate`, drops) the elements that contain a match of `steps`, a chain read from the element.
    Has {
        steps: Vec<Step>,
        #[serde(default)]
        negate: bool,
    },
    /// Everything either whole chain finds, in document order. Each chain starts at the document.
    Or {
        left: Vec<Step>,
        right: Vec<Step>,
    },
    /// Keeps the elements on the left that are also found by `right`, read from the document.
    And {
        right: Vec<Step>,
    },
    /// Goes into the document of the iframe named so far; the steps after it are read there.
    Frame,
}

pub(crate) fn chain_describe(steps: &[Step]) -> String {
    steps.iter().map(Step::describe).collect::<Vec<_>>().join(".")
}

impl Step {
    /// The Playwright-style spelling used in messages, such as `getByRole('button', { name: "Save" })`.
    pub fn describe(&self) -> String {
        match self {
            Step::Css { selector } => format!("locator({selector:?})"),
            Step::Role { role, name, level, checked, disabled, expanded, pressed, selected, include_hidden } => {
                let mut opts = Vec::new();
                if let Some(n) = name {
                    opts.push(format!("name: {}", n.argument()));
                }
                if let Some(v) = level {
                    opts.push(format!("level: {v}"));
                }
                for (label, v) in [("checked", checked), ("disabled", disabled), ("expanded", expanded), ("pressed", pressed), ("selected", selected)] {
                    if let Some(v) = v {
                        opts.push(format!("{label}: {v}"));
                    }
                }
                if *include_hidden {
                    opts.push("includeHidden: true".to_string());
                }
                if opts.is_empty() {
                    format!("getByRole({role:?})")
                } else {
                    format!("getByRole({role:?}, {{ {} }})", opts.join(", "))
                }
            }
            Step::Text { text } => format!("getByText({})", text.argument()),
            Step::Label { text } => format!("getByLabel({})", text.argument()),
            Step::Placeholder { text } => format!("getByPlaceholder({})", text.argument()),
            Step::TestId { id } => format!("getByTestId({id:?})"),
            Step::HasText { text, negate: false } => format!("filter({{ hasText: {} }})", text.argument()),
            Step::HasText { text, negate: true } => format!("filter({{ hasNotText: {} }})", text.argument()),
            Step::Title { text } => format!("getByTitle({})", text.argument()),
            Step::Alt { text } => format!("getByAltText({})", text.argument()),
            Step::Has { steps, negate: false } => format!("filter({{ has: {} }})", chain_describe(steps)),
            Step::Has { steps, negate: true } => format!("filter({{ hasNot: {} }})", chain_describe(steps)),
            Step::Or { left, right } => format!("{}.or({})", chain_describe(left), chain_describe(right)),
            Step::And { right } => format!("and({})", chain_describe(right)),
            Step::Frame => "contentFrame()".to_string(),
            Step::Nth { index: 0 } => "first()".to_string(),
            Step::Nth { index: -1 } => "last()".to_string(),
            Step::Nth { index } => format!("nth({index})"),
        }
    }
}

/// The filters `get_by_role` accepts besides the role itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleOptions {
    pub name: Option<TextMatch>,
    pub level: Option<i64>,
    pub checked: Option<bool>,
    pub disabled: Option<bool>,
    pub expanded: Option<bool>,
    pub pressed: Option<bool>,
    pub selected: Option<bool>,
    #[serde(default)]
    pub include_hidden: bool,
}

impl RoleOptions {
    /// An accessible name that contains `name`, ignoring case, as Playwright does by default.
    pub fn named(name: &str) -> RoleOptions {
        RoleOptions { name: Some(TextMatch::contains(name).ignoring_case()), ..RoleOptions::default() }
    }

    pub fn name_matching(name: TextMatch) -> RoleOptions {
        RoleOptions { name: Some(name), ..RoleOptions::default() }
    }

    pub(crate) fn into_step(self, role: &str) -> Step {
        Step::Role {
            role: role.to_string(),
            name: self.name,
            level: self.level,
            checked: self.checked,
            disabled: self.disabled,
            expanded: self.expanded,
            pressed: self.pressed,
            selected: self.selected,
            include_hidden: self.include_hidden,
        }
    }
}

/// What `Locator::wait_for` waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WaitState {
    Attached,
    Detached,
    Visible,
    Hidden,
}
