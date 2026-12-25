pub mod actor;
pub mod help_model;
pub mod ipc;
pub mod state;
pub mod tray;
pub mod tray_icon_gen;
pub mod win32_ui;

pub mod slint_ui {
    #![allow(clippy::all)]
    slint::include_modules!();
}

#[cfg(test)]
mod visual_tests {
    use crate::help_model;
    use crate::slint_ui::{CurvePointItem, EcByteCell, EcTraceRow, MainWindow, SensorItem};
    use slint::platform::software_renderer::{
        MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
    };
    use slint::platform::{Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent};
    use slint::{
        Color, ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, SharedString, VecModel,
    };
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    thread_local! {
        static LAST_SW_WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
        static HEADLESS_CLOCK_MS: AtomicU64 = const { AtomicU64::new(0) };
    }

    struct HeadlessSoftwarePlatform;

    impl Platform for HeadlessSoftwarePlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            let sw = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            LAST_SW_WINDOW.with(|cell| *cell.borrow_mut() = Some(sw.clone()));
            Ok(sw)
        }

        fn duration_since_start(&self) -> Duration {
            Duration::from_millis(HEADLESS_CLOCK_MS.with(|c| c.load(Ordering::Relaxed)))
        }
    }

    fn advance_headless_clock(ms: u64) {
        HEADLESS_CLOCK_MS.with(|c| c.fetch_add(ms, Ordering::Relaxed));
        slint::platform::update_timers_and_animations();
    }

    fn create_headless_window(w: u32, h: u32) -> (MainWindow, Rc<MinimalSoftwareWindow>) {
        // Slint's GLOBAL_CONTEXT is thread-local, so each test thread sets its own platform.
        let _ = slint::platform::set_platform(Box::new(HeadlessSoftwarePlatform));
        let main_window = MainWindow::new().expect("Create headless Slint MainWindow");
        let sw_window = LAST_SW_WINDOW
            .with(|cell| cell.borrow_mut().take())
            .expect("MinimalSoftwareWindow created by platform");
        sw_window.set_size(PhysicalSize::new(w, h));
        (main_window, sw_window)
    }

    fn populate_demo_state(w: &MainWindow) {
        w.set_product_name("HP OMEN 16 (2022, i9-12900H)".into());
        w.set_board_id("8A4C".into());
        w.set_preset_display_name("Omen 16 (2022)".into());
        w.set_temp_policy_label("CPU Package (EC + BIOS Peak)".into());
        w.set_active_guards_summary("Glitch + AC Guard".into());
        w.set_unknown_model(false);
        w.set_is_admin(true);
        w.set_ec_available(true);
        w.set_bios_available(true);
        w.set_has_max_fan_freeze(false);
        w.set_power_source("AC Adapter (98%)".into());
        w.set_status_message("Hardware operating normally.".into());

        w.set_cpu_temp_str("68".into());
        w.set_cpu_temp_progress(0.68);
        w.set_cpu_temp_raw(68);
        w.set_gpu_parked(false);
        w.set_gpu_temp_observed(true);
        w.set_gpu_temp_str("61".into());
        w.set_gpu_temp_progress(0.61);
        w.set_gpu_temp_raw(61);
        w.set_cpu_rpm_str("3400".into());
        w.set_cpu_rpm_progress(3400.0 / 6000.0);
        w.set_gpu_rpm_str("3600".into());
        w.set_gpu_rpm_progress(3600.0 / 6000.0);
        w.set_fan_level_cpu(34);
        w.set_fan_level_gpu(36);
        w.set_fan_writable_ceiling(55);
        w.set_manual_fan_percent(62);
        w.set_current_fan_mode("Performance".into());
        w.set_active_fan_program("Power".into());
        w.set_fan_program_names(ModelRc::new(VecModel::from(vec![
            SharedString::from("Power"),
            SharedString::from("Silent"),
            SharedString::from("Balanced"),
        ])));

        let sensors = vec![
            SensorItem { name: "CPUT".into(), friendly_name: "CPU".into(), source: "EC".into(), reg_hex: "0x57".into(), temp_str: "68°C".into(), use_flag: true, hot: false },
            SensorItem { name: "GPTM".into(), friendly_name: "GPU".into(), source: "EC".into(), reg_hex: "0xB7".into(), temp_str: "61°C".into(), use_flag: true, hot: false },
            SensorItem { name: "BIOS".into(), friendly_name: "Package".into(), source: "BIOS".into(), reg_hex: "WMI".into(), temp_str: "67°C".into(), use_flag: true, hot: false },
            SensorItem { name: "RTMP".into(), friendly_name: "Board".into(), source: "EC".into(), reg_hex: "0x58".into(), temp_str: "52°C".into(), use_flag: true, hot: false },
            SensorItem { name: "TMP1".into(), friendly_name: "Chassis".into(), source: "EC".into(), reg_hex: "0x59".into(), temp_str: "49°C".into(), use_flag: true, hot: false },
            SensorItem { name: "TNT2".into(), friendly_name: "Aux 2".into(), source: "EC".into(), reg_hex: "0x47".into(), temp_str: "84°C".into(), use_flag: false, hot: false },
            SensorItem { name: "TNT3".into(), friendly_name: "Aux 3".into(), source: "EC".into(), reg_hex: "0x48".into(), temp_str: "97°C".into(), use_flag: false, hot: true },
            SensorItem { name: "TNT4".into(), friendly_name: "Aux 4".into(), source: "EC".into(), reg_hex: "0x49".into(), temp_str: "N/A".into(), use_flag: false, hot: false },
            SensorItem { name: "TNT5".into(), friendly_name: "Aux 5".into(), source: "EC".into(), reg_hex: "0x4B".into(), temp_str: "N/A".into(), use_flag: false, hot: false },
        ];
        w.set_sensors(ModelRc::new(VecModel::from(sensors)));

        let curve = vec![
            CurvePointItem { temp: 0, next_temp: 45, cpu: 14, gpu: 12 },
            CurvePointItem { temp: 45, next_temp: 60, cpu: 24, gpu: 22 },
            CurvePointItem { temp: 60, next_temp: 75, cpu: 36, gpu: 34 },
            CurvePointItem { temp: 75, next_temp: 85, cpu: 46, gpu: 45 },
            CurvePointItem { temp: 85, next_temp: 100, cpu: 55, gpu: 55 },
        ];
        w.set_curve_points(ModelRc::new(VecModel::from(curve)));
        w.set_selected_program_name("Power".into());
        w.set_editing_fan_mode("Performance".into());
        w.set_editing_gpu_power("Maximum".into());

        w.set_gpu_mode("Hybrid".into());
        w.set_gpu_mode_supported(true);
        w.set_gpu_power("Maximum".into());
        w.set_pl1_limit(65);
        w.set_pl4_limit(115);
        w.set_current_refresh_hz(165);
        w.set_preset_refresh_high(165);
        w.set_preset_refresh_low(60);
        w.set_battery_care_available(true);
        w.set_battery_care_setting_name("Adaptive Battery Extender".into());
        w.set_is_adaptive_extender_only(true);
        w.set_battery_care_str("80%".into());

        w.set_backlight_enabled(true);
        w.set_kbd_color_supported(true);
        w.set_kbd_backlight_supported(true);
        w.set_zone0_color(Color::from_rgb_u8(0x03, 0xEF, 0x9B));
        w.set_zone1_color(Color::from_rgb_u8(0x41, 0x82, 0xC9));
        w.set_zone2_color(Color::from_rgb_u8(0x88, 0x04, 0xFF));
        w.set_zone3_color(Color::from_rgb_u8(0xFF, 0x2A, 0x5F));
        w.set_selected_rgb_zone(3);
        w.set_rgb_slider_r(0xFF);
        w.set_rgb_slider_g(0x2A);
        w.set_rgb_slider_b(0x5F);
        w.set_hex_input("03EF9B:4182C9:8804FF:FF2A5F".into());
        w.set_color_preset_names(ModelRc::new(VecModel::from(vec![
            SharedString::from("DefaultApp"),
            SharedString::from("DefaultOem"),
            SharedString::from("Aurora"),
        ])));

        let ec_cells: Vec<EcByteCell> = (0..256)
            .map(|i| {
                let val = match i {
                    0x34 => 0x22,
                    0x35 => 0x24,
                    0x57 => 0x44,
                    0x62 => 0x06,
                    0x95 => 0x31,
                    0xB0 => 0x48,
                    0xB1 => 0x0D,
                    0xB2 => 0x10,
                    0xB3 => 0x0E,
                    0xB7 => 0x3D,
                    _ => ((i * 7) % 32) as u8,
                };
                EcByteCell {
                    addr: i,
                    hex: format!("{:02X}", val).into(),
                    changed: matches!(i, 0x57 | 0xB0 | 0xB1 | 0xB7),
                }
            })
            .collect();
        w.set_ec_bytes(ModelRc::new(VecModel::from(ec_cells)));
        w.set_ec_last_read_str("0x57 = 0x44 (68)".into());
        w.set_ec_trace_rows(ModelRc::new(VecModel::from(vec![
            EcTraceRow { delta: "0 ms".into(), op: "READ".into(), reg: "0x57".into(), val: "0x44".into() },
            EcTraceRow { delta: "-12 ms".into(), op: "READ".into(), reg: "0xB0".into(), val: "0x48".into() },
            EcTraceRow { delta: "-28 ms".into(), op: "WRITE".into(), reg: "0x34".into(), val: "0x22".into() },
        ])));

        // Populate Help & Manual directly from canonical embedded docs/MANUAL.md
        help_model::init_help_view(w);
        help_model::load_help_topic(w, "fan");
    }

    fn render_and_check(
        sw_window: &MinimalSoftwareWindow,
        w: usize,
        h: usize,
        buf: &mut [PremultipliedRgbaColor],
    ) -> (u64, Vec<u8>) {
        sw_window.request_redraw();
        slint::platform::update_timers_and_animations();
        let rendered = sw_window.draw_if_needed(|renderer| {
            renderer.render(buf, w);
        });
        assert!(rendered, "Slint software renderer failed to draw frame");

        let mut rgba = Vec::with_capacity(w * h * 4);
        let mut checksum = 0u64;
        let mut non_bg_pixels = 0usize;
        for px in buf.iter() {
            rgba.push(px.red);
            rgba.push(px.green);
            rgba.push(px.blue);
            rgba.push(255);
            checksum = checksum
                .wrapping_mul(31)
                .wrapping_add(u64::from(px.red))
                .wrapping_add(u64::from(px.green) << 8)
                .wrapping_add(u64::from(px.blue) << 16);
            if px.red != 0x07 || px.green != 0x09 || px.blue != 0x0f {
                non_bg_pixels += 1;
            }
        }
        assert!(
            non_bg_pixels > 40_000,
            "Frame rendered mostly blank ({} non-bg px at {}x{})",
            non_bg_pixels,
            w,
            h
        );
        (checksum, rgba)
    }

    #[test]
    fn test_software_renderer_all_7_tabs_and_min_width_render_cleanly() {
        const W: usize = 1100;
        const H: usize = 720;

        let (main_window, sw_window) = create_headless_window(W as u32, H as u32);
        populate_demo_state(&main_window);
        main_window.show().expect("Show headless window");

        let out_dir: Option<PathBuf> = std::env::var_os("OMENMON_SNAPSHOT_DIR").map(PathBuf::from);
        let tabs: &[(i32, bool, &str)] = &[
            (0, false, "tab0_dashboard.png"),
            (1, false, "tab1_fan_curves.png"),
            (2, false, "tab2_power_gpu.png"),
            (3, false, "tab3_lighting.png"),
            (4, true, "tab4_ec_registers.png"),
            (5, false, "tab5_settings.png"),
            (6, false, "tab6_help.png"),
        ];

        let prev_checksum = RefCell::new(0u64);
        let mut buf = vec![PremultipliedRgbaColor::default(); W * H];

        for &(tab_idx, adv_mode, filename) in tabs {
            main_window.set_advanced_mode(adv_mode);
            main_window.set_active_tab(tab_idx);
            let (checksum, rgba) = render_and_check(&sw_window, W, H, &mut buf);
            assert_ne!(
                checksum,
                *prev_checksum.borrow(),
                "Tab {} rendered identically to previous tab",
                tab_idx
            );
            *prev_checksum.borrow_mut() = checksum;

            if let Some(ref dir) = out_dir {
                std::fs::create_dir_all(dir).expect("Create snapshot dir");
                let img = image::RgbaImage::from_raw(W as u32, H as u32, rgba)
                    .expect("Build RGBA image");
                img.save(dir.join(filename))
                    .expect("Save rendered tab PNG snapshot");
            }
        }

        // Verify Help search filtering updates topics & renders cleanly
        help_model::update_help_search(&main_window, "freeze");
        main_window.set_help_search_query("freeze".into());
        main_window.set_active_tab(6);
        let (search_checksum, _) = render_and_check(&sw_window, W, H, &mut buf);
        assert_ne!(search_checksum, *prev_checksum.borrow());

        // Verify all 7 dialogs + toast-above-modal render cleanly at 1100x720
        main_window.set_active_tab(0);
        main_window.set_diag_title("Diagnostic Report".into());
        main_window.set_diag_markdown("# Sample Diagnostics\n- Board: 8A4C".into());
        main_window.set_autocal_report("# AutoCal Report\n- CPU Reg: 0xB0".into());
        let mut prev_dlg = 0u64;
        for dlg in 1..=7 {
            main_window.set_active_dialog(dlg);
            let (dlg_cs, _) = render_and_check(&sw_window, W, H, &mut buf);
            assert_ne!(dlg_cs, prev_dlg, "Dialog {} rendered identically", dlg);
            prev_dlg = dlg_cs;
        }
        main_window.set_active_dialog(2);
        let (dlg2_no_toast, _) = render_and_check(&sw_window, W, H, &mut buf);
        main_window.set_toast_title("Copied to Clipboard".into());
        main_window.set_toast_body("Diagnostics copied.".into());
        main_window.set_toast_visible(true);
        let (dlg2_with_toast, _) = render_and_check(&sw_window, W, H, &mut buf);
        assert_ne!(
            dlg2_with_toast, dlg2_no_toast,
            "Toast must render visibly above open modal dialog"
        );
        main_window.set_toast_visible(false);
        main_window.set_active_dialog(0);

        // Verify narrow minimum window size (880x600) renders every tab & dialog cleanly
        const NW: usize = 880;
        const NH: usize = 600;
        sw_window.set_size(PhysicalSize::new(NW as u32, NH as u32));
        main_window.set_help_search_query("".into());
        help_model::update_help_search(&main_window, "");
        help_model::load_help_topic(&main_window, "fan");
        let mut narrow_buf = vec![PremultipliedRgbaColor::default(); NW * NH];
        for &(tab_idx, adv_mode, _) in tabs {
            main_window.set_advanced_mode(adv_mode);
            main_window.set_active_tab(tab_idx);
            let _ = render_and_check(&sw_window, NW, NH, &mut narrow_buf);
        }
        for dlg in [1, 2, 3, 6] {
            main_window.set_active_dialog(dlg);
            let _ = render_and_check(&sw_window, NW, NH, &mut narrow_buf);
        }
    }

    fn drag_slider_probe(
        sw_window: &MinimalSoftwareWindow,
        dims: (usize, usize),
        buf: &mut [PremultipliedRgbaColor],
        y_range: std::ops::RangeInclusive<i32>,
        x_span: (f32, f32),
        mut check_changed: impl FnMut() -> bool,
    ) -> bool {
        let (w, h) = dims;
        let (x_start, x_end) = x_span;
        for y in y_range.step_by(8) {
            let yf = y as f32;
            sw_window.dispatch_event(WindowEvent::PointerPressed {
                position: LogicalPosition::new(x_start, yf),
                button: PointerEventButton::Left,
            });
            sw_window.dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(x_end, yf),
            });
            sw_window.dispatch_event(WindowEvent::PointerReleased {
                position: LogicalPosition::new(x_end, yf),
                button: PointerEventButton::Left,
            });
            let _ = render_and_check(sw_window, w, h, buf);
            if check_changed() {
                return true;
            }
        }
        false
    }

    fn blur_focus(sw_window: &MinimalSoftwareWindow) {
        sw_window.dispatch_event(WindowEvent::PointerPressed {
            position: LogicalPosition::new(300.0, 20.0),
            button: PointerEventButton::Left,
        });
        sw_window.dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(300.0, 20.0),
            button: PointerEventButton::Left,
        });
        sw_window.dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(10.0, 10.0),
        });
    }

    #[test]
    fn test_two_way_slider_sync_after_drag_and_programmatic_reset() {
        const W: usize = 1100;
        const H: usize = 720;
        let (w, sw) = create_headless_window(W as u32, H as u32);
        populate_demo_state(&w);
        w.show().expect("Show headless window");
        let mut buf = vec![PremultipliedRgbaColor::default(); W * H];

        // 1. Dashboard manual_fan_percent slider: drag from 0 -> >50, then programmatic reset to 0
        w.set_active_tab(0);
        w.set_manual_fan_percent(0);
        advance_headless_clock(500);
        let (dash_zero_cs, _) = render_and_check(&sw, W, H, &mut buf);
        let dragged_fan =
            drag_slider_probe(&sw, (W, H), &mut buf, 450..=660, (260.0, 900.0), || {
                w.get_manual_fan_percent() > 20
            });
        assert!(dragged_fan, "Should drag manual_fan_percent slider thumb");
        assert!(!w.get_manual_fan_dragging());
        blur_focus(&sw);
        advance_headless_clock(500);
        let (dash_dragged_cs, _) = render_and_check(&sw, W, H, &mut buf);
        assert_ne!(dash_dragged_cs, dash_zero_cs);

        w.set_manual_fan_percent(0);
        advance_headless_clock(500);
        let (dash_reset_cs, _) = render_and_check(&sw, W, H, &mut buf);
        assert_eq!(w.get_manual_fan_percent(), 0);
        assert_ne!(
            dash_reset_cs, dash_dragged_cs,
            "manual_fan_percent slider thumb must visually move when reset to 0 after drag"
        );
        // Compare against a fresh 0 state after a second set(50)->set(0) cycle to ensure exact convergence
        w.set_manual_fan_percent(50);
        advance_headless_clock(500);
        let (dash_mid_cs, _) = render_and_check(&sw, W, H, &mut buf);
        assert_ne!(dash_mid_cs, dash_reset_cs);
        w.set_manual_fan_percent(0);
        advance_headless_clock(500);
        let (dash_reset_again_cs, _) = render_and_check(&sw, W, H, &mut buf);
        assert_eq!(dash_reset_again_cs, dash_reset_cs);

        // 2. Power & GPU pl1_limit slider: drag 65 -> >90, then programmatic reset to 65
        w.set_active_tab(2);
        w.set_pl1_limit(65);
        w.set_pl4_limit(115);
        advance_headless_clock(500);
        let (pl_init_cs, _) = render_and_check(&sw, W, H, &mut buf);
        let dragged_pl1 =
            drag_slider_probe(&sw, (W, H), &mut buf, 290..=450, (400.0, 920.0), || {
                w.get_pl1_limit() > 80
            });
        assert!(dragged_pl1, "Should drag pl1_limit slider thumb");
        assert!(!w.get_pl_slider_dragging());
        blur_focus(&sw);
        advance_headless_clock(500);
        let (pl_dragged_cs, _) = render_and_check(&sw, W, H, &mut buf);
        assert_ne!(pl_dragged_cs, pl_init_cs);

        w.set_pl1_limit(65);
        advance_headless_clock(500);
        let (pl_reset_cs, _) = render_and_check(&sw, W, H, &mut buf);
        assert_eq!(w.get_pl1_limit(), 65);
        assert_ne!(pl_reset_cs, pl_dragged_cs);
        w.set_pl1_limit(100);
        advance_headless_clock(500);
        let (pl_100_cs, _) = render_and_check(&sw, W, H, &mut buf);
        assert_ne!(pl_100_cs, pl_reset_cs);
        w.set_pl1_limit(65);
        advance_headless_clock(500);
        let (pl_reset_again_cs, _) = render_and_check(&sw, W, H, &mut buf);
        assert_eq!(pl_reset_again_cs, pl_reset_cs);

        // 3. Lighting rgb_slider_r slider: drag 255 -> <150, then programmatic reset to 255
        w.set_active_tab(3);
        w.set_rgb_slider_r(255);
        advance_headless_clock(500);
        let (rgb_init_cs, _) = render_and_check(&sw, W, H, &mut buf);
        let dragged_r =
            drag_slider_probe(&sw, (W, H), &mut buf, 230..=360, (880.0, 380.0), || {
                w.get_rgb_slider_r() < 150
            });
        assert!(dragged_r, "Should drag rgb_slider_r slider thumb");
        assert!(!w.get_rgb_slider_dragging());
        blur_focus(&sw);
        advance_headless_clock(500);
        let (rgb_dragged_cs, _) = render_and_check(&sw, W, H, &mut buf);
        assert_ne!(rgb_dragged_cs, rgb_init_cs);

        w.set_rgb_slider_r(255);
        advance_headless_clock(500);
        let (rgb_reset_cs, _) = render_and_check(&sw, W, H, &mut buf);
        assert_eq!(w.get_rgb_slider_r(), 255);
        assert_ne!(rgb_reset_cs, rgb_dragged_cs);
        w.set_rgb_slider_r(40);
        advance_headless_clock(500);
        let (rgb_40_cs, _) = render_and_check(&sw, W, H, &mut buf);
        assert_ne!(rgb_40_cs, rgb_reset_cs);
        w.set_rgb_slider_r(255);
        advance_headless_clock(500);
        let (rgb_reset_again_cs, _) = render_and_check(&sw, W, H, &mut buf);
        assert_eq!(rgb_reset_again_cs, rgb_reset_cs);
    }

    #[test]
    fn test_esc_on_focused_text_input_blurs_without_hiding_and_second_esc_hides() {
        const W: usize = 1100;
        const H: usize = 720;
        let (w, sw) = create_headless_window(W as u32, H as u32);
        populate_demo_state(&w);
        w.set_active_tab(6); // Help tab has prominent search TextInput at top
        w.show().expect("Show headless window");

        let hide_count = Arc::new(AtomicUsize::new(0));
        let hide_count_cb = Arc::clone(&hide_count);
        w.on_hide_window_requested(move || {
            hide_count_cb.fetch_add(1, Ordering::SeqCst);
        });

        let mut buf = vec![PremultipliedRgbaColor::default(); W * H];
        let _ = render_and_check(&sw, W, H, &mut buf);

        // Click into the Help search TextInput
        sw.dispatch_event(WindowEvent::PointerPressed {
            position: LogicalPosition::new(350.0, 88.0),
            button: PointerEventButton::Left,
        });
        sw.dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(350.0, 88.0),
            button: PointerEventButton::Left,
        });
        sw.dispatch_event(WindowEvent::KeyPressed {
            text: "a".into(),
        });
        sw.dispatch_event(WindowEvent::KeyReleased {
            text: "a".into(),
        });
        assert_eq!(
            w.get_help_search_query().as_str(),
            "a",
            "Typing after clicking search box must go to TextInput"
        );

        // First Esc blurs TextInput and MUST NOT hide the window
        let esc: SharedString = slint::platform::Key::Escape.into();
        sw.dispatch_event(WindowEvent::KeyPressed { text: esc.clone() });
        sw.dispatch_event(WindowEvent::KeyReleased { text: esc.clone() });
        assert_eq!(
            hide_count.load(Ordering::SeqCst),
            0,
            "First Esc while typing in TextInput must blur without hiding app"
        );

        // Second Esc with idle focus hides window
        sw.dispatch_event(WindowEvent::KeyPressed { text: esc.clone() });
        sw.dispatch_event(WindowEvent::KeyReleased { text: esc });
        assert_eq!(
            hide_count.load(Ordering::SeqCst),
            1,
            "Second Esc when no TextInput is focused must request hide"
        );
    }
}
