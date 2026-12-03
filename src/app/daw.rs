//! DAW editor companion: same App, private workspace, atomic snapshots.
use super::App;
use std::{path::PathBuf,time::{Duration,Instant}};

pub struct DawEditor {
    pub root: PathBuf,
    pub mode: String,
    last_revision: Option<u64>,
    pub blocked: bool,
    last_write: Instant,
}

impl DawEditor {
    pub fn new(root: PathBuf, mode: String) -> Self {
        Self {root, mode, last_revision: None, blocked: false, last_write: Instant::now()}
    }
    pub fn publish(&mut self, project: &crate::model::Project, revision: u64, force: bool) -> Result<(),String> {
        if self.blocked {return Err("Cannot overwrite a project that failed to load; open a valid project or create a new one.".into());}
        if !force && (self.last_revision==Some(revision)||self.last_write.elapsed()<Duration::from_millis(250)) {return Ok(());}
        self.last_write=Instant::now();
        let (rvp,svp)=crate::storage::encode_host_project(project)?;
        let mut state=Vec::with_capacity(8+rvp.len()+svp.len());
        state.extend_from_slice(&(rvp.len() as u32).to_le_bytes());
        state.extend_from_slice(&rvp);
        state.extend_from_slice(&(svp.len() as u32).to_le_bytes());
        state.extend_from_slice(&svp);
        // Render helper reads native project; host saves a coherent paired snapshot.
        let target=self.root.join("host-state.bin");
        if std::fs::read(&target).ok().as_deref()!=Some(state.as_slice()) || !self.root.join("project.rvp").is_file() {
            crate::storage::atomic_write(&self.root.join("project.rvp"),&rvp)?;
            crate::storage::atomic_write(&target,&state)?;
        }
        self.last_revision=Some(revision);
        Ok(())
    }
}
impl App {
    pub fn enable_daw(&mut self, root: PathBuf, mode: String) {
        let mut daw=DawEditor::new(root,mode);
        daw.blocked=daw.root.join("project.rvp").is_file() && self.path.is_none();
        self.daw=Some(daw);
        self.path=None; // scratch project is not a user-owned external file
        if !self.daw.as_ref().is_some_and(|d|d.blocked) {self.publish_daw(true);}
    }
    pub(super) fn publish_daw(&mut self,force:bool)->bool {
        let Some(daw)=self.daw.as_mut() else{return true;};
        match daw.publish(&self.editor.project,self.editor.revision,force) {
            Ok(())=>true,
            Err(error)=>{self.error=Some(error);false}
        }
    }
    pub(super) fn poll_daw(&mut self,ctx:&eframe::egui::Context) {
        let Some(daw)=self.daw.as_ref() else{return;};
        let root=daw.root.clone();
        let blocked=daw.blocked;
        ctx.request_repaint_after(Duration::from_millis(100));
        if root.join("close.request").is_file() {
            self.finish_project_edits();
            if self.publish_daw(true) {
                self.allow_close=true;
                ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
            }
            return;
        }
        if root.join("flush.request").is_file() {
            self.finish_project_edits();
            if self.publish_daw(true) {
                let _=std::fs::remove_file(root.join("flush.request"));
            }
        } else if !blocked && !self.editor.is_editing() {
            self.publish_daw(false);
        }
    }
}
