use crate::model::fresh_note_uuid;
use serde_json::{Map, Value};

// Studio 2's v153 files contain group UUIDs but omit the editor identities
// used by RVP on projects, notes and references.
const STUDIO_2_VERSION: i64 = 153;

pub(super) fn import(document: &mut Value) {
    visit(document, |kind, fields| {
        if kind != Entity::Group {
            fields.entry("uuid").or_insert_with(|| {
                let id = if kind == Entity::Note {
                    fresh_note_uuid()
                } else {
                    uuid::Uuid::new_v4().to_string()
                };
                id.into()
            });
        }
        if kind == Entity::Reference {
            fields.entry("mute").or_insert(Value::Bool(false));
        }
    });
}

pub(super) fn export(document: &mut Value) {
    let studio_2 = document.get("version").and_then(Value::as_i64) == Some(STUDIO_2_VERSION);
    if studio_2
        && let Some(time) = document.get_mut("time").and_then(Value::as_object_mut)
        && time.get("startTimeSeconds").and_then(Value::as_f64) == Some(0.0)
    {
        time.remove("startTimeSeconds");
    }
    visit(document, |kind, fields| {
        if kind == Entity::Group {
            if fields
                .get("pitchControls")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
            {
                fields.remove("pitchControls");
            }
        } else if studio_2 {
            fields.remove("uuid");
            if kind == Entity::Reference && fields.get("mute") == Some(&Value::Bool(false)) {
                fields.remove("mute");
            }
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entity {
    Project,
    Group,
    Note,
    Reference,
}

fn visit(document: &mut Value, mut fields: impl FnMut(Entity, &mut Map<String, Value>)) {
    let Some(project) = document.as_object_mut() else {
        return;
    };
    fields(Entity::Project, project);
    for group in objects(project.get_mut("library")) {
        visit_group(group, &mut fields);
    }
    for track in objects(project.get_mut("tracks")) {
        if let Some(group) = track.get_mut("mainGroup").and_then(Value::as_object_mut) {
            visit_group(group, &mut fields);
        }
        if let Some(reference) = track.get_mut("mainRef").and_then(Value::as_object_mut) {
            fields(Entity::Reference, reference);
        }
        for reference in objects(track.get_mut("groups")) {
            fields(Entity::Reference, reference);
        }
    }
}

fn visit_group(
    group: &mut Map<String, Value>,
    fields: &mut impl FnMut(Entity, &mut Map<String, Value>),
) {
    fields(Entity::Group, group);
    for note in objects(group.get_mut("notes")) {
        fields(Entity::Note, note);
    }
}

fn objects(value: Option<&mut Value>) -> impl Iterator<Item = &mut Map<String, Value>> {
    value
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
}
