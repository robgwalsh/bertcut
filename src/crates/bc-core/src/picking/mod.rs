//! Asking the user for a file: the question itself, and BertBrowser, the better place to
//! ask it when it is installed.

pub mod bert_browser;

/// Whether a pick names a file that exists or one about to be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickKind {
    Open,
    Save,
}

/// One question put to the user: which file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickRequest {
    /// An existing file, or a destination.
    pub kind: PickKind,

    /// What is being asked, in the app's own words.
    pub title: String,

    /// A common-dialog filter — `Video files|*.mp4;*.mkv|All files|*.*`. It is the one
    /// format every picker here can read: the Windows dialog takes it whole, and
    /// [`pick_filter_patterns`] pulls the wildcards out for one that cannot.
    pub filter: String,

    /// Where to begin, or `None` for wherever the picker was last.
    pub start_directory: Option<String>,

    /// The file name offered for a save.
    pub default_name: Option<String>,
}

impl PickRequest {
    pub fn new(kind: PickKind, title: impl Into<String>, filter: impl Into<String>) -> Self {
        Self {
            kind,
            title: title.into(),
            filter: filter.into(),
            start_directory: None,
            default_name: None,
        }
    }
}

/// The wildcards a common-dialog filter names, without the catch-all.
///
/// Every group's patterns together, in order and once each: a save filter lists one type
/// per group and all of them are acceptable. `*.*` and `*` are dropped because they say
/// "anything", which is what an empty answer already means.
pub fn pick_filter_patterns(filter: &str) -> Vec<String> {
    let mut patterns: Vec<String> = Vec::new();

    // Label, patterns, label, patterns: the odd fields are the ones that matter.
    for group in filter.split('|').skip(1).step_by(2) {
        for raw in group
            .split(';')
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
        {
            if raw == "*.*" || raw == "*" {
                continue;
            }
            if !patterns.iter().any(|known| known.eq_ignore_ascii_case(raw)) {
                patterns.push(raw.to_owned());
            }
        }
    }

    patterns
}
