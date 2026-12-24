pub(crate) const DEFAULT_SIZE: [f32; 2] = [520.0, 350.0];
pub(crate) const MIN_SIZE: [f32; 2] = [420.0, 280.0];
const MAX_DIMENSION: f32 = 16_384.0;

#[derive(Debug, PartialEq)]
pub(super) enum WindowAction {
    None,
    Show,
    Hide,
    Quit,
}

pub(super) fn apply_visibility(
    ctx: &egui::Context,
    show_requested: bool,
    hide_to_tray: bool,
    force_quit: bool,
    restore_size: [f32; 2],
) -> WindowAction {
    if force_quit {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        return WindowAction::Quit;
    }
    if show_requested {
        // A tray request received during this frame must win over an old
        // close-to-tray event. Emit all visibility commands on the UI thread.
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        if ctx.input(|i| i.viewport().minimized == Some(true)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        }
        let collapsed = ctx.input(|i| {
            let viewport = i.viewport();
            viewport.minimized != Some(true)
                && viewport.maximized != Some(true)
                && viewport.fullscreen != Some(true)
                && viewport
                    .inner_rect
                    .is_some_and(|rect| !valid_size([rect.width(), rect.height()]))
        });
        if collapsed {
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(MIN_SIZE.into()));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                startup_size(Some(restore_size[0]), Some(restore_size[1])).into(),
            ));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        return WindowAction::Show;
    }
    let close = ctx.input(|i| i.viewport().close_requested());
    if close && !hide_to_tray {
        return WindowAction::Quit;
    }
    if hide_to_tray && (close || ctx.input(|i| i.viewport().minimized == Some(true))) {
        if close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        return WindowAction::Hide;
    }
    WindowAction::None
}

fn valid_size(size: [f32; 2]) -> bool {
    size.iter()
        .zip(MIN_SIZE)
        .all(|(&value, min)| value.is_finite() && value >= min && value <= MAX_DIMENSION)
}

pub(crate) fn startup_size(width: Option<f32>, height: Option<f32>) -> [f32; 2] {
    let size = [
        width.unwrap_or(DEFAULT_SIZE[0]),
        height.unwrap_or(DEFAULT_SIZE[1]),
    ];
    if valid_size(size) {
        size
    } else {
        DEFAULT_SIZE
    }
}

/// Native recovery uses the window's DPI, not a stale egui viewport snapshot.
/// None means keep a healthy client size, or the HWND/DPI could not be read.
pub(super) fn native_recovery_size(
    client_size: [i32; 2],
    dpi: u32,
    restore_size: [f32; 2],
) -> Option<[i32; 2]> {
    if dpi == 0 {
        return None;
    }
    let scale = dpi as f32 / 96.0;
    if valid_size([client_size[0] as f32 / scale, client_size[1] as f32 / scale]) {
        return None;
    }
    let size = startup_size(Some(restore_size[0]), Some(restore_size[1]));
    let pixels = size.map(|side| (side * scale).round());
    pixels
        .iter()
        .all(|side| *side >= 1.0 && *side < i32::MAX as f32)
        .then(|| pixels.map(|side| side as i32))
}

