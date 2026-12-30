use std::collections::HashSet;

use motionwm::commands::{CommandDispatcher, ManagerCommand};
use motionwm::compat_ws::{BarStateSnapshot, CompatCommand, parse_compat_command};
use motionwm::config::MotionConfig;
use motionwm::input::{HotkeyRouter, InputAction, KeyEvent, vk};
use motionwm::layout::{
    Direction, MonitorSpec, Rect, ResizeAxis, SplitAxis, TilePlacement, WindowId,
};
use motionwm::model::{LayoutMode, WorkspaceModel};

fn spec(id: &str, monitor_rect: Rect, work_rect: Rect, inner: u32, outer: u32) -> MonitorSpec {
    MonitorSpec {
        id: id.into(),
        monitor_rect,
        work_rect,
        dpi: 96,
        inner_gap_logical_px: inner,
        outer_gap_logical_px: outer,
        initial_workspace: 1,
    }
}

fn single_monitor_with_bar(count: u32) -> WorkspaceModel {
    let mut model = WorkspaceModel::new(
        vec![spec(
            "main",
            Rect::new(0, 0, 1280, 800),
            Rect::new(0, 32, 1280, 768),
            8,
            10,
        )],
        0,
    )
    .unwrap();
    model
        .set_workspace_layout_mode(0, 1, LayoutMode::Monocle)
        .unwrap();
    for id in 1..=count {
        model
            .open_window(WindowId(id), None, Some(0), Some(1), None)
            .unwrap();
    }
    model
}

fn dual_monitor_monocle(count: u32) -> WorkspaceModel {
    let mut model = WorkspaceModel::new(
        vec![
            spec(
                "left",
                Rect::new(-900, 0, 900, 800),
                Rect::new(-900, 0, 900, 800),
                10,
                5,
            ),
            spec(
                "main",
                Rect::new(0, 0, 1200, 800),
                Rect::new(0, 0, 1200, 800),
                10,
                5,
            ),
        ],
        1,
    )
    .unwrap();
    model
        .open_window(WindowId(99), None, Some(0), Some(1), None)
        .unwrap();
    model
        .set_workspace_layout_mode(1, 1, LayoutMode::Monocle)
        .unwrap();
    for id in 1..=count {
        model
            .open_window(WindowId(id), None, Some(1), Some(1), None)
            .unwrap();
    }
    model
}

fn placements(model: &WorkspaceModel) -> Vec<TilePlacement> {
    let mut out = Vec::new();
    model.collect_visible_placements(&mut out);
    out
}

fn monitor_placements(model: &WorkspaceModel, monitor: usize) -> Vec<TilePlacement> {
    placements(model)
        .into_iter()
        .filter(|p| p.monitor == monitor)
        .collect()
}

fn tile(model: &WorkspaceModel, id: u32) -> Rect {
    placements(model)
        .into_iter()
        .find(|p| p.window == WindowId(id))
        .unwrap()
        .rect
}

fn hidden_places(model: &WorkspaceModel, monitor: usize, workspace: u8) -> Vec<TilePlacement> {
    let mut out = Vec::new();
    model.collect_hidden_places(monitor, workspace, &mut out);
    out
}

#[test]
fn monocle_metadata_and_single_tile_placement_respects_bars_and_gaps() {
    assert_eq!(LayoutMode::ALL.len(), 10);
    assert_eq!(LayoutMode::ALL.last(), Some(&LayoutMode::Monocle));
    assert_eq!(LayoutMode::Monocle.as_str(), "monocle");
    assert_eq!(LayoutMode::Monocle.axis(), SplitAxis::Horizontal);

    let mut toggle_check = single_monitor_with_bar(2);
    toggle_check.toggle_split_axis();
    assert_eq!(
        toggle_check.workspace_layout_mode(0, 1),
        Some(LayoutMode::Rows)
    );

    // work_rect (0, 32, 1280, 768) inset by outer_gap 10 => (10, 42, 1260, 748).
    let usable = Rect::new(10, 42, 1260, 748);
    let mut model = single_monitor_with_bar(0);
    assert_eq!(model.monitor_usable_rect(0), Some(usable));

    for id in 1..=4 {
        model
            .open_window(WindowId(id), None, Some(0), Some(1), None)
            .unwrap();
        let visible = monitor_placements(&model, 0);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].window, WindowId(id));
        assert_eq!(visible[0].rect, usable);
    }

    // Closing the active tile focuses its neighbor and shows it immediately at usable_rect.
    for remaining in (1..=3).rev() {
        model.close_window(None).unwrap();
        let visible = monitor_placements(&model, 0);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].window, WindowId(remaining));
        assert_eq!(visible[0].rect, usable);
        assert_eq!(model.focused_window(), Some(WindowId(remaining)));
    }
}

