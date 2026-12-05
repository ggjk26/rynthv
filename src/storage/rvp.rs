use crate::model::Project;
use serde::{Deserialize, Serialize};

const FORMAT: &str = "rynthv-project";
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Document<T> {
    format: String,
    version: u32,
    project: T,
}

pub(super) fn decode(bytes: &[u8]) -> Result<Project, String> {
    let document: Document<Project> =
        serde_json::from_slice(bytes).map_err(|error| format!("RVP 解析失败：{error}"))?;
    if document.format != FORMAT || document.version != VERSION {
        return Err(format!(
            "不支持的 RVP 格式或版本：{} {}",
            document.format, document.version
        ));
    }
    Ok(document.project)
}

pub(super) fn encode(project: &Project) -> Result<Vec<u8>, String> {
    serde_json::to_vec_pretty(&Document {
        format: FORMAT.into(),
        version: VERSION,
        project,
    })
    .map_err(|error| format!("RVP 序列化失败：{error}"))
}
