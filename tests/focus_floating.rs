//! Switching the focus between the tiled and the floating layer of a workspace.

use motionwm::commands::{CommandDispatcher, ManagerCommand};
use motionwm::config::MotionConfig;
use motionwm::layout::{MonitorSpec, Rect, WindowId};
use motionwm::model::{LayoutMode, WindowMode, WorkspaceModel};

const STYLES: [(&str, &str); 2] = [
    ("hyprland", "[layout]\nstyle = \"hyprland\""),
    ("niri", "[layout]\nstyle = \"niri\""),
];

fn spec() -> MonitorSpec {
    MonitorSpec {
        id: "display".into(),
        monitor_rect: Rect::new(0, 0, 1020, 820),
        work_rect: Rect::new(0, 0, 1020, 820),
        dpi: 96,
        inner_gap_logical_px: 10,
        outer_gap_logical_px: 10,
        initial_workspace: 1,
    }
}

fn model(config: &str) -> WorkspaceModel {
    let mut model = WorkspaceModel::new(vec![spec()], 0).unwrap();
    let config = MotionConfig::from_toml_str(config).unwrap();
    model.follow_config(None, &config, false);
    model
}

fn tile(model: &mut WorkspaceModel, id: u32) {
    model
        .open_window(WindowId(id), None, None, None, None)
        .unwrap();
}

fn float(model: &mut WorkspaceModel, id: u32) {
    model
        .open_window(
            WindowId(id),
            None,
            None,
            None,
            Some(Rect::new(120, 100, 320, 220)),
        )
        .unwrap();
}

fn focus(model: &mut WorkspaceModel, id: u32) {
    model.focus_window(WindowId(id)).unwrap();
}

fn toggle(model: &mut WorkspaceModel) -> (Option<WindowId>, Option<WindowId>) {
    let transition =
        CommandDispatcher::dispatch(model, ManagerCommand::ToggleFocusFloating, 1_000_000).unwrap();
    (
        transition.focused_window_before,
        transition.focused_window_after,
    )
}

fn focused(model: &WorkspaceModel) -> Option<u32> {
    model.focused_window().map(|w| w.0)
}

#[test]
fn toggling_switches_between_the_tiled_and_floating_layers_in_both_styles() {
    for (name, config) in STYLES {
        let mut model = model(config);
        if name == "niri" {
            assert_eq!(
                model.workspace_layout_mode(0, 1),
                Some(LayoutMode::Scrolling)
            );
        } else {
            assert_eq!(
                model.workspace_layout_mode(0, 1),
                Some(LayoutMode::EqualColumns)
            );
        }
        tile(&mut model, 1);
        tile(&mut model, 2);
        float(&mut model, 10);
        float(&mut model, 11);
        assert_eq!(focused(&model), Some(11));

        // The most recently used tile was 2, and the float that was focused last is 11.
        assert_eq!(toggle(&mut model), (Some(WindowId(11)), Some(WindowId(2))));
        assert_eq!(focused(&model), Some(2));
        assert_eq!(toggle(&mut model), (Some(WindowId(2)), Some(WindowId(11))));
        assert_eq!(focused(&model), Some(11));
        // Repeated toggling keeps going back and forth between the same two windows.
        for _ in 0..3 {
            assert_eq!(toggle(&mut model), (Some(WindowId(11)), Some(WindowId(2))));
            assert_eq!(toggle(&mut model), (Some(WindowId(2)), Some(WindowId(11))));
        }

        // Each layer remembers the window that the user worked in last, not just its top one.
        focus(&mut model, 1);
        focus(&mut model, 10);
        focus(&mut model, 2);
        assert_eq!(focused(&model), Some(2));
        assert_eq!(toggle(&mut model), (Some(WindowId(2)), Some(WindowId(10))));
        assert_eq!(focused(&model), Some(10));
        assert_eq!(toggle(&mut model), (Some(WindowId(10)), Some(WindowId(2))));
        assert_eq!(focused(&model), Some(2));

        focus(&mut model, 1);
        focus(&mut model, 11);
        assert_eq!(focused(&model), Some(11));
        assert_eq!(toggle(&mut model), (Some(WindowId(11)), Some(WindowId(1))));
        assert_eq!(focused(&model), Some(1));
        assert_eq!(toggle(&mut model), (Some(WindowId(1)), Some(WindowId(11))));
        assert_eq!(focused(&model), Some(11));
    }
}

#[test]
fn toggling_keeps_a_scrolling_strip_at_the_focused_tile() {
    let mut model = model(STYLES[1].1);
    for id in 1..=4 {
        tile(&mut model, id);
    }
    float(&mut model, 10);
    float(&mut model, 11);
    focus(&mut model, 2);
    focus(&mut model, 10);
    focus(&mut model, 3);
    assert_eq!(focused(&model), Some(3));

    assert_eq!(toggle(&mut model), (Some(WindowId(3)), Some(WindowId(10))));
    assert_eq!(focused(&model), Some(10));
    assert_eq!(toggle(&mut model), (Some(WindowId(10)), Some(WindowId(3))));
    assert_eq!(focused(&model), Some(3));

    let mut visible = Vec::new();
    model.collect_visible_placements(&mut visible);
    assert!(
        visible.iter().any(|p| p.window == WindowId(3)),
        "the strip scrolled to the focused tile: {visible:?}"
    );
}