#[test]
fn monocle_smart_gaps_fills_work_rect_when_enabled() {
    let work_rect = Rect::new(0, 32, 1280, 768);
    let usable = Rect::new(10, 42, 1260, 748);
    let mut model = single_monitor_with_bar(3);

    let without_smart_gaps = MotionConfig::from_toml_str(
        r#"
        [layout]
        smart_gaps = false
        [gaps]
        inner_logical_px = 8
        outer_logical_px = 10
        "#,
    )
    .unwrap();
    model.configure_profiles(&without_smart_gaps, false);
    assert_eq!(monitor_placements(&model, 0).len(), 1);
    assert_eq!(tile(&model, 3), usable);

    let with_smart_gaps = MotionConfig::from_toml_str(
        r#"
        [layout]
        smart_gaps = true
        [gaps]
        inner_logical_px = 8
        outer_logical_px = 10
        "#,
    )
    .unwrap();
    model.configure_profiles(&with_smart_gaps, false);
    let visible = monitor_placements(&model, 0);
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].rect, work_rect);
}

#[test]
fn focus_direction_cycles_wraps_and_crosses_monitors() {
    // Single monitor: Right/Down wrap forward, Left/Up wrap backward.
    let usable = Rect::new(10, 42, 1260, 748);
    let mut single = single_monitor_with_bar(3);
    single.focus_window(WindowId(1)).unwrap();

    for (dir, expected) in [
        (Direction::Right, 2),
        (Direction::Right, 3),
        (Direction::Right, 1),
        (Direction::Left, 3),
        (Direction::Down, 1),
        (Direction::Down, 2),
        (Direction::Up, 1),
        (Direction::Up, 3),
    ] {
        single.focus_direction(dir).unwrap();
        assert_eq!(single.focused_window(), Some(WindowId(expected)), "{dir:?}");
        let visible = monitor_placements(&single, 0);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].window, WindowId(expected));
        assert_eq!(visible[0].rect, usable);
    }

    // In overview, horizontal arrows advance to adjacent workspaces instead of getting trapped wrapping.
    assert!(single.sees_workspace_next(Direction::Right));
    assert!(single.sees_workspace_next(Direction::Left));

    // Dual monitor (neighbor on the left, none on right/top/bottom):
    // Left at index 0 crosses to monitor 0; Up/Down/Right wrap locally.
    let mut dual = dual_monitor_monocle(3);
    dual.focus_window(WindowId(1)).unwrap();
    dual.focus_direction(Direction::Up).unwrap();
    assert_eq!(dual.focused_monitor(), 1);
    assert_eq!(dual.focused_window(), Some(WindowId(3)));

    dual.focus_direction(Direction::Right).unwrap();
    assert_eq!(dual.focused_monitor(), 1);
    assert_eq!(dual.focused_window(), Some(WindowId(1)));

    dual.focus_direction(Direction::Left).unwrap();
    assert_eq!(dual.focused_monitor(), 0);
    assert_eq!(dual.focused_window(), Some(WindowId(99)));

    dual.focus_window(WindowId(3)).unwrap();
    dual.focus_direction(Direction::Down).unwrap();
    assert_eq!(dual.focused_monitor(), 1);
    assert_eq!(dual.focused_window(), Some(WindowId(1)));
}

