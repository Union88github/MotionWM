//! Live GNOME-style App Switcher runtime integration (Hybrid DComp + Native layered fallback).

use super::*;
use crate::config::{SwitcherScope, parse_hex_rgb};
use crate::input::SwitcherHold;
use crate::switcher::{SwitcherHit, SwitcherLayout, SwitcherModel};
use crate::win32::overlay_paint::{IconCache, paint_switcher_surface};
use crate::win32::switcher_overlay::{SwitcherLayeredOverlay, take_switcher_clicks};

#[derive(Default)]
pub(super) struct SwitcherRuntime {
    model: Option<SwitcherModel>,
    layout: Option<SwitcherLayout>,
    monitor_work: Rect,
    dpi: u32,
    layered: SwitcherLayeredOverlay,
    icons: IconCache,
}

impl SwitcherRuntime {
    pub(super) fn is_open(&self) -> bool {
        self.model.is_some()
    }
}

impl LiveSession {
    fn switcher_accent_rgb(&self) -> [u8; 3] {
        self.config
            .appearance
            .active_border_hex(true, false)
            .and_then(parse_hex_rgb)
            .or_else(|| parse_hex_rgb(&self.config.appearance.focused_border_hex))
            .unwrap_or([0x89, 0xB4, 0xFA])
    }

    /// Opens the live App Switcher (if closed) and steps selection forward or backward.
    pub(super) fn switcher_step(
        &mut self,
        reverse: bool,
        scope_override: Option<SwitcherScope>,
        from_ipc: bool,
    ) {
        if self.controller.model().is_paused()
            || self.controller.model().dragging_window().is_some()
        {
            KeyboardHookGuard::set_switcher_active(None);
            return;
        }
        self.cancel_jump();
        if self.overview.is_open() {
            self.leave_overview();
        }

        if let Some(model) = self.switcher.model.as_mut() {
            model.step(reverse);
            self.render_switcher();
            return;
        }

        let scope = scope_override.unwrap_or(self.config.switcher.scope);
        let wm = self.controller.model();
        let focused_mon = wm.focused_monitor();
        let Some(spec) = wm.monitor_spec(focused_mon) else {
            KeyboardHookGuard::set_switcher_active(None);
            return;
        };
        let mut switcher_model = SwitcherModel::build(
            wm,
            scope,
            self.config.switcher.show_minimized,
            self.config.switcher.max_visible_cards,
            |id| {
                let meta = self.windows.get(id)?;
                Some((
                    meta.fingerprint.hwnd,
                    meta.bar_meta.process_name.clone(),
                    meta.bar_meta.title.clone(),
                ))
            },
        );
        if switcher_model.is_empty() {
            KeyboardHookGuard::set_switcher_active(None);
            return;
        }
        let backend = self.controller.backend();
        switcher_model.set_window_sizes(|hwnd| {
            let rect = backend
                .extended_frame_bounds(hwnd)
                .or_else(|| Win32Backend::raw_window_rect(hwnd))?;
            Some((rect.width, rect.height))
        });
        if switcher_model.len() >= 2 {
            switcher_model.step(reverse);
        }
        self.switcher.monitor_work = spec.work_rect;
        self.switcher.dpi = spec.dpi;
        self.switcher.model = Some(switcher_model);
        if from_ipc {
            KeyboardHookGuard::set_switcher_active(Some(SwitcherHold::Free));
        }
        let _ = take_switcher_clicks();
        self.render_switcher();
    }

    pub(super) fn switcher_step_instance(&mut self, reverse: bool) {
        let Some(model) = self.switcher.model.as_mut() else {
            return;
        };
        if model.step_instance(reverse) {
            self.render_switcher();
        }
    }

