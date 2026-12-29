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

fn float_at(model: &mut WorkspaceModel, id: u32, rect: Rect) {
    model
        .open_window(WindowId(id), None, None, None, Some(rect))
        .unwrap();
}

fn cycle(model: &mut WorkspaceModel, reverse: bool) -> (Option<WindowId>, Option<WindowId>) {
    let transition =
        CommandDispatcher::dispatch(model, ManagerCommand::CycleFloating { reverse }, 1_000_000)
            .unwrap();
    (
        transition.focused_window_before,
        transition.focused_window_after,
    )
}

fn focus_dir(
    model: &mut WorkspaceModel,
    direction: motionwm::layout::Direction,
) -> (Option<WindowId>, Option<WindowId>) {
    let transition = CommandDispatcher::dispatch(
        model,
        ManagerCommand::FocusDirection { direction },
        1_000_000,
    )
    .unwrap();
    (
        transition.focused_window_before,
        transition.focused_window_after,
    )
}

fn dual_model(config: &str) -> WorkspaceModel {
    let left = spec();
    let right = MonitorSpec {
        id: "right".into(),
        monitor_rect: Rect::new(1020, 0, 1020, 820),
        work_rect: Rect::new(1020, 0, 1020, 820),
        dpi: 96,
        inner_gap_logical_px: 10,
        outer_gap_logical_px: 10,
        initial_workspace: 1,
    };
    let mut model = WorkspaceModel::new(vec![left, right], 0).unwrap();
    let config = MotionConfig::from_toml_str(config).unwrap();
    model.follow_config(None, &config, false);
    model
}

#[test]
fn directional_focus_navigates_separated_floats_without_dropping_to_tiles() {
    use motionwm::layout::Direction;

    for (_, config) in STYLES {
        let mut model = model(config);
        tile(&mut model, 1);
        tile(&mut model, 2);
        tile(&mut model, 3);
        // Three separated floats placed horizontally above the tiled layer.
        float_at(&mut model, 10, Rect::new(40, 100, 200, 200));
        float_at(&mut model, 11, Rect::new(340, 100, 200, 200));
        float_at(&mut model, 12, Rect::new(640, 100, 200, 200));

        focus(&mut model, 10);
        assert_eq!(
            focus_dir(&mut model, Direction::Right),
            (Some(WindowId(10)), Some(WindowId(11)))
        );
        assert_eq!(
            focus_dir(&mut model, Direction::Right),
            (Some(WindowId(11)), Some(WindowId(12)))
        );
        assert_eq!(
            focus_dir(&mut model, Direction::Left),
            (Some(WindowId(12)), Some(WindowId(11)))
        );
        assert_eq!(
            focus_dir(&mut model, Direction::Left),
            (Some(WindowId(11)), Some(WindowId(10)))
        );

        // Vertical separation also prefers floats over tiles below.
        float_at(&mut model, 13, Rect::new(40, 420, 200, 200));
        focus(&mut model, 10);
        assert_eq!(
            focus_dir(&mut model, Direction::Down),
            (Some(WindowId(10)), Some(WindowId(13)))
        );
        assert_eq!(
            focus_dir(&mut model, Direction::Up),
            (Some(WindowId(13)), Some(WindowId(10)))
        );
    }
}

#[test]
fn directional_focus_handles_overlapping_floats_by_center_distance() {
    use motionwm::layout::Direction;

    for (_, config) in STYLES {
        let mut model = model(config);
        tile(&mut model, 1);
        tile(&mut model, 2);
        // Partially overlapping floats: 10 (center x=200), 11 (center x=300), 12 (center x=380).
        float_at(&mut model, 10, Rect::new(50, 100, 300, 220));
        float_at(&mut model, 11, Rect::new(150, 120, 300, 220));
        float_at(&mut model, 12, Rect::new(230, 100, 300, 220));

        focus(&mut model, 10);
        // 11 has smaller primary-axis dx than 12 even though 12 shares exact y.
        assert_eq!(
            focus_dir(&mut model, Direction::Right),
            (Some(WindowId(10)), Some(WindowId(11)))
        );
        assert_eq!(
            focus_dir(&mut model, Direction::Right),
            (Some(WindowId(11)), Some(WindowId(12)))
        );
        assert_eq!(
            focus_dir(&mut model, Direction::Left),
            (Some(WindowId(12)), Some(WindowId(11)))
        );
        assert_eq!(
            focus_dir(&mut model, Direction::Left),
            (Some(WindowId(11)), Some(WindowId(10)))
        );
        // Vertical primary distance and cross-axis tie-breaking on overlapping floats:
        // from 11 (cx=300, cy=230), both 10 (cx=200, cy=210) and 12 (cx=380, cy=210)
        // have |dy|=20, and 12 wins on cross-axis distance (80 < 100).
        assert_eq!(
            focus_dir(&mut model, Direction::Down),
            (Some(WindowId(10)), Some(WindowId(11)))
        );
        assert_eq!(
            focus_dir(&mut model, Direction::Up),
            (Some(WindowId(11)), Some(WindowId(12)))
        );
    }
}