#[test]
fn cycle_stack_wraps_monocle_tiles_and_prioritizes_manual_stack() {
    // Even with an adjacent monitor on the left, cycle_stack stays on the monocle monitor.
    let mut model = dual_monitor_monocle(3);
    model.focus_window(WindowId(1)).unwrap();

    model.cycle_stack(true).unwrap();
    assert_eq!(model.focused_monitor(), 1);
    assert_eq!(model.focused_window(), Some(WindowId(3)));

    for expected in [1, 2, 3, 1] {
        model.cycle_stack(false).unwrap();
        assert_eq!(model.focused_monitor(), 1);
        assert_eq!(model.focused_window(), Some(WindowId(expected)));
    }

    // When the focused window belongs to a manual stack, cycle_stack cycles that stack first.
    let mut stacked = WorkspaceModel::new(
        vec![spec(
            "main",
            Rect::new(0, 0, 1200, 800),
            Rect::new(0, 0, 1200, 800),
            10,
            5,
        )],
        0,
    )
    .unwrap();
    for id in 1..=3 {
        stacked
            .open_window(WindowId(id), None, Some(0), Some(1), None)
            .unwrap();
    }
    // Stack window 2 onto window 1 while in EqualColumns, keeping window 3 separate.
    stacked.focus_window(WindowId(2)).unwrap();
    stacked.stack(Direction::Left).unwrap();
    assert_eq!(
        stacked.stack_members(WindowId(2)),
        Some([WindowId(2), WindowId(1)].as_slice())
    );
    stacked.toggle_monocle();
    assert_eq!(
        stacked.workspace_layout_mode(0, 1),
        Some(LayoutMode::Monocle)
    );

    stacked.focus_window(WindowId(2)).unwrap();
    stacked.cycle_stack(false).unwrap();
    assert_eq!(stacked.focused_window(), Some(WindowId(1)));
    stacked.cycle_stack(false).unwrap();
    assert_eq!(stacked.focused_window(), Some(WindowId(2)));
    stacked.cycle_stack(true).unwrap();
    assert_eq!(stacked.focused_window(), Some(WindowId(1)));
}

#[test]
fn move_and_swap_direction_reorder_transfer_and_never_promote() {
    let cycle_order = |model: &mut WorkspaceModel, start: u32| {
        model.focus_window(WindowId(start)).unwrap();
        let mut order = vec![start];
        for _ in 0..2 {
            model.cycle_stack(false).unwrap();
            order.push(model.focused_window().unwrap().0);
        }
        order
    };

    // Reorder within Monocle using both move_direction and swap_direction.
    let mut model = dual_monitor_monocle(3);
    assert_eq!(cycle_order(&mut model, 1), vec![1, 2, 3]);

    // Move right swaps index 0 (1) with index 1 (2) -> [2, 1, 3].
    model.focus_window(WindowId(1)).unwrap();
    model.move_direction(Direction::Right).unwrap();
    assert_eq!(model.workspace_layout_mode(1, 1), Some(LayoutMode::Monocle));
    assert_eq!(model.focused_window(), Some(WindowId(1)));
    assert_eq!(cycle_order(&mut model, 2), vec![2, 1, 3]);

    // Swap down swaps index 1 (1) with index 2 (3) -> [2, 3, 1].
    model.focus_window(WindowId(1)).unwrap();
    model.swap_direction(Direction::Down).unwrap();
    assert_eq!(model.workspace_layout_mode(1, 1), Some(LayoutMode::Monocle));
    assert_eq!(model.focused_window(), Some(WindowId(1)));
    assert_eq!(cycle_order(&mut model, 2), vec![2, 3, 1]);

    // Swap up swaps index 2 (1) with index 1 (3) -> [2, 1, 3].
    model.focus_window(WindowId(1)).unwrap();
    model.swap_direction(Direction::Up).unwrap();
    assert_eq!(model.workspace_layout_mode(1, 1), Some(LayoutMode::Monocle));
    assert_eq!(cycle_order(&mut model, 2), vec![2, 1, 3]);

    // At the left edge facing monitor 0, move_direction transfers the focused tile out.
    model.focus_window(WindowId(2)).unwrap();
    model.move_direction(Direction::Left).unwrap();
    assert_eq!(model.focused_monitor(), 0);
    assert_eq!(model.window(WindowId(2)).unwrap().monitor, 0);
    assert_eq!(model.workspace_layout_mode(1, 1), Some(LayoutMode::Monocle));

    // At the left edge facing monitor 0, swap_direction also transfers the tile.
    let mut swap_transfer = dual_monitor_monocle(3);
    swap_transfer.focus_window(WindowId(1)).unwrap();
    swap_transfer.swap_direction(Direction::Left).unwrap();
    assert_eq!(swap_transfer.focused_monitor(), 0);
    assert_eq!(swap_transfer.window(WindowId(1)).unwrap().monitor, 0);
    assert_eq!(
        swap_transfer.workspace_layout_mode(1, 1),
        Some(LayoutMode::Monocle)
    );
}

