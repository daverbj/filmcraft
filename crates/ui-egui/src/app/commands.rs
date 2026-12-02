use super::{FilmcraftApp, menus};
#[cfg(test)]
use filmcraft_engine::Session;
#[cfg(test)]
use serde_json::json;

impl FilmcraftApp {
    // ---------------------------------------------------------------- input

    /// Sends the menu tree to the native menu bar when it changed, so its items show the same
    /// labels, shortcuts and enablement as the in-window menus (Undo with nothing to undo is
    /// disabled). The items a focused text field takes stay enabled while one has the keyboard.
    /// Without a native menu bar this does nothing.
    pub(super) fn sync_native_menu(&mut self, ctx: &egui::Context) {
        if self.hooks.menu_changed.is_none() {
            return;
        }
        let mut items = menus::menu_items(self);
        if menus::text_field_window(ctx).is_some() {
            for it in items.iter_mut().filter(|it| menus::edits_text(&it.id)) {
                it.enabled = true;
            }
        } else if self.ui.gfx_edit.is_some() {
            // a graphic's text: its Copy, Cut, Paste and Select All, whatever the project allows (#1953)
            for it in items.iter_mut().filter(|it| menus::edits_graphic_text(&it.id)) {
                it.enabled = true;
            }
        }
        if items == self.menu_sent {
            return;
        }
        if let Some(hook) = self.hooks.menu_changed.as_mut() {
            hook(&items);
        }
        self.menu_sent = items;
    }
}

impl FilmcraftApp {
    /// Files the OS asked to open (Finder, the Dock, Open With): a project opens as File ▸ Open does
    /// (asking first when there are unsaved changes), the rest is imported.
    pub(super) fn logic_opened_files(&mut self) {
        let Some(take) = self.hooks.opened_files.as_mut() else { return };
        let files = take();
        if files.is_empty() {
            return;
        }
        let is_project = |p: &String| filmcraft_project::is_project_file(p);
        let (projects, media): (Vec<String>, Vec<String>) = files.into_iter().partition(is_project);
        if let Some(path) = projects.into_iter().last() {
            let r = match crate::panels::clip_dialogs::ask_before_open(self, &path) {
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
    }

    /// Drain native menu/control command ids, preserving the control-only Quit exception.
    pub(super) fn logic_command_inbox(&mut self, ctx: &egui::Context) {
        if let Some(rx) = self.command_inbox.take() {
            while let Ok(id) = rx.try_recv() {
                // control-only mode ignores native menu commands, but Quit stays available (#1943)
                if self.control_input_only && id != "app.quit" {
                    continue;
                }
                if let Err(e) = menus::activate_native(self, ctx, &id) {
                    self.ui.status = e;
                }
            }
            self.command_inbox = Some(rx);
        }
    }
}

#[cfg(test)]
mod native_menu_tests {
    use super::*;

    /// A project double-clicked in Finder opens, as File ▸ Open would.
    #[test]
    fn a_project_the_os_asks_to_open_is_opened() {
        let dir = std::env::temp_dir().join(format!("zds-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Show.fcproj").to_string_lossy().into_owned();
        let mut saved = Session::default();
        saved.execute("file.openDemoProject", serde_json::json!({})).unwrap();
        saved.execute("file.saveAs", serde_json::json!({"path": path})).unwrap();

        let mut app = FilmcraftApp::new(Session::default());
        let mut once = Some(vec![path.clone()]);
        app.hooks.opened_files = Some(Box::new(move || once.take().unwrap_or_default()));
        app.logic_opened_files();
        assert_eq!(app.session.path.as_deref(), Some(path.as_str()), "{}", app.ui.status);
        let _ = std::fs::remove_dir_all(dir);
    }
    use std::cell::RefCell;
    use std::rc::Rc;

    fn enabled(items: &[menus::MenuItem], id: &str) -> Option<bool> {
        items.iter().find(|it| it.id == id).map(|it| it.enabled)
    }

    /// The native menu bar (macOS) gets the menu tree whenever it changes, so Edit ▸ Undo and Redo
    /// follow the history instead of staying enabled (#902).
    #[test]
    fn native_menu_follows_undo_and_redo_availability() {
        let sent: Rc<RefCell<Vec<Vec<menus::MenuItem>>>> = Rc::default();
        let mut app = FilmcraftApp::new(Session::default());
        let sink = sent.clone();
        app.hooks.menu_changed = Some(Box::new(move |items: &[menus::MenuItem]| sink.borrow_mut().push(items.to_vec())));
        let ctx = egui::Context::default();

        app.sync_native_menu(&ctx);
        let last = |sent: &Rc<RefCell<Vec<Vec<menus::MenuItem>>>>, id: &str| sent.borrow().last().and_then(|items| enabled(items, id));
        assert_eq!(last(&sent, "edit.undo"), Some(false), "nothing to undo in an empty project");
        assert_eq!(last(&sent, "edit.redo"), Some(false), "nothing to redo in an empty project");
        assert_eq!(last(&sent, "file.newProject"), Some(true));

        app.sync_native_menu(&ctx);
        assert_eq!(sent.borrow().len(), 1, "an unchanged menu is not sent again");

        app.session.execute("file.newSequence", json!({"width":16,"height":16})).unwrap();
        app.sync_native_menu(&ctx);
        assert_eq!(last(&sent, "edit.undo"), Some(true), "an edit can be undone");
        assert_eq!(last(&sent, "edit.redo"), Some(false));

        app.session.execute("edit.undo", json!({})).unwrap();
        app.sync_native_menu(&ctx);
        assert_eq!(last(&sent, "edit.undo"), Some(false));
        assert_eq!(last(&sent, "edit.redo"), Some(true), "the undone edit can be redone");
    }

    /// #1953: AppKit does not send a disabled item's command, so while a graphic's text is edited
    /// its Copy, Cut, Paste and Select All stay enabled with no clip selected or copied; Undo stays
    /// the project's.
    #[test]
    fn native_edit_items_stay_enabled_while_a_graphic_text_is_edited() {
        let sent: Rc<RefCell<Vec<Vec<menus::MenuItem>>>> = Rc::default();
        let mut app = FilmcraftApp::new(Session::default());
        let sink = sent.clone();
        app.hooks.menu_changed = Some(Box::new(move |items: &[menus::MenuItem]| sink.borrow_mut().push(items.to_vec())));
        let ctx = egui::Context::default();
        let last = |sent: &Rc<RefCell<Vec<Vec<menus::MenuItem>>>>, id: &str| sent.borrow().last().and_then(|items| enabled(items, id));
        app.sync_native_menu(&ctx);
        assert_eq!(last(&sent, "edit.copy"), Some(false), "nothing selected to copy");
        app.ui.gfx_edit = Some(crate::state::GfxEdit::default());
        app.sync_native_menu(&ctx);
        for id in ["edit.copy", "edit.cut", "edit.paste", "edit.selectAll"] {
            assert_eq!(last(&sent, id), Some(true), "{id} while a graphic's text is edited");
        }
        assert_eq!(last(&sent, "edit.undo"), Some(false), "Undo stays the project's");
    }
}
