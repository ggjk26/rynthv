use crate::{
    model::{Project, Track},
    platform, storage,
};

pub(super) const TITLE: &str = "アフター・フレーバー";

pub(crate) fn assign(track: &mut Track) {
    if platform::android_starter().is_none() || track.is_instrumental() {
        return;
    }
    for reference in std::iter::once(&mut track.main_ref).chain(&mut track.groups) {
        let db = &mut reference.database;
        db["name"] = "Luo Tianyi".into();
        db["id"] = "sv1:Luo-Tianyi-Bundled".into();
        // Use the metadata embedded in voice.nofs when resolving the bank.
        db["version"] = "-2".into();
        for key in ["language", "phoneset", "backendType"] {
            db[key] = "".into();
        }
    }
}

pub(super) fn blank() -> Project {
    let mut project = Project::default();
    for track in &mut project.tracks {
        assign(track);
    }
    project
}

pub(super) fn has_example() -> bool {
    platform::android_starter().is_some_and(|root| root.join("example.svp").is_file())
}

pub(super) fn example() -> Result<Project, String> {
    let root = platform::android_starter().ok_or("未安装示例工程")?;
    let mut project = storage::load(&root.join("example.svp"))?;
    for track in &mut project.tracks {
        assign(track);
    }
    Ok(project)
}