#[test]
fn floating_window_keeps_active_monocle_tile_and_resize_contract() {
    let usable = Rect::new(10, 42, 1260, 748);
    let mut model = single_monitor_with_bar(3);

    // Activate non-first monocle tile (WindowId(2)) before opening a float.
    model.focus_window(WindowId(2)).unwrap();
    let float_rect = Rect::new(300, 180, 400, 300);
    model
        .open_window(WindowId(10), None, Some(0), Some(1), Some(float_rect))
        .unwrap();
    assert_eq!(model.focused_window(), Some(WindowId(10)));

    let visible = monitor_placements(&model, 0);
    assert_eq!(visible.len(), 2);
    assert!(
        visible
            .iter()
            .any(|p| p.window == WindowId(2) && p.rect == usable),
        "focusing a float must keep the last active monocle tile visible behind it"
    );
    assert!(
        visible
            .iter()
            .any(|p| p.window == WindowId(10) && p.rect == float_rect)
    );

    // toggle_focus_floating switches cleanly back and forth without changing the active monocle tile.
    model.toggle_focus_floating().unwrap();
    assert_eq!(model.focused_window(), Some(WindowId(2)));
    assert_eq!(tile(&model, 2), usable);
    model.toggle_focus_floating().unwrap();
    assert_eq!(model.focused_window(), Some(WindowId(10)));
    assert_eq!(tile(&model, 2), usable);

    // Floating windows still resize normally over Monocle.
    let before_float = tile(&model, 10);
    model.resize_focused(ResizeAxis::Width, 10).unwrap();
    assert!(tile(&model, 10).width > before_float.width);
    assert_eq!(tile(&model, 2), usable);

    // Tiled monocle windows cannot be resized or dragged, and report no split lines.
    model.toggle_focus_floating().unwrap();
    assert_eq!(model.focused_window(), Some(WindowId(2)));
    let before_tiled = placements(&model);
    for side in [
        Direction::Left,
        Direction::Right,
        Direction::Up,
        Direction::Down,
    ] {
        assert!(!model.has_line(WindowId(2), side), "{side:?}");
        model.drag_edge(WindowId(2), side, 400);
        assert_eq!(placements(&model), before_tiled, "{side:?}");
    }
    let _ = model.resize_focused(ResizeAxis::Width, 15);
    let _ = model.resize_focused(ResizeAxis::Height, -15);
    assert_eq!(placements(&model), before_tiled);
}

