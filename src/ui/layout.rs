use crate::app::FocusPanel;
use ratatui::layout::{Constraint, Layout, Rect};

/// Width of the side column (Status, then Types or Filters)
pub const SIDE_WIDTH: u16 = 32;
/// Below this terminal width, Details only shows when focused (in the list's place)
const THREE_COLUMNS_MIN: u16 = 100;
/// Below this terminal width, only the focused panel shows
const SIDE_COLUMN_MIN: u16 = 70;

/// Areas of the screen; a panel that doesn't fit is `None`
pub struct AppLayout {
    pub tab_bar: Rect,
    pub status: Option<Rect>,
    pub side: Option<Rect>,
    pub list: Option<Rect>,
    pub details: Option<Rect>,
    pub footer: Rect,
}

/// Lay out the screen: whatever doesn't fit is hidden, and the focused panel
/// always shows (in the list's place if needed).
/// Without a side panel (`has_side_panel` false), Status takes the whole column.
pub fn build(area: Rect, focus: FocusPanel, status_height: u16, has_side_panel: bool) -> AppLayout {
    let [tab_bar, main, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(area);
    let mut layout = AppLayout {
        tab_bar,
        status: None,
        side: None,
        list: None,
        details: None,
        footer,
    };

    if area.width < SIDE_COLUMN_MIN {
        match focus {
            FocusPanel::Side if has_side_panel => {
                side_column(&mut layout, main, status_height, has_side_panel)
            }
            FocusPanel::Details => layout.details = Some(main),
            _ => layout.list = Some(main),
        }
        return layout;
    }

    let [column, rest] =
        Layout::horizontal([Constraint::Length(SIDE_WIDTH), Constraint::Fill(1)]).areas(main);
    side_column(&mut layout, column, status_height, has_side_panel);
    if area.width < THREE_COLUMNS_MIN {
        if focus == FocusPanel::Details {
            layout.details = Some(rest);
        } else {
            layout.list = Some(rest);
        }
    } else {
        let [list, details] =
            Layout::horizontal([Constraint::Percentage(55), Constraint::Fill(1)]).areas(rest);
        layout.list = Some(list);
        layout.details = Some(details);
    }
    layout
}

/// Status on top (its own height), the side panel below it
fn side_column(layout: &mut AppLayout, area: Rect, status_height: u16, has_side_panel: bool) {
    if has_side_panel {
        let [status, side] =
            Layout::vertical([Constraint::Length(status_height), Constraint::Fill(1)]).areas(area);
        layout.status = Some(status);
        layout.side = Some(side);
    } else {
        layout.status = Some(area);
    }
}
