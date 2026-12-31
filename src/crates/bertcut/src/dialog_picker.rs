//! The Windows common file dialog: the picker that is always there, and what every other
//! picker falls back to.

use bc_app::{FilePicker, PickAnswer};
use bc_core::picking::{PickKind, PickRequest};
use bc_ui::window::Remote;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileDialog, IShellItem, SHCreateItemFromParsingName,
    SIGDN_FILESYSPATH,
};
use windows::core::{HSTRING, PCWSTR, Result};

pub struct DialogPicker {
    owner: Remote,
}

impl DialogPicker {
    pub fn new(owner: Remote) -> Self {
        Self { owner }
    }
}

impl FilePicker for DialogPicker {
    /// On a thread of its own, owned by the window: the dialog is modal to it all the same,
    /// and the window goes on painting behind it instead of going blank for as long as the
    /// user takes to choose.
    fn pick(&mut self, request: PickRequest, answer: PickAnswer) {
        let owner = self.owner.clone();

        std::thread::spawn(move || answer(ask(owner.hwnd(), &request)));
    }
}

/// Shows the dialog and waits for it. `None` is backing out, or the dialog failing to open.
pub fn ask(owner: HWND, request: &PickRequest) -> Option<String> {
    // SAFETY: balanced below, on this thread.
    let initialised = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let chosen = show(owner, request).ok().flatten();

    if initialised {
        // SAFETY: pairs with the successful initialise above.
        unsafe { CoUninitialize() };
    }

    chosen
}

/// "Video files|*.mp4;*.mkv|All files|*.*" as the pairs it is.
pub fn filter_pairs(filter: &str) -> Vec<(String, String)> {
    let parts: Vec<&str> = filter.split('|').collect();

    parts
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[name, patterns]| ((*name).to_owned(), (*patterns).to_owned()))
        .collect()
}

/// The extension a save is given when the user types a bare name: the first pattern's.
pub fn default_extension(filter: &str) -> Option<String> {
    let (_, patterns) = filter_pairs(filter).into_iter().next()?;
    let first = patterns.split(';').next()?.trim();
    let extension = first.strip_prefix("*.")?;

    (!extension.is_empty() && !extension.contains('*')).then(|| extension.to_owned())
}

fn show(owner: HWND, request: &PickRequest) -> Result<Option<String>> {
    let saving = request.kind == PickKind::Save;
    let pairs: Vec<(HSTRING, HSTRING)> = filter_pairs(&request.filter)
        .into_iter()
        .map(|(name, patterns)| (HSTRING::from(name), HSTRING::from(patterns)))
        .collect();
    let types: Vec<COMDLG_FILTERSPEC> = pairs
        .iter()
        .map(|(name, patterns)| COMDLG_FILTERSPEC {
            pszName: PCWSTR(name.as_ptr()),
            pszSpec: PCWSTR(patterns.as_ptr()),
        })
        .collect();

    // SAFETY: COM calls on an interface created here; every string outlives the call that
    // reads it, and the one string COM allocates is freed once.
    unsafe {
        let class = if saving {
            &FileSaveDialog
        } else {
            &FileOpenDialog
        };
        let dialog: IFileDialog = CoCreateInstance(class, None, CLSCTX_INPROC_SERVER)?;

        dialog.SetTitle(&HSTRING::from(request.title.as_str()))?;

        if !types.is_empty() {
            dialog.SetFileTypes(&types)?;
        }

        if saving && let Some(extension) = default_extension(&request.filter) {
            dialog.SetDefaultExtension(&HSTRING::from(extension))?;
        }

        if let Some(name) = request
            .default_name
            .as_deref()
            .filter(|name| !name.is_empty())
        {
            dialog.SetFileName(&HSTRING::from(name))?;
        }

        // A folder that has since gone is not worth failing over: the dialog opens where it
        // last was.
        if let Some(start) = request
            .start_directory
            .as_deref()
            .filter(|start| !start.is_empty())
            && let Ok(folder) =
                SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(start), None)
        {
            let _ = dialog.SetFolder(&folder);
        }

        // Backing out is an error as far as COM is concerned, and nothing chosen as far as
        // anyone else is.
        if dialog.Show(Some(owner)).is_err() {
            return Ok(None);
        }

        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let chosen = path.to_string().ok();
        CoTaskMemFree(Some(path.0.cast()));

        Ok(chosen)
    }
}