#[test]
fn toggle_monocle_round_trips_equal_columns_and_dwindle_losslessly() {
    for mode in [LayoutMode::EqualColumns, LayoutMode::Dwindle] {
        let mut model = WorkspaceModel::new(
            vec![spec(
                "main",
                Rect::new(0, 0, 1200, 800),
                Rect::new(0, 0, 1200, 800),
                10,
                5,
            )],
            0,
        )
        .unwrap();
        model.set_workspace_layout_mode(0, 1, mode).unwrap();
        for id in 1..=3 {
            model
                .open_window(WindowId(id), None, Some(0), Some(1), None)
                .unwrap();
        }
        model.focus_window(WindowId(1)).unwrap();
        model.resize_focused(ResizeAxis::Width, 10).unwrap();
        let before = placements(&model);

        CommandDispatcher::dispatch(&mut model, ManagerCommand::ToggleMonocle, 1).unwrap();
        assert_eq!(model.workspace_layout_mode(0, 1), Some(LayoutMode::Monocle));
        assert_eq!(monitor_placements(&model, 0).len(), 1);

        // Cycling windows in Monocle must not disturb the saved layout weights/tree.
        model.focus_direction(Direction::Right).unwrap();
        model.focus_direction(Direction::Right).unwrap();

        CommandDispatcher::dispatch(&mut model, ManagerCommand::ToggleMonocle, 2).unwrap();
        assert_eq!(model.workspace_layout_mode(0, 1), Some(mode));
        assert_eq!(placements(&model), before, "{mode:?}");
    }
}

#[test]
fn toggle_monocle_restores_auto_layout_provenance_and_falls_back_from_default() {
    // Auto-layout provenance is preserved across ToggleMonocle round-trip.
    let mut model = WorkspaceModel::new(
        vec![spec(
            "main",
            Rect::new(0, 0, 1200, 800),
            Rect::new(0, 0, 1200, 800),
            10,
            5,
        )],
        0,
    )
    .unwrap();
    let cfg = MotionConfig::from_toml_str(
        r#"
        [[auto_layouts]]
        workspace = 1
        min_tiles = 2
        mode = "rows"
        "#,
    )
    .unwrap();
    model.configure_auto_layouts(&cfg.auto_layouts);
    CommandDispatcher::dispatch(
        &mut model,
        ManagerCommand::OpenWindow {
            window: WindowId(1),
            handle: None,
            monitor: Some(0),
            workspace: Some(1),
            floating: None,
        },
        1,
    )
    .unwrap();
    assert_eq!(
        model.workspace_layout_mode(0, 1),
        Some(LayoutMode::EqualColumns)
    );
    CommandDispatcher::dispatch(
        &mut model,
        ManagerCommand::OpenWindow {
            window: WindowId(2),
            handle: None,
            monitor: Some(0),
            workspace: Some(1),
            floating: None,
        },
        2,
    )
    .unwrap();
    assert_eq!(model.workspace_layout_mode(0, 1), Some(LayoutMode::Rows));

    CommandDispatcher::dispatch(&mut model, ManagerCommand::ToggleMonocle, 3).unwrap();
    assert_eq!(model.workspace_layout_mode(0, 1), Some(LayoutMode::Monocle));
    CommandDispatcher::dispatch(&mut model, ManagerCommand::ToggleMonocle, 4).unwrap();
    assert_eq!(model.workspace_layout_mode(0, 1), Some(LayoutMode::Rows));

    // If Automatic provenance was restored, closing down to 1 tile reverts to EqualColumns.
    CommandDispatcher::dispatch(
        &mut model,
        ManagerCommand::CloseWindow {
            window: Some(WindowId(2)),
        },
        5,
    )
    .unwrap();
    assert_eq!(
        model.workspace_layout_mode(0, 1),
        Some(LayoutMode::EqualColumns)
    );

    // Starting in default_mode = "monocle" falls back to EqualColumns when toggled off.
    let monocle_default = MotionConfig::from_toml_str(
        r#"
        [layout]
        default_mode = "monocle"
        "#,
    )
    .unwrap();
    let mut started_monocle = WorkspaceModel::new(
        vec![spec(
            "main",
            Rect::new(0, 0, 1200, 800),
            Rect::new(0, 0, 1200, 800),
            10,
            5,
        )],
        0,
    )
    .unwrap();
    started_monocle.follow_config(None, &monocle_default, false);
    assert_eq!(
        started_monocle.workspace_layout_mode(0, 1),
        Some(LayoutMode::Monocle)
    );
    started_monocle.toggle_monocle();
    assert_eq!(
        started_monocle.workspace_layout_mode(0, 1),
        Some(LayoutMode::EqualColumns)
    );
}

