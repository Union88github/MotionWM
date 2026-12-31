# MotionWM Review Rules

Focus strictly on correctness bugs, race conditions, Win32 safety, and state-restoration invariants. Skip stylistic nits handled by `rustfmt` and `clippy`.

## Desktop & OS State Restoration
- Any mutation to windows, styles (`GWL_STYLE` / `GWL_EXSTYLE`), DWM cloaking, borders, hooks, overlays, or Windows shell surfaces (including the taskbar) must be cleanly reversed on normal stop (`Alt + Shift + Q` / `motionwm stop`), emergency stop, and crash recovery (`RecoveryJournal` / `motionwm recover`).
- Flag any branch or early-return path that can leave user windows stuck hidden, cloaked, off-screen, or missing from Alt+Tab/taskbar after exit or failure.

## Win32 & Animation Loop Safety
- Never perform config parsing, file I/O, or blocking Win32 calls on the animation frame loop.
- Synchronous Win32 calls targeting foreign windows (e.g., `SetWindowLongW`, `SendMessageW`) must guard against hung windows (`IsHungAppWindow`, timeouts, or off-thread execution with in-flight deduplication) so a frozen external app cannot stall the WM.
- Flag races between async/off-thread Win32 state transitions and synchronous state markers or cleanup paths.
- Keep `unsafe` blocks narrow with clear safety invariants (`unsafe_op_in_unsafe_fn` and `unused_must_use` are denied in `Cargo.toml`).

## Config, Settings UI & Shortcuts Sync
- New TOML options in `src/config.rs` must stay backward-compatible (`#[serde(default)]`), be documented in `config.example.toml`, and have matching defaults in `desktop/ui/Settings.cs`.
- New default shortcuts in `src/input.rs` or `src/input/bindings.rs` must be mirrored in `desktop/ui/shortcuts.txt`.
