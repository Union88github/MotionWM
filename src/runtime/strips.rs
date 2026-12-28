//! What strips need besides their motion: pictures of the columns that are cut off at an edge
//! next to another display, and workspaces that come and go.

use super::*;
use crate::model::LayoutMode;
use crate::win32::edge_window::take_click;
use crate::win32::hooks::holds_window;

impl LiveSession {
    /// The windows that one only sees a part of, because they would lie on the next display as
    /// well.
    fn cut_offs(&self) -> Vec<CutOff> {
        let model = self.controller.model();
        let strips = model.strips();
        let hears = !model.is_paused();
        let cut = strips.tiles.iter().filter(|t| strips.is_picture(t.window));
        cut.filter_map(|tile| {
            Some(CutOff {
                window: tile.window,
                hwnd: *self.windows.hwnd_by_win.get(&tile.window)?,
                area: model.monitor_spec(tile.monitor)?.work_rect,
                tile: tile.rect,
                hears,
            })
        })
        .collect()
    }

    /// Shows pictures of them.
    pub(super) fn show_cut_offs(&mut self) {
        let wanted = self.cut_offs();
        let mut tiles = Vec::new();
        if !wanted.is_empty() {
            let mut seen = Vec::new();
            self.controller
                .model()
                .collect_visible_placements(&mut seen);
            let handles = &self.windows.hwnd_by_win;
            tiles.extend(seen.iter().filter_map(|p| handles.get(&p.window)));
        }
        self.renderer.show_cut_offs(&wanted, &tiles);
        self.renderer.cover(&self.controller.model().reaches());
    }

    /// A click on such a picture brings its column in.
    pub(super) fn bring_in_clicked(&mut self, now_ns: u64) {
        if let Some(window) = take_click()
            && self.windows.hwnd_by_win.contains_key(&window)
        {
            self.execute_and_animate(ManagerCommand::FocusWindow { window }, now_ns);
        }
    }

    /// The user presses a mouse button on this window. Its strip waits for the end of that.
    pub(super) fn hold_strip_of(&mut self, window: WindowId) {
        if self.controller.model().is_cut_off(window) {
            self.controller.model_mut().hold_views(true);
        }
    }

    /// The button is up again, so the strip can bring in the whole window.
    pub(super) fn let_strips_go(&mut self, now_ns: u64) {
        let model = self.controller.model();
        if !model.holds_views()
            || model.dragging_window().is_some()
            || self.edge_drag.is_some()
            || self.carried.is_some()
            || holds_window()
            || mouse_pressed()
        {
            return;
        }
        let monitor = model.focused_monitor();
        self.execute_and_animate(ManagerCommand::ScrollStrip { monitor, steps: 0 }, now_ns);
    }

    /// Empty workspaces that the user has left go away once nothing moves any more.
    pub(super) fn tidy_workspaces(&mut self) {
        // The others get new numbers by that, and a click is for the one that was there.
        if self.overview.is_touched() {
            return;
        }
        let model = self.controller.model_mut();
        if !model.is_paused() && model.dragging_window().is_none() && model.tidy_workspaces() {
            self.tell_bars("workspace_updated");
        }
    }