#[test]
fn toggle_fullscreen_fills_monitor_and_restores_active_monocle_tile() {
    let monitor_rect = Rect::new(0, 0, 1280, 800);
    let usable = Rect::new(10, 42, 1260, 748);
    let mut model = single_monitor_with_bar(3);
    model.focus_window(WindowId(2)).unwrap();
    assert_eq!(tile(&model, 2), usable);

    model.toggle_fullscreen().unwrap();
    let fs_visible = monitor_placements(&model, 0);
    assert_eq!(fs_visible.len(), 1);
    assert_eq!(fs_visible[0].window, WindowId(2));
    assert_eq!(fs_visible[0].rect, monitor_rect);

    model.toggle_fullscreen().unwrap();
    assert_eq!(model.workspace_layout_mode(0, 1), Some(LayoutMode::Monocle));
    let restored = monitor_placements(&model, 0);
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].window, WindowId(2));
    assert_eq!(restored[0].rect, usable);
}

#[test]
fn collect_hidden_places_reports_hidden_monocle_tiles() {
    let usable = Rect::new(10, 42, 1260, 748);
    let mut model = single_monitor_with_bar(3);
    model.focus_window(WindowId(2)).unwrap();

    // Active monocle workspace (not fullscreen): returns all non-active tiled windows at usable.
    let hidden = hidden_places(&model, 0, 1);
    let hidden_ids: HashSet<u32> = hidden.iter().map(|p| p.window.0).collect();
    assert_eq!(hidden_ids, HashSet::from([1, 3]));
    assert!(hidden.iter().all(|p| p.rect == usable));

    // Active monocle workspace with fullscreen: returns all tiled windows at usable.
    model.toggle_fullscreen().unwrap();
    let fs_hidden = hidden_places(&model, 0, 1);
    let fs_ids: HashSet<u32> = fs_hidden.iter().map(|p| p.window.0).collect();
    assert_eq!(fs_ids, HashSet::from([1, 2, 3]));
    assert!(fs_hidden.iter().all(|p| p.rect == usable));
    model.toggle_fullscreen().unwrap();

    // Inactive monocle workspace: returns all tiled windows at usable.
    model.switch_workspace(Some(0), 2).unwrap();
    let inactive_hidden = hidden_places(&model, 0, 1);
    let inactive_ids: HashSet<u32> = inactive_hidden.iter().map(|p| p.window.0).collect();
    assert_eq!(inactive_ids, HashSet::from([1, 2, 3]));
    assert!(inactive_hidden.iter().all(|p| p.rect == usable));
}

#[test]
fn drag_drop_transfer_onto_multi_window_monocle_workspace() {
    let mut model = dual_monitor_monocle(3);
    let usable = model.monitor_usable_rect(1).unwrap();

    // Drop window 99 from monitor 0 onto the center of monitor 1's 3-window monocle workspace.
    model.drop_tile(WindowId(99), 600, 400).unwrap();
    assert_eq!(model.workspace_layout_mode(1, 1), Some(LayoutMode::Monocle));
    assert_eq!(model.window(WindowId(99)).unwrap().monitor, 1);
    assert_eq!(model.focused_window(), Some(WindowId(99)));
    assert_eq!(monitor_placements(&model, 0).len(), 0);
    assert_eq!(monitor_placements(&model, 1).len(), 1);
    assert_eq!(tile(&model, 99), usable);

    // Cycle through all 4 tiles and verify there are no duplicates or lost windows.
    let mut seen = Vec::new();
    for _ in 0..4 {
        seen.push(model.focused_window().unwrap().0);
        model.cycle_stack(false).unwrap();
    }
    assert_eq!(model.focused_window(), Some(WindowId(99)));
    let unique: HashSet<u32> = seen.iter().copied().collect();
    assert_eq!(unique.len(), 4);
    assert_eq!(unique, HashSet::from([1, 2, 3, 99]));

    let hidden_ids: HashSet<u32> = hidden_places(&model, 1, 1)
        .into_iter()
        .map(|p| p.window.0)
        .collect();
    assert_eq!(hidden_ids, HashSet::from([1, 2, 3]));
}