#[test]
fn toggling_does_nothing_without_a_window_on_the_other_layer() {
    for (_, config) in STYLES {
        let mut only_tiles = model(config);
        tile(&mut only_tiles, 1);
        tile(&mut only_tiles, 2);
        assert_eq!(focused(&only_tiles), Some(2));
        assert_eq!(
            toggle(&mut only_tiles),
            (Some(WindowId(2)), Some(WindowId(2)))
        );
        assert_eq!(focused(&only_tiles), Some(2));

        let mut only_floats = model(config);
        float(&mut only_floats, 10);
        float(&mut only_floats, 11);
        assert_eq!(focused(&only_floats), Some(11));
        assert_eq!(
            toggle(&mut only_floats),
            (Some(WindowId(11)), Some(WindowId(11)))
        );
        assert_eq!(focused(&only_floats), Some(11));

        let mut empty = model(config);
        assert_eq!(toggle(&mut empty), (None, None));
        assert_eq!(focused(&empty), None);

        // A paused workspace keeps its focus as it is.
        let mut paused = model(config);
        tile(&mut paused, 1);
        float(&mut paused, 10);
        paused.set_paused(true);
        assert_eq!(
            toggle(&mut paused),
            (Some(WindowId(10)), Some(WindowId(10)))
        );
        paused.set_paused(false);
        assert_eq!(toggle(&mut paused), (Some(WindowId(10)), Some(WindowId(1))));
    }
}

#[test]
fn toggling_ignores_fullscreen_and_minimized_windows() {
    for (_, config) in STYLES {
        let mut model = model(config);
        tile(&mut model, 1);
        tile(&mut model, 2);
        float(&mut model, 10);
        float(&mut model, 11);

        // Over a fullscreen window the focus stays where it is.
        focus(&mut model, 1);
        model.toggle_fullscreen().unwrap();
        assert_eq!(model.focused_window(), Some(WindowId(1)));
        assert_eq!(toggle(&mut model), (Some(WindowId(1)), Some(WindowId(1))));
        model.toggle_fullscreen().unwrap();
        assert_eq!(toggle(&mut model), (Some(WindowId(1)), Some(WindowId(11))));

        // A fullscreen float is just as much in the way.
        focus(&mut model, 10);
        model.toggle_fullscreen().unwrap();
        assert_eq!(model.focused_window(), Some(WindowId(10)));
        assert_eq!(toggle(&mut model), (Some(WindowId(10)), Some(WindowId(10))));
        model.toggle_fullscreen().unwrap();
        assert_eq!(toggle(&mut model), (Some(WindowId(10)), Some(WindowId(1))));

        // A minimized float is skipped for the visible one.
        focus(&mut model, 10);
        model.minimize_window(WindowId(10)).unwrap();
        assert_eq!(focused(&model), Some(1));
        assert_eq!(toggle(&mut model), (Some(WindowId(1)), Some(WindowId(11))));
        assert_eq!(focused(&model), Some(11));
        assert_eq!(toggle(&mut model), (Some(WindowId(11)), Some(WindowId(1))));

        // With every float minimized there is nothing to switch to.
        model.minimize_window(WindowId(11)).unwrap();
        assert_eq!(focused(&model), Some(1));
        assert_eq!(toggle(&mut model), (Some(WindowId(1)), Some(WindowId(1))));
    }
}

#[test]
fn the_model_method_works_without_the_dispatcher() {
    let mut model = model(STYLES[0].1);
    tile(&mut model, 1);
    float(&mut model, 10);
    assert_eq!(focused(&model), Some(10));
    model.toggle_focus_floating().unwrap();
    assert_eq!(focused(&model), Some(1));
    assert!(matches!(
        model.window(WindowId(10)).unwrap().mode,
        WindowMode::Floating { .. }
    ));
    model.toggle_focus_floating().unwrap();
    assert_eq!(focused(&model), Some(10));
}

#[test]
fn toggling_follows_promoted_stack_member_and_handles_native_fullscreen() {
    use motionwm::layout::Direction;

    // Stacked tiles: closing the active member while a float is focused promotes its
    // group mate and toggling returns to that promoted tile without losing MRU order.
    let mut hypr = model(STYLES[0].1);
    tile(&mut hypr, 1);
    tile(&mut hypr, 2);
    tile(&mut hypr, 3);
    float(&mut hypr, 10);
    focus(&mut hypr, 2);
    hypr.stack(Direction::Left).unwrap();
    // Stack holds [2, 1] with 2 active. Focus 10, then close 2 so 1 replaces 2 in-place.
    focus(&mut hypr, 10);
    hypr.close_window(Some(WindowId(2))).unwrap();
    assert_eq!(focused(&hypr), Some(10));
    assert_eq!(toggle(&mut hypr), (Some(WindowId(10)), Some(WindowId(1))));
    assert_eq!(toggle(&mut hypr), (Some(WindowId(1)), Some(WindowId(10))));

    // Native fullscreen stays classified on its originating layer (tiled vs floating).
    let mut niri = model(STYLES[1].1);
    tile(&mut niri, 1);
    float(&mut niri, 10);
    focus(&mut niri, 10);
    niri.set_native_fullscreen(WindowId(10), true).unwrap();
    assert_eq!(toggle(&mut niri), (Some(WindowId(10)), Some(WindowId(1))));
    assert_eq!(toggle(&mut niri), (Some(WindowId(1)), Some(WindowId(10))));
}
