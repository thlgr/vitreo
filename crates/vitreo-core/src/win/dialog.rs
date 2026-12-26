use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Open,
    OpenMany,
    Save,
    Folder,
}

/// A native file/folder dialog with the same API on every platform.
///
/// Results arrive in a callback on the UI thread: Windows shows the modal dialog on the next
/// loop turn (outside the current event handler); Linux runs `kdialog`/`zenity` on a worker
/// thread so the window keeps painting.
///
/// ```ignore
/// FileDialog::new().title("Attach").filter("Images", &["png", "jpg"]).pick_files(|paths| { ... });
/// ```
#[derive(Clone, Debug, Default)]
pub struct FileDialog {
    pub(crate) title: Option<String>,
    pub(crate) filters: Vec<(String, Vec<String>)>,
    pub(crate) directory: Option<PathBuf>,
    pub(crate) file_name: Option<String>,
}

impl FileDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Adds a named filter of extensions without dots, e.g. `filter("Images", &["png", "jpg"])`.
    /// An "All files" entry is appended automatically.
    pub fn filter(mut self, name: impl Into<String>, extensions: &[&str]) -> Self {
        let exts = extensions.iter().map(|e| e.trim_start_matches('.').to_string()).collect();
        self.filters.push((name.into(), exts));
        self
    }

    /// The folder the dialog starts in.
    pub fn directory(mut self, dir: impl Into<PathBuf>) -> Self {
        self.directory = Some(dir.into());
        self
    }

    /// The suggested file name for [`FileDialog::save_file`].
    pub fn file_name(mut self, name: impl Into<String>) -> Self {
        self.file_name = Some(name.into());
        self
    }

    pub fn pick_file(self, done: impl FnOnce(Option<PathBuf>) + 'static) {
        self.show(Mode::Open, move |paths| done(paths.into_iter().next()));
    }

    pub fn pick_files(self, done: impl FnOnce(Vec<PathBuf>) + 'static) {
        self.show(Mode::OpenMany, done);
    }

    pub fn pick_folder(self, done: impl FnOnce(Option<PathBuf>) + 'static) {
        self.show(Mode::Folder, move |paths| done(paths.into_iter().next()));
    }

    pub fn save_file(self, done: impl FnOnce(Option<PathBuf>) + 'static) {
        self.show(Mode::Save, move |paths| done(paths.into_iter().next()));
    }

    /// Blocking variants for code that is not running inside an event handler.
    pub fn pick_file_blocking(self) -> Option<PathBuf> {
        super::file_dialog(&self, Mode::Open).into_iter().next()
    }

    pub fn pick_folder_blocking(self) -> Option<PathBuf> {
        super::file_dialog(&self, Mode::Folder).into_iter().next()
    }

    #[cfg(target_os = "windows")]
    fn show(self, mode: Mode, done: impl FnOnce(Vec<PathBuf>) + 'static) {
        super::defer(move || done(super::file_dialog(&self, mode)));
    }

    #[cfg(not(target_os = "windows"))]
    fn show(self, mode: Mode, done: impl FnOnce(Vec<PathBuf>) + 'static) {
        super::spawn(move || super::file_dialog(&self, mode), done);
    }

    pub(crate) fn default_extension(&self) -> Option<&str> {
        self.filters.first().and_then(|(_, exts)| exts.first()).map(String::as_str)
    }
}

pub fn open_file_dialog() -> Option<String> {
    FileDialog::new()
        .title("Open file")
        .pick_file_blocking()
        .map(|p| p.to_string_lossy().into_owned())
}

pub fn open_folder_dialog() -> Option<String> {
    FileDialog::new()
        .title("Select folder")
        .pick_folder_blocking()
        .map(|p| p.to_string_lossy().into_owned())
}