#[test]
fn monocle_config_compat_and_hotkey() {
    // TOML configuration accepts "monocle" everywhere layouts are specified.
    let cfg = MotionConfig::from_toml_str(
        r#"
        [layout]
        default_mode = "monocle"
        workspace_modes = ["monocle", "rows", "grid", "dwindle"]

        [[workspaces]]
        name = "focus"
        monitor = 0
        workspace = 1
        mode = "monocle"

        [[auto_layouts]]
        workspace = 2
        min_tiles = 2
        mode = "monocle"
        "#,
    )
    .unwrap();
    assert_eq!(cfg.layout.default_mode, LayoutMode::Monocle);
    assert_eq!(cfg.layout.modes()[0], LayoutMode::Monocle);
    assert_eq!(cfg.workspaces[0].mode, Some(LayoutMode::Monocle));
    assert_eq!(cfg.auto_layouts[0].mode, LayoutMode::Monocle);

    // WebSocket compatibility commands parse both monocle verbs.
    assert_eq!(
        parse_compat_command(&["toggle-monocle"]),
        Some(CompatCommand::Direct(ManagerCommand::ToggleMonocle))
    );
    assert_eq!(
        parse_compat_command(&["layout", "monocle"]),
        Some(CompatCommand::SetLayout(LayoutMode::Monocle))
    );

    // BarStateSnapshot reports layout == "monocle" and isVisible only for the active monocle tile.
    let mut model = single_monitor_with_bar(3);
    model.focus_window(WindowId(2)).unwrap();
    let snap = BarStateSnapshot::from_model(&model, false, &|_| None);
    let ws = &snap.workspaces_json()["workspaces"][0];
    assert_eq!(ws["layout"], "monocle");

    let windows = snap.windows_json();
    let list = windows["windows"].as_array().unwrap();
    assert_eq!(list.len(), 3);
    for w in list {
        let id = w["id"].as_str().unwrap();
        let expected_visible = id == "win-2";
        assert_eq!(w["isVisible"], expected_visible, "{id}");
    }

    // HotkeyRouter maps Win+Alt+M to ToggleMonocle.
    let mut router = HotkeyRouter::new(2);
    let mut key = |vk, is_key_down| router.on_key(KeyEvent { vk, is_key_down });
    assert_eq!(key(vk::LWIN, true), InputAction::PassThrough);
    assert_eq!(key(vk::LALT, true), InputAction::PassThrough);
    assert_eq!(
        key(vk::KEY_M, true),
        InputAction::Command(ManagerCommand::ToggleMonocle)
    );
    key(vk::KEY_M, false);
    key(vk::LALT, false);
    key(vk::LWIN, false);
}