/// Keep only usable normal-window geometry. Hidden, minimized and maximized
/// viewports must not overwrite the size used for the next launch.
pub(super) fn remember_normal_size(
    config: &mut crate::service::config::AppConfig,
    viewport: &egui::ViewportInfo,
    hidden: bool,
) {
    if hidden
        || viewport.minimized == Some(true)
        || viewport.maximized == Some(true)
        || viewport.fullscreen == Some(true)
    {
        return;
    }
    if let Some(rect) = viewport.inner_rect {
        let size = [rect.width(), rect.height()];
        if valid_size(size) {
            config.window_width = Some(size[0]);
            config.window_height = Some(size[1]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visibility_output(close: bool, minimized: bool, force_quit: bool) -> egui::LogicOutput {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        let viewport = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        viewport.minimized = Some(minimized);
        viewport.maximized = Some(!minimized);
        if close {
            viewport.events.push(egui::ViewportEvent::Close);
        }
        ctx.run_logic(&input, |ctx| {
            apply_visibility(ctx, true, true, force_quit, DEFAULT_SIZE);
        })
    }

    #[test]
    fn minimizing_hides_only_with_an_enabled_tray() {
        for enabled in [false, true] {
            let ctx = egui::Context::default();
            let mut input = egui::RawInput::default();
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .minimized = Some(true);
            let output = ctx.run_logic(&input, |ctx| {
                let action = apply_visibility(ctx, false, enabled, false, DEFAULT_SIZE);
                assert_eq!(
                    action,
                    if enabled {
                        WindowAction::Hide
                    } else {
                        WindowAction::None
                    }
                );
            });
            let commands = output.viewport_commands.get(&egui::ViewportId::ROOT);
            if enabled {
                assert_eq!(
                    commands.unwrap().as_slice(),
                    &[egui::ViewportCommand::Visible(false)]
                );
            } else {
                assert!(commands.is_none());
            }
        }
    }

    #[test]
    fn tray_show_wins_over_a_pending_hide() {
        let output = visibility_output(true, false, false);
        let commands = &output.viewport_commands[&egui::ViewportId::ROOT];
        assert!(commands
            .iter()
            .any(|cmd| matches!(cmd, egui::ViewportCommand::CancelClose)));
        assert!(commands
            .iter()
            .any(|cmd| matches!(cmd, egui::ViewportCommand::Visible(true))));
        assert!(!commands
            .iter()
            .any(|cmd| matches!(cmd, egui::ViewportCommand::Visible(false))));
    }

    #[test]
    fn showing_maximized_window_does_not_restore_normal_geometry() {
        let output = visibility_output(false, false, false);
        assert!(!output.viewport_commands[&egui::ViewportId::ROOT]
            .iter()
            .any(|cmd| matches!(cmd, egui::ViewportCommand::Minimized(false))));
    }

    #[test]
    fn showing_minimized_window_restores_and_forced_quit_still_exits() {
        let output = visibility_output(false, true, false);
        assert!(output.viewport_commands[&egui::ViewportId::ROOT]
            .iter()
            .any(|cmd| matches!(cmd, egui::ViewportCommand::Minimized(false))));
        let output = visibility_output(true, true, true);
        let commands = &output.viewport_commands[&egui::ViewportId::ROOT];
        assert!(commands
            .iter()
            .any(|cmd| matches!(cmd, egui::ViewportCommand::Close)));
        assert!(!commands
            .iter()
            .any(|cmd| matches!(cmd, egui::ViewportCommand::CancelClose)));
    }

    #[test]
    fn show_repairs_a_collapsed_running_window_with_the_last_normal_size() {
        for size in [[0.0, 0.0], [2.4, 2.4], [100.0, 5.0]] {
            let ctx = egui::Context::default();
            let mut input = egui::RawInput::default();
            let viewport = input.viewports.entry(egui::ViewportId::ROOT).or_default();
            viewport.inner_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into()));
            viewport.minimized = Some(false);
            viewport.maximized = Some(false);
            let output = ctx.run_logic(&input, |ctx| {
                apply_visibility(ctx, true, true, false, [800.0, 600.0]);
            });
            let commands = &output.viewport_commands[&egui::ViewportId::ROOT];
            assert!(commands.iter().any(|cmd|
                matches!(cmd, egui::ViewportCommand::InnerSize(size) if *size == egui::vec2(800.0, 600.0))
            ), "collapsed client {size:?} must get a usable size");
        }
    }

    #[test]
    fn show_preserves_normal_maximized_fullscreen_and_minimized_geometry() {
        for (size, minimized, maximized, fullscreen) in [
            (Some([800.0, 600.0]), false, false, false),
            (Some([2.4, 2.4]), false, true, false),
            (Some([2.4, 2.4]), false, false, true),
            (None, true, false, false),
            (None, false, false, false),
        ] {
            let ctx = egui::Context::default();
            let mut input = egui::RawInput::default();
            let viewport = input.viewports.entry(egui::ViewportId::ROOT).or_default();
            viewport.inner_rect =
                size.map(|size| egui::Rect::from_min_size(egui::Pos2::ZERO, size.into()));
            viewport.minimized = Some(minimized);
            viewport.maximized = Some(maximized);
            viewport.fullscreen = Some(fullscreen);
            let output = ctx.run_logic(&input, |ctx| {
                apply_visibility(ctx, true, true, false, DEFAULT_SIZE);
            });
            assert!(!output.viewport_commands[&egui::ViewportId::ROOT]
                .iter()
                .any(|cmd| matches!(
                    cmd,
                    egui::ViewportCommand::InnerSize(_) | egui::ViewportCommand::MinInnerSize(_)
                )));
        }
    }

    #[test]
    fn native_recovery_scales_saved_or_default_size_to_window_dpi() {
        assert_eq!(
            native_recovery_size([0, 0], 120, [800.0, 600.0]),
            Some([1000, 750])
        );
        assert_eq!(
            native_recovery_size([3, 3], 120, [2.4, f32::NAN]),
            Some([650, 438])
        );
        assert_eq!(native_recovery_size([0, 0], 0, DEFAULT_SIZE), None);
    }

    #[test]
    fn native_recovery_preserves_healthy_sizes_at_each_dpi() {
        for dpi in [96, 120, 144, 192] {
            let scale = dpi as f32 / 96.0;
            for size in [MIN_SIZE, DEFAULT_SIZE, [800.0, 600.0]] {
                let pixels = size.map(|side| (side * scale).round() as i32);
                assert_eq!(native_recovery_size(pixels, dpi, DEFAULT_SIZE), None);
            }
        }
    }

    #[test]
    fn tiny_saved_window_recovers_to_default_size() {
        assert_eq!(startup_size(Some(2.4000015), Some(2.4000015)), DEFAULT_SIZE);
    }

    #[test]
    fn valid_saved_size_is_preserved() {
        assert_eq!(startup_size(Some(800.0), Some(600.0)), [800.0, 600.0]);
        assert_eq!(startup_size(None, None), DEFAULT_SIZE);
    }

    #[test]
    fn unusable_saved_sizes_recover() {
        for value in [0.0, -1.0, 2.4, f32::NAN, f32::INFINITY, 100_000.0] {
            assert_eq!(startup_size(Some(value), Some(600.0)), DEFAULT_SIZE);
            assert_eq!(startup_size(Some(800.0), Some(value)), DEFAULT_SIZE);
        }
    }

    #[test]
    fn transient_geometry_does_not_replace_normal_size() {
        let mut config = crate::service::config::AppConfig::default();
        let mut viewport = egui::ViewportInfo {
            inner_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        remember_normal_size(&mut config, &viewport, false);
        for (size, hidden, minimized, maximized) in [
            ([2.4, 2.4], false, false, false),
            ([1920.0, 1080.0], false, false, true),
            ([640.0, 480.0], false, true, false),
            ([640.0, 480.0], true, false, false),
        ] {
            viewport.inner_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into()));
            viewport.minimized = Some(minimized);
            viewport.maximized = Some(maximized);
            remember_normal_size(&mut config, &viewport, hidden);
            assert_eq!(
                [config.window_width.unwrap(), config.window_height.unwrap()],
                [800.0, 600.0]
            );
        }
    }
}
