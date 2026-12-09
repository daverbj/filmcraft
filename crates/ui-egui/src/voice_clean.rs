//! Clean Voice's one-time model download: the dialog that asks first (size, source, licence), shown
//! whenever `audio.cleanVoice` is waiting for the answer (from the menu or from Retouch Studio's
//! agent). Allowing it downloads the model and starts the cleaning.

use egui::vec2;
use filmcraft_engine::voice_clean as vc;
use serde_json::json;

use crate::FilmcraftApp;
use crate::panels::zorg_studio::kit::{self, Pal};

pub fn dialog(app: &mut FilmcraftApp, ctx: &egui::Context) {
    if vc::pending_ask(&app.session).is_none() {
        return;
    }
    let pal = Pal::new(&app.tokens());
    let mut answer: Option<bool> = None;
    let modal = egui::Modal::new(egui::Id::unique("voice-clean-download")).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        ui.label(egui::RichText::new("Download the Clean Voice model?").color(pal.text).size(15.0).strong());
        ui.add(
            egui::Label::new(
                egui::RichText::new(
                    "Clean Voice removes background noise from speech on this computer: nothing is uploaded and it is free. \
                     It needs a one-time download of its model.",
                )
                .color(pal.dim)
                .size(11.5),
            )
            .wrap(),
        );
        for (k, v) in [
            ("Model", vc::MODEL_NAME.to_string()),
            ("Size", format!("{} MB", vc::MODEL_SIZE_MB)),
            ("Source", vc::MODEL_SOURCE.to_string()),
            ("Licence", vc::MODEL_LICENSE.to_string()),
        ] {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(k).color(pal.faint).size(11.0));
                ui.add(egui::Label::new(egui::RichText::new(v).color(pal.text).size(11.0)).wrap());
            });
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let yes = ui.button("Download and clean");
            kit::a11y(&yes, egui::Role::Button, true, "Download and clean");
            app.auto.add("voiceClean.download", yes.rect, "Download and clean");
            if yes.clicked() {
                answer = Some(true);
            }
            let no = ui.button("Not now");
            kit::a11y(&no, egui::Role::Button, true, "Not now");
            app.auto.add("voiceClean.cancel", no.rect, "Not now");
            if no.clicked() {
                answer = Some(false);
            }
        });
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(false);
    }
    if let Some(allow) = answer {
        match app.session.execute("audio.cleanVoiceAnswer", json!({"allow": allow})) {
            Ok(_) if allow => app.ui.status = "Downloading the Clean Voice model, then cleaning…".into(),
            Ok(_) => app.ui.status = "Clean Voice: not downloaded".into(),
            Err(e) => app.ui.status = format!("Clean Voice: {e}"),
        }
    }
}