#[test]
fn monocle_swap_preserves_slot_metadata_and_dwindle_unaffected_leaves() {
    // 1. Preserve EqualTile metadata (weight & scrolling column `below` flags) when swapping in Monocle.
    let mut strip_model = WorkspaceModel::new(
        vec![spec(
            "main",
            Rect::new(0, 0, 1200, 800),
            Rect::new(0, 0, 1200, 800),
            10,
            5,
        )],
        0,
    )
    .unwrap();
    strip_model
        .set_workspace_layout_mode(0, 1, LayoutMode::Scrolling)
        .unwrap();
    for id in 1..=3 {
        strip_model
            .open_window(WindowId(id), None, Some(0), Some(1), None)
            .unwrap();
    }
    // Join window 2 into window 1's column -> two columns: [1, 2] and [3].
    strip_model.focus_window(WindowId(2)).unwrap();
    strip_model.stack(Direction::Left).unwrap();
    let before_strip = placements(&strip_model);
    assert_eq!(before_strip.len(), 3);
    assert_eq!(
        tile(&strip_model, 1).x,
        tile(&strip_model, 2).x,
        "1 and 2 share column 0 before monocle"
    );

    strip_model.toggle_monocle();
    strip_model.focus_window(WindowId(1)).unwrap();
    strip_model.swap_direction(Direction::Right).unwrap();
    strip_model.toggle_monocle();

    // After swapping 1 and 2 in Monocle, column 0 must still contain both [2, 1] stacked vertically,
    // and column 1 must still contain [3] at full height.
    assert_eq!(tile(&strip_model, 2), before_strip[0].rect);
    assert_eq!(tile(&strip_model, 1), before_strip[1].rect);
    assert_eq!(tile(&strip_model, 3), before_strip[2].rect);

    // 2. Preserve unaffected Dwindle leaves after a directed (preselect) insertion.
    let mut dwindle_model = WorkspaceModel::new(
        vec![spec(
            "main",
            Rect::new(0, 0, 1200, 800),
            Rect::new(0, 0, 1200, 800),
            10,
            5,
        )],
        0,
    )
    .unwrap();
    dwindle_model
        .set_workspace_layout_mode(0, 1, LayoutMode::Dwindle)
        .unwrap();
    dwindle_model
        .open_window(WindowId(1), None, Some(0), Some(1), None)
        .unwrap();
    dwindle_model
        .open_window(WindowId(2), None, Some(0), Some(1), None)
        .unwrap();
    dwindle_model.focus_window(WindowId(1)).unwrap();
    dwindle_model.preselect(Some(Direction::Left));
    dwindle_model
        .open_window(WindowId(3), None, Some(0), Some(1), None)
        .unwrap();
    let r1 = tile(&dwindle_model, 1);
    let r2 = tile(&dwindle_model, 2);
    let r3 = tile(&dwindle_model, 3);

    dwindle_model.toggle_monocle();
    dwindle_model.focus_window(WindowId(2)).unwrap();
    dwindle_model.swap_direction(Direction::Left).unwrap();
    dwindle_model.toggle_monocle();

    // Window 1 did not participate in the swap and must keep its exact rect; 2 and 3 traded rects.
    assert_eq!(tile(&dwindle_model, 1), r1);
    assert_eq!(tile(&dwindle_model, 2), r3);
    assert_eq!(tile(&dwindle_model, 3), r2);
}

#[test]
fn toggle_monocle_off_picks_up_updated_profile_default() {
    let mut model = WorkspaceModel::new(
        vec![spec(
            "main",
            Rect::new(0, 0, 1200, 800),
            Rect::new(0, 0, 1200, 800),
            10,
            5,
        )],
        0,
    )
    .unwrap();
    let initial = MotionConfig::from_toml_str(
        r#"
        [[workspaces]]
        name = "work"
        monitor = 0
        workspace = 1
        mode = "rows"
        "#,
    )
    .unwrap();
    model.follow_config(None, &initial, false);
    assert_eq!(model.workspace_layout_mode(0, 1), Some(LayoutMode::Rows));

    model.toggle_monocle();
    assert_eq!(model.workspace_layout_mode(0, 1), Some(LayoutMode::Monocle));

    // Reload with the workspace profile's default changed to grid while Monocle is active.
    let updated = MotionConfig::from_toml_str(
        r#"
        [[workspaces]]
        name = "work"
        monitor = 0
        workspace = 1
        mode = "grid"
        "#,
    )
    .unwrap();
    model.follow_config(Some(&initial.layout), &updated, false);
    assert_eq!(model.workspace_layout_mode(0, 1), Some(LayoutMode::Monocle));

    // Toggling Monocle off restores the updated profile default (Grid), not the stale Rows.
    model.toggle_monocle();
    assert_eq!(model.workspace_layout_mode(0, 1), Some(LayoutMode::Grid));
}
