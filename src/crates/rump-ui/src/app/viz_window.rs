use super::toolbar::render_visualizer;
use super::*;

impl RumpApp {
    pub(super) fn viz_window(&mut self, ctx: &egui::Context) {
        if !self.show_viz_window {
            return;
        }
        let viewport_id = egui::ViewportId::from_hash_of("rump_viz_window_viewport");
        let builder = egui::ViewportBuilder::default()
            .with_title(tr(self.language(), "Rump Visualizer"))
            .with_app_id("rump-visualizer")
            .with_icon(Arc::new(crate::brand::window_icon()))
            .with_inner_size([720.0, 405.0])
            .with_min_inner_size([240.0, 120.0]);
        let close_requested = ctx.show_viewport_immediate(viewport_id, builder, |ui, class| {
            let close_requested = ui.input(|input| input.viewport().close_requested());
            match class {
                egui::ViewportClass::EmbeddedWindow => {
                    egui::Frame::new()
                        .inner_margin(10.0)
                        .show(ui, |ui| self.viz_window_ui(ui));
                }
                _ => {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new().fill(Color32::BLACK).inner_margin(0))
                        .show(ui, |ui| self.viz_window_ui(ui));
                }
            }
            close_requested
        });
        if close_requested {
            self.show_viz_window = false;
            self.persist_windows();
        }
    }

    fn viz_window_ui(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        let fullscreen = ui
            .input(|input| input.viewport().fullscreen)
            .unwrap_or(false);
        if ui.input(|input| input.key_pressed(egui::Key::F11))
            || (fullscreen && ui.input(|input| input.key_pressed(egui::Key::Escape)))
        {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        }
        let size = ui.available_size();
        let settings = self.viz_settings.clone();
        let fps = self.ui_state.visualizer.fps_window;
        let language = self.language();
        let (inner, painter) = render_visualizer(
            ui,
            size,
            &settings,
            &self.viz,
            &mut self.viz_window_anim,
            fps,
            language,
        );
        let scale = ((inner.width() / 330.0) * (inner.height() / 112.0))
            .max(0.0)
            .sqrt()
            .clamp(1.0, 6.0)
            * 0.5;
        self.lyrics_overlay_ui(ui, &painter, inner, scale);
    }
}
