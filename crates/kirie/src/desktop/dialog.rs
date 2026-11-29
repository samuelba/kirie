//! The desktop's own file dialog, through the `FileChooser` portal.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use kirie_capture::CaptureError;
use kirie_capture::portal;
use zbus::{OwnedVariant, Variant};

use crate::storage::save::Format;

/// A filter of the file dialog: its name, and patterns (0) or mime types (1).
type Filter = (&'static str, Vec<(u32, &'static str)>);

/// What the file dialog answered.
#[derive(Debug, PartialEq, Eq)]
struct Chosen {
    path: PathBuf,
    /// The name of the filter the file was picked under.
    filter: Option<String>,
}

/// Asks for an image or a `.kirie` project; `None` when the dialog was canceled.
pub async fn open_image() -> Result<Option<PathBuf>, String> {
    let filters: Vec<Filter> = vec![
        (
            "Images and Kirie projects",
            vec![
                (1, "image/png"),
                (1, "image/jpeg"),
                (1, "image/webp"),
                (0, "*.kirie"),
            ],
        ),
        ("Kirie projects", vec![(0, "*.kirie")]),
    ];
    let options = HashMap::from([("filters", Variant::from(filters))]);
    let chosen = choose("OpenFile", "Open an image", options).await?;
    Ok(chosen.map(|chosen| chosen.path))
}

/// Asks for a folder, starting in `current`; `None` when the dialog was canceled.
pub async fn choose_folder(current: &Path) -> Result<Option<PathBuf>, String> {
    let options = HashMap::from([
        ("directory", Variant::from(true)),
        ("current_folder", folder(current)),
    ]);
    let chosen = choose("OpenFile", "Save screenshots in", options).await?;
    Ok(chosen.map(|chosen| chosen.path))
}

/// Asks where to save, in `folder` under `name`, as `formats` with the first picked; `None` when
/// the dialog was canceled.
pub async fn save_as(
    name: &str,
    folder: &Path,
    formats: &[Format],
) -> Result<Option<(PathBuf, Format)>, String> {
    let filters: Vec<Filter> = formats.iter().copied().map(filter).collect();
    let mut options = HashMap::from([
        ("current_name", Variant::from(name)),
        ("current_folder", self::folder(folder)),
        ("filters", Variant::from(filters)),
    ]);
    if let Some(first) = formats.first() {
        options.insert("current_filter", Variant::from(filter(*first)));
    }
    let chosen = choose("SaveFile", "Save as", options).await?;
    Ok(chosen.map(|chosen| {
        let picked = chosen
            .filter
            .and_then(|label| format_named(&label, formats));
        Format::of(&chosen.path, picked)
    }))
}

/// Shows the `method` dialog titled `title`, modal, with `options`; `None` when it was canceled
/// or answered without a file.
async fn choose(
    method: &str,
    title: &str,
    mut options: HashMap<&str, Variant<'_>>,
) -> Result<Option<Chosen>, String> {
    let token = portal::token();
    options.insert("handle_token", Variant::from(token.clone()));
    options.insert("modal", Variant::from(true));
    let answer = portal::request(
        "org.freedesktop.portal.FileChooser",
        method,
        &token,
        &("", title, options),
    )
    .await;
    match answer {
        Ok(results) => Ok(chosen(&results)),
        Err(CaptureError::Canceled) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn chosen(results: &HashMap<String, OwnedVariant>) -> Option<Chosen> {
    let path = results
        .get("uris")
        .and_then(|uris| Vec::<String>::try_from(uris.clone()).ok())?
        .first()
        .and_then(|uri| portal::file_path(uri))?;
    let filter = results
        .get("current_filter")
        .and_then(|value| <(String, Vec<(u32, String)>)>::try_from(value.clone()).ok())
        .map(|(label, _)| label);
    Some(Chosen { path, filter })
}

fn format_named(label: &str, formats: &[Format]) -> Option<Format> {
    formats
        .iter()
        .copied()
        .find(|format| format.label() == label)
}

fn filter(format: Format) -> Filter {
    let globs = format.globs().iter().map(|glob| (0, *glob)).collect();
    (format.label(), globs)
}

/// A folder as the portal takes it: its bytes, ending in a nul.
fn folder(path: &Path) -> Variant<'static> {
    use std::os::unix::ffi::OsStrExt as _;

    let mut bytes = path.as_os_str().as_bytes().to_vec();
    bytes.push(0);
    Variant::from(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(value: impl Into<Variant<'static>>) -> OwnedVariant {
        OwnedVariant::try_from(value.into()).unwrap()
    }

    #[test]
    fn the_first_file_and_its_filter_are_chosen() {
        let results = HashMap::from([
            (
                "uris".to_owned(),
                value(vec!["file:///tmp/a%20b.png", "file:///tmp/c.png"]),
            ),
            ("current_filter".to_owned(), value(filter(Format::Jpeg))),
        ]);
        assert_eq!(
            chosen(&results),
            Some(Chosen {
                path: PathBuf::from("/tmp/a b.png"),
                filter: Some("JPEG image".to_owned()),
            })
        );
    }

    #[test]
    fn an_answer_without_a_file_chooses_nothing() {
        assert_eq!(chosen(&HashMap::new()), None);
        let empty = HashMap::from([("uris".to_owned(), value(Vec::<String>::new()))]);
        assert_eq!(chosen(&empty), None);
    }

    #[test]
    fn filters_are_matched_to_formats_by_label() {
        let formats = [Format::Png, Format::Webp];
        assert_eq!(format_named("WebP image", &formats), Some(Format::Webp));
        assert_eq!(format_named("JPEG image", &formats), None);
        assert_eq!(format_named("webp image", &formats), None);
    }
}
