use std::path::Path;

use super::{VoiceAvailability, VoiceCatalogEntry, find_artwork, find_background};
use crate::synthesis::voice::{Result, VoiceFamily, nofs};

pub(super) fn entry(path: &Path) -> Result<VoiceCatalogEntry> {
    let mut entry = VoiceCatalogEntry {
        database_id: nofs::database_id(path)?,
        revision: 0,
        version_label: None,
        model_version: Some(1),
        family: Some(VoiceFamily::Sv1),
        directory: path.to_owned(),
        display_name: path
            .parent()
            .and_then(Path::file_name)
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        vendor: String::new(),
        genres: Vec::new(),
        pitch_range: None,
        languages: Vec::new(),
        styles: Vec::new(),
        model_dependencies: Vec::new(),
        icon_path: path.parent().and_then(|directory| find_artwork(directory, "profile.png")),
        background_path: path.parent().and_then(find_background),
        availability: VoiceAvailability::Loadable,
    };
    let description =
        nofs::NofsArchive::open(path).and_then(|mut archive| nofs::describe(&mut archive));
    match description {
        Ok(description) => {
            let configuration = description.configuration;
            entry.version_label = Some(configuration.version.clone());
            entry.revision = configuration
                .version
                .parse()
                .expect("NOFS metadata version checked");
            entry.display_name = configuration.name;
            entry.vendor = configuration.vendor;
            entry.languages = vec![configuration.default_language];
            entry.styles = configuration.styles;
        }
        Err(error) => entry.availability = VoiceAvailability::Unsupported(error.to_string()),
    }
    Ok(entry)
}
