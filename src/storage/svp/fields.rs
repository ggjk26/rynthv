use crate::model::{QUARTER, TrackColor, fresh_note_uuid};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

// Studio 2's v153 files contain group UUIDs but omit the editor identities
// used by RVP on projects, notes and references.
const STUDIO_2_VERSION: i64 = 153;

pub(super) fn import(document: &mut Value) -> Result<(), String> {
    normalize_references(document)?;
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
    Ok(())
}

/// SVP may omit the visible bounds of an untrimmed reference. Normalize
/// only absent fields, before deserializing the stricter native project.
/// Never overwrite an explicit crop, offset, mute or database selector.
fn normalize_references(document: &mut Value) -> Result<(), String> {
    let Some(project) = document.as_object_mut() else {
        return Ok(());
    };
    let mut extents = BTreeMap::new();
    for group in project.get("library").and_then(Value::as_array).into_iter().flatten()
        .chain(project.get("tracks").and_then(Value::as_array).into_iter().flatten()
            .filter_map(|track| track.get("mainGroup")))
    {
        if let Some(id) = group.get("uuid").and_then(Value::as_str) {
            let mut first = 0_i64;
            let mut last = 0_i64;
            for note in group.get("notes").and_then(Value::as_array).into_iter().flatten() {
                if let (Some(onset), Some(duration)) = (
                    note.get("onset").and_then(Value::as_i64),
                    note.get("duration").and_then(Value::as_i64),
                ) {
                    let end = onset.checked_add(duration)
                        .ok_or_else(|| format!("音符组 {id} 的音符时间溢出"))?;
                    first = first.min(onset);
                    last = last.max(end);
                }
            }
            extents.insert(id.to_owned(), (first, last));
        }
    }
    for (index, track) in objects(project.get_mut("tracks")).enumerate() {
        track.entry("dispOrder").or_insert_with(|| Value::from(index as i64));
        if !track.contains_key("dispColor") {
            track.insert("dispColor".into(), serde_json::to_value(TrackColor::default())
                .map_err(|error| error.to_string())?);
        }
        let main_id = track.get("mainGroup").and_then(|group| group.get("uuid")).cloned();
        if let Some(reference) = track.get_mut("mainRef").and_then(Value::as_object_mut) {
            if let Some(id) = main_id {
                reference.entry("groupID").or_insert(id);
            }
            normalize_reference(reference, true, &extents)
                .map_err(|error| format!("tracks[{index}].mainRef: {error}"))?;
        }
        for (group_index, reference) in objects(track.get_mut("groups")).enumerate() {
            normalize_reference(reference, false, &extents)
                .map_err(|error| format!("tracks[{index}].groups[{group_index}]: {error}"))?;
        }
    }
    Ok(())
}

fn normalize_reference(
    reference: &mut Map<String, Value>,
    main: bool,
    extents: &BTreeMap<String, (i64, i64)>,
) -> Result<(), String> {
    reference.entry("blickOffset").or_insert(Value::from(0));
    reference.entry("pitchOffset").or_insert(Value::from(0));
    reference.entry("database").or_insert_with(|| Value::Object(Map::new()));
    // Invalid explicit fields are left for serde / native validation.
    let offset = reference.get("blickOffset").and_then(Value::as_i64).unwrap_or(0);
    let extent = reference.get("groupID").and_then(Value::as_str)
        .and_then(|id| extents.get(id)).copied();
    if !reference.contains_key("blickAbsoluteBegin") {
        let begin = if main {
            0
        } else {
            offset.checked_add(extent.map_or(0, |(first, _)| first))
                .ok_or("音符组起点溢出")?.max(0)
        };
        reference.insert("blickAbsoluteBegin".into(), Value::from(begin));
    }
    if !reference.contains_key("blickAbsoluteEnd") {
        let end = if main {
            // The main reference has no explicit right-hand crop.
            -1
        } else {
            // Library references need a finite editable interval. Keep
            // all notes and use one beat for a genuinely empty interval.
            let begin = reference.get("blickAbsoluteBegin")
                .and_then(Value::as_i64).unwrap_or(0);
            let natural_end = offset.checked_add(extent.map_or(0, |(_, last)| last))
                .ok_or("音符组终点溢出")?;
            if natural_end > begin {
                natural_end
            } else {
                begin.checked_add(QUARTER).ok_or("空音符组终点溢出")?
            }
        };
        reference.insert("blickAbsoluteEnd".into(), Value::from(end));
    }
    Ok(())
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
