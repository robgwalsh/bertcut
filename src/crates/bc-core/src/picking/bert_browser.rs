//! Finding BertBrowser, the file browser this app asks for a file when it is installed,
//! and the command line that asks it.
//!
//! A separate program by the same author, installed the same way (Velopack, per user),
//! which the user may or may not have. When it is there and new enough, every open and save
//! here is asked in it instead of in the Windows dialog; when it is not, nothing changes.
//!
//! Pure: the environment, the registry and the disk are arguments, so the order of the
//! search and the version gate are tested rather than inferred from what this machine has
//! installed.

use std::path::Path;

use super::{PickKind, PickRequest, pick_filter_patterns};

pub const PACK_ID: &str = "BertBrowser";

pub const EXE_NAME: &str = "BertBrowser.exe";

/// The key, under the current user's hive, that the installer describes itself in.
pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\BertBrowser";

/// An explicit path to a BertBrowser to use, version unasked — for a copy built from
/// source, which is installed nowhere and so has no version to read.
pub const OVERRIDE_VARIABLE: &str = "BERTCUT_BERTBROWSER";

/// Where a BertBrowser that takes `--pick` says it is: a key under the current user's hive
/// whose [`PICKER_VALUE`] names the copy that last started.
///
/// Only a build that understands the option writes it, so its presence is the capability
/// and no version is compared — which is what lets a copy built from source, installed
/// nowhere, be found. The file is still checked: a build directory can be deleted without
/// the registry hearing of it.
pub const PICKER_KEY: &str = r"Software\BertBrowser";

pub const PICKER_VALUE: &str = "PickerExe";

/// The last release that does not understand `--pick`.
///
/// Asked of an older copy, the option is an unrecognised one: it opens an ordinary window,
/// never answers, and the user waits out a timeout before the Windows dialog appears. So an
/// older copy is treated as not installed.
pub const LAST_WITHOUT_PICKING: [i64; 3] = [2, 0, 1];

/// The BertBrowser to ask, or `None` when there is none that can be asked.
///
/// - `override_path`: the value of [`OVERRIDE_VARIABLE`], if set.
/// - `local_app_data`: `%LOCALAPPDATA%`.
/// - `uninstall_value`: reads a value of [`UNINSTALL_KEY`]; `None` when absent.
/// - `file_exists`: whether a path names a file.
/// - `registered`: the [`PICKER_VALUE`] of [`PICKER_KEY`]; `None` when absent.
pub fn locate(
    override_path: Option<&str>,
    local_app_data: Option<&str>,
    uninstall_value: &dyn Fn(&str) -> Option<String>,
    file_exists: &dyn Fn(&str) -> bool,
    registered: Option<&str>,
) -> Option<String> {
    if let Some(path) = override_path.filter(|p| !p.trim().is_empty()) {
        return (is_fully_qualified(path) && file_exists(path)).then(|| path.to_owned());
    }

    // The copy that last ran and said it can be asked. Before the installed one: it is the
    // one the user is using, and it needs no version to vouch for it. Gone, it is passed
    // over.
    if let Some(said) = root(registered).filter(|said| file_exists(said)) {
        return Some(said);
    }

    if !understands_picking(uninstall_value("DisplayVersion").as_deref()) {
        return None;
    }

    // The default location first: it is where nearly every copy is. The installer's own
    // record second, because `winget install --location` can put the app elsewhere and that
    // value is the only thing that says where.
    //
    // `current\`, never the stub beside it: the stub applies a pending update and then
    // starts the app without passing on what it was asked.
    let default_root = root(local_app_data).map(|base| join(&base, &[PACK_ID]));
    let recorded_root = root(uninstall_value("InstallLocation").as_deref());

    [default_root, recorded_root]
        .into_iter()
        .flatten()
        .map(|root| join(&root, &["current", EXE_NAME]))
        .find(|exe| file_exists(exe))
}

