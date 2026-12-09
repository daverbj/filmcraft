//! UI widget modules.

pub mod color_picker;

/// Give `response` an accessible name when its widget has none of its own (a painted button).
pub fn accessible_name(response: egui::Response, name: impl Into<String>) -> egui::Response {
    let name = name.into();
    if response.ctx.has_accesskit_node(response.id) {
        response.ctx.accesskit_node_builder(response.id, |node| {
            if node.label().is_none_or(|label| label.trim().is_empty()) {
                node.set_label(name);
            }
        });
    }
    response
}