    /// Windows that hang over the edge of a display come back onto it. Without MotionWM, it
    /// would be hard to reach them.
    pub(super) fn bring_back(&mut self) {
        let model = self.controller.model();
        let backend = self.controller.backend();
        let hanging = model.all_windows().filter_map(|w| {
            let mode = model.workspace_layout_mode(w.monitor, w.workspace);
            let is_column = w.mode == WindowMode::Tiling && mode == Some(LayoutMode::Scrolling);
            let handle = w.handle.filter(|_| is_column)?;
            let now = backend.extended_frame_bounds(handle.hwnd)?;
            let place = now.pushed_into(model.monitor_spec(w.monitor)?.work_rect);
            (place != now).then_some((handle, place))
        });
        for (handle, place) in hanging.collect::<Vec<_>>() {
            let _ = self.controller.backend_mut().set_bounds(handle, place);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_session::*;
    use super::*;
    use crate::layout::Direction;
    use crate::model::ColumnChange;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, SendMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP,
    };
    use windows::core::w;

    /// Three columns on the left one of two displays. The last one takes two thirds of it.
    fn strip(test: i32) -> (LiveSession, [App; 3]) {
        let config = "[layout]\nstyle = \"niri\"\nscrolling_direction = \"right\"\n\
                      [motion]\nrenderer = \"hybrid\"\nreflow_or_swap_ms = 40";
        let mut config = MotionConfig::clone(&MotionConfig::from_toml_str(config).unwrap());
        config.appearance.rounded_corners = false;
        let mut session = far_session_with(test, config, 2);
        let area = session.area();
        let place = Rect::new(area.x, area.y, 420, 260);
        let apps = [(); 3].map(|()| App::normal(place));
        for app in &apps {
            assert_eq!(session.opens(app), WindowMode::Tiling);
        }
        session.runs(ManagerCommand::Column(ColumnChange::NextWidth));
        (session, apps)
    }

    impl LiveSession {
        fn runs(&mut self, command: ManagerCommand) {
            let now = self.now();
            assert!(self.execute_and_animate(command, now));
            self.turn_for(200);
        }

        fn focuses(&self) -> isize {
            let window = self.controller.model().focused_window().unwrap();
            self.windows.hwnd_by_win[&window]
        }

        fn hides(&self, app: &App) -> bool {
            let pid = std::process::id();
            let hwnd = app.id();
            !self
                .controller
                .backend()
                .is_revealed(HandleFingerprint { hwnd, pid })
        }
    }

    /// The windows of our own that hear clicks on a part of another one.
    fn pictures(area: Rect) -> Vec<(HWND, Rect)> {
        let class = w!("MotionWM_EdgeWindow");
        let mut all = Vec::new();
        let mut last = None;
        while let Ok(hwnd) = unsafe { FindWindowExW(None, last, class, None) } {
            let rect = Win32Backend::raw_window_rect(hwnd.0 as isize).unwrap();
            if rect.overlaps(area) && Win32Backend::is_shown(hwnd.0 as isize) {
                all.push((hwnd, rect));
            }
            last = Some(hwnd);
        }
        all
    }

    #[test]
    fn a_click_on_the_picture_at_the_edge_brings_the_column_in() {
        let (mut session, [first, second, third]) = strip(20);
        let area = session.area();
        // At the free end, the window itself hangs over the edge.
        assert!(session.hides(&first) && !session.hides(&second));
        assert!(second.rect().x < area.x && second.rect().right() > area.x);
        assert!(pictures(area).is_empty());

        // At the other end is a display.
        session.runs(ManagerCommand::FocusDirection {
            direction: Direction::Left,
        });
        assert_eq!(session.focuses(), second.id());
        assert!(session.hides(&third));
        let shown = pictures(area);
        assert_eq!(shown.len(), 1);
        let (picture, at) = shown[0];
        assert_eq!(at.right(), area.right(), "it ends with its display");
        assert!(at.x >= second.rect().right());
        assert!(area.overlaps(third.rect()), "its window waits here");

        // A click ends where it has begun.
        let mut click = |x: isize| {
            let end = Some(LPARAM(10 << 16 | x & 0xffff));
            unsafe {
                SendMessageW(picture, WM_LBUTTONDOWN, None, None);
                SendMessageW(picture, WM_LBUTTONUP, None, end);
            }
            session.bring_in_clicked(session.now());
            session.turn_for(200);
            session.focuses()
        };
        assert_eq!(click(-10), second.id());
        assert_eq!(click(10), third.id());
        assert!(!session.hides(&third) && pictures(area).is_empty());
        assert!(third.rect().right() <= area.right());

        // Nothing is left of the picture after the end.
        session.runs(ManagerCommand::FocusDirection {
            direction: Direction::Left,
        });
        assert_eq!(pictures(area).len(), 1);
        // During a pause, it could not bring anything in. So clicks go through the picture.
        for left in [0, 1] {
            let now = session.now();
            session.execute_and_animate(ManagerCommand::TogglePause, now);
            session.turn_for(200);
            assert_eq!(pictures(area).len(), left);
        }
        drop(session);
        assert!(pictures(area).is_empty());
    }

    #[test]
    fn windows_that_hang_over_an_edge_come_back_in_the_end() {
        let (mut session, apps) = strip(21);
        let area = session.area();
        assert!(apps[1].rect().x < area.x);
        // They can also be on a workspace that nobody sees.
        let next = |forward| ManagerCommand::StepWorkspace {
            monitor: None,
            forward,
            takes_window: false,
        };
        session.runs(next(true));
        assert!(session.hides(&apps[1]));
        session.controller.emergency_stop_and_restore();
        session.bring_back();
        for app in &apps {
            let rect = app.rect();
            assert!(!session.hides(app));
            assert_eq!(crate::timeline::intersect_rect(rect, area), Some(rect));
        }
    }

    #[test]
    fn a_workspace_that_is_empty_goes_away_once_nothing_moves() {
        let (mut session, _apps) = strip(22);
        let count = |s: &LiveSession| s.controller.model().open_workspace_count(0);
        let go = |workspace| ManagerCommand::SwitchWorkspace {
            monitor: None,
            workspace,
        };
        assert_eq!(count(&session), 2);
        let place = Rect::new(session.area().x, session.area().y, 420, 260);
        session.runs(go(2));
        let second = App::normal(place);
        session.opens(&second);
        session.runs(go(3));
        let third = App::normal(place);
        session.opens(&third);
        assert_eq!(count(&session), 4);
        // Its only window closes. Another one is behind it.
        session.runs(go(2));
        let gone = second.id();
        drop(second);
        session.unmanage_window(gone, false, session.now());
        session.tidy_workspaces();
        assert_eq!(count(&session), 4, "the user is still there");
        session.runs(go(3));
        session.tidy_workspaces();
        assert_eq!(count(&session), 3);
        assert_eq!(session.controller.model().active_workspace(0), Some(2));
        assert_eq!(session.focuses(), third.id());
    }

    #[test]
    fn a_new_window_keeps_the_cut_off_column_on_the_overlay() {
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};

        // Use real display bounds so Explorer's wallpaper exists for `stand_by`,
        // clamping inside the primary work area for narrow (e.g. 1024px CI) screens.
        let (turn, template) = session_of_two();
        let mut displays = template.desktop.displays.clone();
        drop(template);
        let config = "[layout]\nstyle = \"niri\"\nscrolling_direction = \"right\"\n\
                      [motion]\nrenderer = \"hybrid\"\ncompositor_slides = true\n\
                      reflow_or_swap_ms = 40";
        let mut config = MotionConfig::clone(&MotionConfig::from_toml_str(config).unwrap());
        config.appearance.rounded_corners = false;
        if let Some(primary) = inspect_displays(config.gap_config())
            .ok()
            .and_then(|d| d.displays.into_iter().find(|d| d.is_primary))
        {
            let shift = (displays[1].work_rect.right() - primary.work_rect.right()).max(0);
            if shift > 0 {
                for d in &mut displays {
                    let moved = Rect {
                        x: (d.work_rect.x - shift).max(primary.work_rect.x),
                        ..d.work_rect
                    };
                    (d.work_rect, d.monitor_rect) = (moved, moved);
                }
            }
        }
        let mut session = bare(displays, config, rules("tile"));

        let area = session.area();
        let place = Rect::new(area.x, area.y, 200, 260);
        let [_first, second, third] = [(); 3].map(|()| App::normal(place));
        for app in [&_first, &second, &third] {
            assert_eq!(session.opens(app), WindowMode::Tiling);
        }
        session.runs(ManagerCommand::Column(ColumnChange::NextWidth));
        session.runs(ManagerCommand::FocusDirection {
            direction: Direction::Left,
        });
        assert_eq!(session.focuses(), second.id());
        assert!(session.hides(&third));
        assert_eq!(pictures(area).len(), 1);

        let second_id = session.windows.by_hwnd[&second.id()].window_id;
        let third_id = session.windows.by_hwnd[&third.id()].window_id;
        let strips = session.controller.model().strips();
        assert!(strips.is_picture(third_id));
        let third_tile = strips.on(0).find(|t| t.window == third_id).unwrap().rect;

        let attached = |session: &LiveSession, window: WindowId| {
            let ActiveRenderer::Hybrid { compositor, .. } = &session.renderer else {
                panic!("expected hybrid renderer");
            };
            compositor.attached_rect(area, window)
        };
        let is_ready = |session: &LiveSession| {
            let ActiveRenderer::Hybrid { compositor, .. } = &session.renderer else {
                return false;
            };
            compositor.is_ready(area)
        };

        // Cold path: `window_created` builds `stand_by` without a prior `get_ready`.
        assert!(!session.renderer.covers(area));
        assert!(!is_ready(&session));
        let fourth = App::new(place);
        session.window_created(fourth.id(), session.now());
        assert!(session.renderer.covers(area));
        assert_eq!(attached(&session, third_id), Some(third_tile));
        assert_eq!(attached(&session, second_id), Some(second.rect()));
        session.turn_for(500);
        assert!(!session.renderer.covers(area));

        // Reuse path: `get_ready` followed by `window_created` keeps the cut-off tile.
        session.get_ready(session.now());
        assert!(!session.renderer.covers(area));
        assert!(is_ready(&session));
        assert_eq!(attached(&session, third_id), Some(third_tile));
        let fifth = App::new(place);
        session.window_created(fifth.id(), session.now());
        assert!(session.renderer.covers(area));
        assert_eq!(attached(&session, third_id), Some(third_tile));
        session.turn_for(500);
        assert!(!session.renderer.covers(area));

        // Safety: refuse to cover if a cut-off window cannot be attached.
        let ActiveRenderer::Hybrid { compositor, .. } = &mut session.renderer else {
            unreachable!();
        };
        compositor.empty_hidden_stages(u64::MAX);
        assert!(!is_ready(&session));
        unsafe {
            let _ = ShowWindow(HWND(third.id() as *mut _), SW_HIDE);
        }
        let sixth = App::new(place);
        session.window_created(sixth.id(), session.now());
        assert!(!session.renderer.covers(area));
        drop(turn);
    }
}
