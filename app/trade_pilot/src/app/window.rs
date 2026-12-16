//! The window at the start: as large as the pages need to be seen in full, but never larger than the monitor it opens on, and in
//! the middle of that monitor (`NativeOptions::centered` places it there; this keeps it there when it has to get smaller).

use eframe::egui;

/// The inner size in which every page is seen in full, the dashboard with its trades and planned tasks included.
pub const WINDOW_SIZE: [f32; 2] = [1600.0, 900.0];

/// The smallest inner size the window can be given; below it the dashboard's fixed-width row has no room.
pub const MIN_WINDOW_SIZE: [f32; 2] = [1100.0, 700.0];

/// Room left free on the monitor for the taskbar and a little margin.
const MONITOR_MARGIN: egui::Vec2 = egui::vec2(16.0, 64.0);

/// The inner size for a monitor of `monitor` points when title bar and borders take `frame`: `WINDOW_SIZE`, made smaller to fit,
/// but not below `MIN_WINDOW_SIZE`.
pub(super) fn fitted_size(monitor: egui::Vec2, frame: egui::Vec2) -> egui::Vec2 {
    let wanted = egui::Vec2::from(WINDOW_SIZE);
    let room = monitor - frame - MONITOR_MARGIN;
    wanted.min(room).max(egui::Vec2::from(MIN_WINDOW_SIZE))
}

/// Once the monitor and the window are known (the first frames), the window is made smaller where the monitor is smaller than
/// `WINDOW_SIZE` needs, around the same centre.
pub(super) fn fit_window_to_monitor(ctx: &egui::Context) {
    let done = egui::Id::new("window_fitted_to_monitor");
    if ctx.data(|data| data.get_temp::<bool>(done)).unwrap_or(false) {
        return;
    }
    let (monitor, inner, outer) = ctx.input(|input| {
        let viewport = input.viewport();
        (viewport.monitor_size, viewport.inner_rect, viewport.outer_rect)
    });
    let (Some(monitor), Some(inner), Some(outer)) = (monitor, inner, outer) else {
        return;
    };
    ctx.data_mut(|data| data.insert_temp(done, true));
    let frame = outer.size() - inner.size();
    let size = fitted_size(monitor, frame);
    if size == inner.size() {
        return;
    }
    let position = outer.center() - (size + frame) / 2.0;
    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(position));
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: egui::Vec2 = egui::vec2(2.0, 32.0);

    #[test]
    fn a_large_monitor_gets_the_full_size() {
        assert_eq!(fitted_size(egui::vec2(2560.0, 1440.0), FRAME), egui::Vec2::from(WINDOW_SIZE));
        assert_eq!(fitted_size(egui::vec2(1920.0, 1080.0), FRAME), egui::Vec2::from(WINDOW_SIZE));
    }

    #[test]
    fn a_smaller_monitor_gets_a_window_that_fits_on_it() {
        // 1920 x 1080 at 125 % scaling.
        assert_eq!(fitted_size(egui::vec2(1536.0, 864.0), FRAME), egui::vec2(1518.0, 768.0));
    }

    #[test]
    fn the_window_never_gets_smaller_than_its_minimum() {
        assert_eq!(fitted_size(egui::vec2(1024.0, 600.0), FRAME), egui::Vec2::from(MIN_WINDOW_SIZE));
    }
}