#[test]
fn directional_focus_handles_co_centered_floats_in_floating_order() {
    use motionwm::layout::Direction;

    for (_, config) in STYLES {
        let mut model = model(config);
        tile(&mut model, 1);
        tile(&mut model, 2);
        // Three identically centered floating dialogs: floating order [10, 11, 12].
        let centered = Rect::new(360, 300, 300, 220);
        float_at(&mut model, 10, centered);
        float_at(&mut model, 11, centered);
        float_at(&mut model, 12, centered);

        focus(&mut model, 10);
        assert_eq!(
            focus_dir(&mut model, Direction::Right),
            (Some(WindowId(10)), Some(WindowId(11)))
        );
        assert_eq!(
            focus_dir(&mut model, Direction::Down),
            (Some(WindowId(11)), Some(WindowId(12)))
        );
        assert_eq!(
            focus_dir(&mut model, Direction::Right),
            (Some(WindowId(12)), Some(WindowId(10)))
        );
        assert_eq!(
            focus_dir(&mut model, Direction::Left),
            (Some(WindowId(10)), Some(WindowId(12)))
        );
        assert_eq!(
            focus_dir(&mut model, Direction::Up),
            (Some(WindowId(12)), Some(WindowId(11)))
        );
        assert_eq!(
            focus_dir(&mut model, Direction::Left),
            (Some(WindowId(11)), Some(WindowId(10)))
        );
    }
}

#[test]
fn directional_focus_at_edge_float_falls_back_to_adjacent_monitor() {
    use motionwm::layout::Direction;

    for (_, config) in STYLES {
        let mut model = dual_model(config);
        float_at(&mut model, 10, Rect::new(100, 100, 240, 200));
        float_at(&mut model, 11, Rect::new(600, 100, 240, 200));
        // Put a tile on the right monitor.
        model
            .open_window(WindowId(20), None, Some(1), Some(1), None)
            .unwrap();
        focus(&mut model, 10);

        // Moving right from the left float goes to the right float.
        assert_eq!(
            focus_dir(&mut model, Direction::Right),
            (Some(WindowId(10)), Some(WindowId(11)))
        );
        // Moving right from the edge float falls back to the adjacent monitor.
        assert_eq!(
            focus_dir(&mut model, Direction::Right),
            (Some(WindowId(11)), Some(WindowId(20)))
        );
        assert_eq!(model.focused_monitor(), 1);
    }
}

#[test]
fn cycling_visits_every_floating_window_without_ping_pong() {
    for (_, config) in STYLES {
        let mut model = model(config);
        tile(&mut model, 1);
        float_at(&mut model, 10, Rect::new(100, 100, 260, 200));
        float_at(&mut model, 11, Rect::new(100, 100, 260, 200));
        float_at(&mut model, 12, Rect::new(100, 100, 260, 200));

        // Starting from 12, forward cycles through 10 -> 11 -> 12 -> 10.
        assert_eq!(focused(&model), Some(12));
        assert_eq!(
            cycle(&mut model, false),
            (Some(WindowId(12)), Some(WindowId(10)))
        );
        assert_eq!(
            cycle(&mut model, false),
            (Some(WindowId(10)), Some(WindowId(11)))
        );
        assert_eq!(
            cycle(&mut model, false),
            (Some(WindowId(11)), Some(WindowId(12)))
        );
        assert_eq!(
            cycle(&mut model, false),
            (Some(WindowId(12)), Some(WindowId(10)))
        );

        // Reverse cycles cleanly back: 10 -> 12 -> 11 -> 10.
        assert_eq!(
            cycle(&mut model, true),
            (Some(WindowId(10)), Some(WindowId(12)))
        );
        assert_eq!(
            cycle(&mut model, true),
            (Some(WindowId(12)), Some(WindowId(11)))
        );
        assert_eq!(
            cycle(&mut model, true),
            (Some(WindowId(11)), Some(WindowId(10)))
        );

        // Starting from a tiled window enters the floating layer at the recent float.
        focus(&mut model, 1);
        assert_eq!(focused(&model), Some(1));
        assert_eq!(
            cycle(&mut model, false),
            (Some(WindowId(1)), Some(WindowId(10)))
        );
        assert_eq!(
            cycle(&mut model, false),
            (Some(WindowId(10)), Some(WindowId(11)))
        );
    }
}

