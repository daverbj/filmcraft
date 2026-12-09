//! Files the OS asks the app to open (Finder, the Dock, Open With).

use super::FilmcraftApp;

impl FilmcraftApp {
    /// Files the OS asked to open: a project opens as File ▸ Open does (asking first when there
    /// are unsaved changes), the rest is imported.
    pub(super) fn logic_opened_files(&mut self, ctx: &egui::Context) {
        let Some(take) = self.hooks.opened_files.as_mut() else { return };
        let files = take();
        if files.is_empty() {
            return;
        }
        let is_project = |p: &String| filmcraft_project::is_project_file(p);
        let (projects, media): (Vec<String>, Vec<String>) = files.into_iter().partition(is_project);
        if let Some(path) = projects.into_iter().last() {
            let r = match crate::panels::save_prompts::ask_before_open(self, ctx, &path, false) {
                Some(asked) => asked.map(|_| ()),
                None => self.session.execute("file.open", serde_json::json!({"path": path})).map(|_| ()).map_err(|e| e.to_string()),
            };
            if let Err(e) = r {
                self.ui.status = e;
            }
        }
        if !media.is_empty()
            && let Err(e) = self.session.execute("file.import", serde_json::json!({"paths": media}))
        {
            self.ui.status = e.to_string();
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::FilmcraftApp;
    use filmcraft_engine::Session;

    /// A project double-clicked in Finder opens, as File ▸ Open would.
    #[test]
    fn a_project_the_os_asks_to_open_is_opened() {
        let dir = std::env::temp_dir().join(format!("zds-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Show.zsproj").to_string_lossy().into_owned();
        let mut saved = Session::default();
        saved.execute("file.openDemoProject", serde_json::json!({})).unwrap();
        saved.execute("file.saveAs", serde_json::json!({"path": path})).unwrap();

        let ctx = egui::Context::default();
        let mut app = FilmcraftApp::new(Session::default(), &ctx);
        let mut once = Some(vec![path.clone()]);
        app.hooks.opened_files = Some(Box::new(move || once.take().unwrap_or_default()));
        app.logic_opened_files(&ctx);
        assert_eq!(app.session.path.as_deref(), Some(path.as_str()), "{}", app.ui.status);
        let _ = std::fs::remove_dir_all(dir);
    }
}
