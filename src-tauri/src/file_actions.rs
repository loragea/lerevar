use std::path::Path;

use rfd::FileDialog;

pub fn open_directory_picker() -> Result<String, String> {
    match FileDialog::new().pick_folder() {
        Some(path) => Ok(path.to_string_lossy().to_string()),
        None => Err("No directory selected".to_string()),
    }
}

pub fn open_csv_file_picker() -> Result<String, String> {
    match FileDialog::new()
        .add_filter("CSV Files", &["csv"])
        .set_file_name("modlist.csv")
        .pick_file()
    {
        Some(file) => Ok(file.as_path().to_string_lossy().to_string()),
        None => Err("No file selected".to_string()),
    }
}

pub fn open_esm_file_picker() -> Result<String, String> {
    match FileDialog::new()
        .add_filter("ESM Files", &["esm"])
        .set_file_name("Morrowind.esm")
        .pick_file()
    {
        Some(file) => Ok(file.as_path().to_string_lossy().to_string()),
        None => Err("No file selected".to_string()),
    }
}

/// Shows a folder in the file manager.
pub fn open_directory(path: String) -> Result<(), String> {
    opener::open(folder(&path)?).map_err(|error| error.to_string())
}

/// `path`, if it is a folder. To open a file can mean to run it.
fn folder(path: &str) -> Result<&Path, String> {
    let folder = Path::new(path);
    if folder.is_dir() {
        Ok(folder)
    } else {
        Err(format!("There is no folder at {path}"))
    }
}

/// Picks the directory holding an already-unpacked TES3MP runtime — an
/// extracted official release, or a fork build the user maintains.
pub fn open_runtime_directory_picker() -> Result<String, String> {
    match FileDialog::new()
        .set_title("Select a TES3MP install directory")
        .pick_folder()
    {
        Some(path) => Ok(path.to_string_lossy().to_string()),
        None => Err("No directory selected".to_string()),
    }
}

/// Picks a TES3MP release archive on disk. The filter lists the formats
/// `runtime::acquire` can extract; the backend re-checks the file's magic
/// bytes, so a renamed archive still works.
pub fn open_runtime_archive_picker() -> Result<String, String> {
    match FileDialog::new()
        .set_title("Select a TES3MP release archive")
        .add_filter("TES3MP release archives", &["zip", "tar.gz", "tgz"])
        .pick_file()
    {
        Some(file) => Ok(file.as_path().to_string_lossy().to_string()),
        None => Err("No file selected".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_folder_is_opened() {
        let here = env!("CARGO_MANIFEST_DIR");
        assert_eq!(folder(here), Ok(Path::new(here)));
        assert!(folder(&format!("{here}/Cargo.toml")).is_err());
        assert!(folder("https://example.org").is_err());
    }
}