#[test]
fn cycling_respects_empty_single_minimized_fullscreen_and_paused_guards() {
    for (_, config) in STYLES {
        // 0 floats: no-op.
        let mut empty = model(config);
        assert_eq!(cycle(&mut empty, false), (None, None));
        tile(&mut empty, 1);
        assert_eq!(
            cycle(&mut empty, false),
            (Some(WindowId(1)), Some(WindowId(1)))
        );

        // 1 float: enters from tile, stays on the only float when repeated.
        let mut single = model(config);
        tile(&mut single, 1);
        float(&mut single, 10);
        focus(&mut single, 1);
        assert_eq!(
            cycle(&mut single, false),
            (Some(WindowId(1)), Some(WindowId(10)))
        );
        assert_eq!(
            cycle(&mut single, false),
            (Some(WindowId(10)), Some(WindowId(10)))
        );
        assert_eq!(
            cycle(&mut single, true),
            (Some(WindowId(10)), Some(WindowId(10)))
        );

        // Minimized float is skipped; paused and fullscreen are no-ops.
        let mut m = model(config);
        tile(&mut m, 1);
        float_at(&mut m, 10, Rect::new(100, 100, 260, 200));
        float_at(&mut m, 11, Rect::new(120, 120, 260, 200));
        float_at(&mut m, 12, Rect::new(140, 140, 260, 200));
        m.minimize_window(WindowId(11)).unwrap();
        focus(&mut m, 10);
        assert_eq!(
            cycle(&mut m, false),
            (Some(WindowId(10)), Some(WindowId(12)))
        );
        assert_eq!(
            cycle(&mut m, false),
            (Some(WindowId(12)), Some(WindowId(10)))
        );

        m.set_paused(true);
        assert_eq!(
            cycle(&mut m, false),
            (Some(WindowId(10)), Some(WindowId(10)))
        );
        m.set_paused(false);

        m.toggle_fullscreen().unwrap();
        assert_eq!(
            cycle(&mut m, false),
            (Some(WindowId(10)), Some(WindowId(10)))
        );
        m.toggle_fullscreen().unwrap();
        assert_eq!(
            cycle(&mut m, false),
            (Some(WindowId(10)), Some(WindowId(12)))
        );
    }
}

#[test]
fn compat_commands_and_bindings_parse_floating_cycle() {
    use motionwm::compat_ws::{CompatCommand, parse_compat_command};
    use motionwm::input::{HotkeyRouter, InputAction, KeyEvent, vk};

    assert_eq!(
        parse_compat_command(&["focus", "--next-floating"]),
        Some(CompatCommand::Direct(ManagerCommand::CycleFloating {
            reverse: false
        }))
    );
    assert_eq!(
        parse_compat_command(&["focus", "--prev-floating"]),
        Some(CompatCommand::Direct(ManagerCommand::CycleFloating {
            reverse: true
        }))
    );

    let cfg = MotionConfig::from_toml_str(
        r#"
        [bindings]
        "Ctrl+Alt+F11" = "focus --prev-floating"
        "Ctrl+Alt+F12" = "focus --next-floating"
        "#,
    )
    .unwrap();
    let mut router = HotkeyRouter::default();
    router.configure(&cfg).unwrap();
    router.on_key(KeyEvent {
        vk: vk::LCTRL,
        is_key_down: true,
    });
    router.on_key(KeyEvent {
        vk: vk::LALT,
        is_key_down: true,
    });
    assert_eq!(
        router.on_key(KeyEvent {
            vk: 0x7a, // F11
            is_key_down: true,
        }),
        InputAction::Command(ManagerCommand::CycleFloating { reverse: true })
    );
    router.on_key(KeyEvent {
        vk: 0x7a,
        is_key_down: false,
    });
    assert_eq!(
        router.on_key(KeyEvent {
            vk: 0x7b, // F12
            is_key_down: true,
        }),
        InputAction::Command(ManagerCommand::CycleFloating { reverse: false })
    );
}

#[test]
fn directional_focus_requires_actual_overlap_and_ignores_native_fullscreen_floats() {
    use motionwm::layout::Direction;

    // Vertically separated floats overlapping in X only: pressing Right must NOT pick the float below.
    let mut m = model(STYLES[0].1);
    float_at(&mut m, 10, Rect::new(100, 100, 300, 200));
    float_at(&mut m, 11, Rect::new(200, 500, 300, 200));
    focus(&mut m, 10);
    assert_eq!(
        focus_dir(&mut m, Direction::Right),
        (Some(WindowId(10)), Some(WindowId(10)))
    );
    assert_eq!(
        focus_dir(&mut m, Direction::Down),
        (Some(WindowId(10)), Some(WindowId(11)))
    );

    // A native-fullscreen float must not jump to a hidden sibling float via directional focus.
    let mut fs = model(STYLES[0].1);
    float_at(&mut fs, 10, Rect::new(100, 100, 300, 200));
    float_at(&mut fs, 11, Rect::new(50, 50, 250, 180));
    focus(&mut fs, 10);
    fs.set_native_fullscreen(WindowId(10), true).unwrap();
    for dir in [
        Direction::Left,
        Direction::Right,
        Direction::Up,
        Direction::Down,
    ] {
        assert_eq!(
            focus_dir(&mut fs, dir),
            (Some(WindowId(10)), Some(WindowId(10))),
            "native fullscreen float should ignore directional focus {dir:?}"
        );
    }
}