/// Whether a copy at this version takes `--pick`.
///
/// A version that cannot be read is a no: the cost of asking a copy that does not
/// understand is a stray window and a wait, and the cost of not asking is the dialog the
/// user has always had. A pre-release counts as the release it leads up to, so
/// `2.0.2-unstable.7` is newer than `2.0.1`.
pub fn understands_picking(display_version: Option<&str>) -> bool {
    let Some(text) = display_version.map(str::trim).filter(|t| !t.is_empty()) else {
        return false;
    };

    let numeric = text.trim_start_matches(['v', 'V']);
    let numeric = numeric.split(['-', '+', ' ']).next().unwrap_or("");

    // Two to four non-negative whole numbers, as a version is everywhere on Windows.
    let parts: Option<Vec<i64>> = numeric
        .split('.')
        .map(|part| part.parse::<u32>().ok().map(i64::from))
        .collect();
    let Some(parts) = parts.filter(|parts| (2..=4).contains(&parts.len())) else {
        return false;
    };

    // A component that was not written sorts below one that was: 2.0 is older than 2.0.0.
    let padded = |parts: &[i64]| {
        let mut all = [-1i64; 4];
        all[..parts.len()].copy_from_slice(parts);
        all
    };

    padded(&parts) > padded(&LAST_WITHOUT_PICKING)
}

fn is_fully_qualified(path: &str) -> bool {
    Path::new(path).is_absolute()
}

fn join(root: &str, names: &[&str]) -> String {
    let mut path = Path::new(root).to_path_buf();
    path.extend(names);
    path.to_string_lossy().into_owned()
}

/// A usable directory, or `None`. A relative one would resolve against wherever this
/// process started.
fn root(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim().trim_matches('"');
    (!trimmed.is_empty() && is_fully_qualified(trimmed)).then(|| trimmed.to_owned())
}

/// What BertBrowser will accept in a title, a filter or a name.
const MAX_TEXT: usize = 256;

/// A pipe name BertBrowser will accept: letters, digits, `.`, `_`, `-`, at most 64.
pub fn pipe_name(process_id: u32, unique: u128) -> String {
    let mut name = format!("bertcut-pick-{process_id}-{unique:032x}");
    name.truncate(64);
    name
}

/// The command line that asks BertBrowser for a file, one argument per element and
/// unquoted — the process API does the quoting.
///
/// `--pick open|save --reply-pipe NAME [--pick-title T] [--pick-filter "*.a;*.b"]
/// [--pick-name FILE] [start]`. BertBrowser checks every field again on its side and
/// refuses the whole request over one it does not like, so anything doubtful is left out
/// here rather than sent: a picker without a title is better than no picker.
pub fn build_args(request: &PickRequest, pipe_name: &str) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "--pick".into(),
        if request.kind == PickKind::Save {
            "save"
        } else {
            "open"
        }
        .into(),
        "--reply-pipe".into(),
        pipe_name.into(),
    ];

    // Said as BertCut's, because the banner appears in another program and the user should
    // not have to work out who is asking.
    if let Some(title) = plain(&format!("BertCut — {}", request.title)) {
        args.extend(["--pick-title".to_owned(), title]);
    }

    if let Some(filter) = plain(&pick_filter_patterns(&request.filter).join(";")) {
        args.extend(["--pick-filter".to_owned(), filter]);
    }

    if request.kind == PickKind::Save
        && let Some(name) = request
            .default_name
            .as_deref()
            .filter(|name| is_file_name(name))
    {
        args.extend(["--pick-name".to_owned(), name.to_owned()]);
    }

    if let Some(start) = request.start_directory.as_deref()
        && !start.is_empty()
        && is_fully_qualified(start)
        && plain(start).is_some()
    {
        // A trailing separator before the closing quote is how a path loses its last
        // character on the way through a Windows command line.
        args.push(trim_ending_separator(start).to_owned());
    }

    args
}

/// One trailing separator off, unless the path is a root, which is nothing without it.
fn trim_ending_separator(path: &str) -> &str {
    match path.strip_suffix(['\\', '/']) {
        Some(trimmed) if !trimmed.is_empty() && !trimmed.ends_with([':', '\\', '/']) => trimmed,
        _ => path,
    }
}

/// Text with nothing in it a command line or a wire format could trip on, or `None`.
fn plain(text: &str) -> Option<String> {
    let cleaned: String = text.chars().filter(|c| !c.is_control()).collect();
    let cleaned: String = cleaned.trim().chars().take(MAX_TEXT).collect();

    (!cleaned.is_empty()).then_some(cleaned)
}

fn is_file_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.chars().count() <= MAX_TEXT
        && name == name.trim()
        && !name
            .chars()
            .any(|c| c < ' ' || matches!(c, '"' | '<' | '>' | '|' | ':' | '*' | '?' | '\\' | '/'))
        && !name.ends_with('.')
}
