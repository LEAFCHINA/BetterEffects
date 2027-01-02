//! Toolbar unread/alert badge helper for the collaborator faces cluster.

use egui::{Align2, Color32, Rect, Stroke, Vec2, pos2};

use crate::resource::RaidUi;

/// Paint a crisp unread/alert dot (and count when non-zero) on the top-right
/// corner of the collaborator toolbar cluster.
pub fn paint_faces_badge(ui: &egui::Ui, rect: Rect, raid: Option<&RaidUi>) {
    let Some(raid) = raid else {
        return;
    };
    let (count, urgent) = raid.read_state(|s| {
        let count = s.total_badge_count();
        let urgent = s.active_ready_check.is_some()
            || s.active_summon.is_some()
            || !s.plugin_report.required_missing.is_empty();
        (count, urgent)
    });
    if count == 0 && !urgent {
        return;
    }

    let painter = ui.painter();
    let fill = if urgent {
        Color32::from_rgb(235, 92, 82)
    } else {
        Color32::from_rgb(64, 150, 243)
    };
    let outline = Stroke::new(1.2, Color32::from_rgb(20, 20, 22));
    if count == 0 {
        let center = pos2(rect.right() - 2.0, rect.top() + 2.0);
        painter.circle_filled(center, 4.0, fill);
        painter.circle_stroke(center, 4.0, outline);
        return;
    }

    let label = if count > 9 {
        "9+".to_owned()
    } else {
        count.to_string()
    };
    let font = egui::FontId::proportional(9.5);
    let galley = painter.layout_no_wrap(label.clone(), font.clone(), Color32::WHITE);
    let size = Vec2::new((galley.size().x + 6.0).max(14.0), 14.0);
    let badge = Rect::from_center_size(pos2(rect.right() - 2.0, rect.top() + 3.0), size);
    painter.rect_filled(badge, 7.0, fill);
    painter.rect_stroke(badge, 7.0, outline, egui::StrokeKind::Outside);
    painter.text(
        badge.center(),
        Align2::CENTER_CENTER,
        label,
        font,
        Color32::WHITE,
    );
}