    pub(super) fn switcher_commit(&mut self, now_ns: u64) {
        let target = self
            .switcher
            .model
            .as_ref()
            .and_then(SwitcherModel::selected_entry)
            .map(|e| (e.window, e.hwnd, e.is_minimized));
        self.cancel_switcher();
        let Some((window, hwnd, is_minimized)) = target else {
            return;
        };
        if is_minimized {
            use windows::Win32::UI::WindowsAndMessaging::{SW_RESTORE, ShowWindowAsync};
            let _ = unsafe { ShowWindowAsync(HWND(hwnd as *mut _), SW_RESTORE) };
        }
        self.execute_and_animate(ManagerCommand::FocusWindow { window }, now_ns);
    }

    pub(super) fn cancel_switcher(&mut self) {
        self.switcher.model = None;
        self.switcher.layout = None;
        self.renderer.hide_switcher();
        self.switcher.layered.hide();
        KeyboardHookGuard::set_switcher_active(None);
        let _ = take_switcher_clicks();
    }

    fn render_switcher(&mut self) {
        let Some(model) = self.switcher.model.clone() else {
            self.renderer.hide_switcher();
            self.switcher.layered.hide();
            return;
        };
        let want_thumbs = self.config.switcher.show_thumbnails;
        let accent = self.switcher_accent_rgb();
        let dark = !self.config.appearance.windows_light_theme;
        let dpi = self.switcher.dpi;
        let work = self.switcher.monitor_work;

        let dcomp_layout = SwitcherLayout::compute(work, dpi, &model, want_thumbs);
        let used_dcomp = self.renderer.show_switcher(
            &dcomp_layout,
            &model,
            dpi,
            want_thumbs,
            accent,
            dark,
            &mut self.switcher.icons,
        );
        if used_dcomp {
            self.switcher.layered.hide();
            self.switcher.layout = Some(dcomp_layout);
        } else {
            // Native fallback: compact card layout (no DWM live thumbnails).
            let native_layout = SwitcherLayout::compute(work, dpi, &model, false);
            let pixels = paint_switcher_surface(
                &native_layout,
                &model,
                dpi,
                accent,
                dark,
                false,
                false,
                true,
                &mut self.switcher.icons,
            );
            let _ = self.switcher.layered.present(native_layout.panel, &pixels);
            self.switcher.layout = Some(native_layout);
        }
    }

    pub(super) fn run_switcher(&mut self, now_ns: u64) {
        if !self.switcher.is_open() {
            return;
        }
        if self.controller.model().is_paused() {
            self.cancel_switcher();
            return;
        }
        let changed =
            self.switcher.model.as_mut().is_some_and(|m| {
                m.retain_windows(|id| self.controller.model().window(id).is_some())
            });
        if self
            .switcher
            .model
            .as_ref()
            .is_none_or(SwitcherModel::is_empty)
        {
            self.cancel_switcher();
            return;
        }
        if changed {
            self.render_switcher();
        }
        let mut handled_click = false;
        for click in take_switcher_clicks() {
            handled_click = true;
            if click.cancel {
                self.cancel_switcher();
                return;
            }
            let Some(layout) = self.switcher.layout.clone() else {
                continue;
            };
            match layout.hit_test(click.at) {
                SwitcherHit::Card(idx) => {
                    if let Some(m) = self.switcher.model.as_mut() {
                        m.select_group(idx);
                    }
                    self.switcher_commit(now_ns);
                    return;
                }
                SwitcherHit::Instance(idx) => {
                    if let Some(m) = self.switcher.model.as_mut() {
                        m.select_instance(idx);
                    }
                    self.switcher_commit(now_ns);
                    return;
                }
                SwitcherHit::Outside => {
                    self.cancel_switcher();
                    return;
                }
                SwitcherHit::PanelBackground => {}
            }
        }
        if !handled_click
            && mouse_pressed()
            && let Some(pt) = cursor_position()
            && self
                .switcher
                .layout
                .as_ref()
                .is_some_and(|l| !l.panel.contains(pt))
        {
            self.cancel_switcher();
        }
    }
}
