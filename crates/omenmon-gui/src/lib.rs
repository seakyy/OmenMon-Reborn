pub mod actor;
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
    use crate::slint_ui::{CurvePointItem, EcByteCell, EcTraceRow, MainWindow, SensorItem};
    use slint::platform::software_renderer::{
        MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
    };
    use slint::platform::{Platform, PlatformError, WindowAdapter};
    use slint::{Color, ComponentHandle, ModelRc, PhysicalSize, SharedString, VecModel};
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    struct HeadlessSoftwarePlatform {
        window: Rc<MinimalSoftwareWindow>,
    }

    impl Platform for HeadlessSoftwarePlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(self.window.clone())
        }
    }

    fn populate_demo_state(w: &MainWindow) {
        w.set_product_name("HP OMEN 16 (2022, i9-12900H)".into());
        w.set_board_id("8A4C".into());
        w.set_preset_display_name("Omen 16 (2022)".into());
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
            SensorItem { name: "CPUT".into(), source: "EC".into(), reg_hex: "0x57".into(), temp_str: "68°C".into(), use_flag: true, hot: false },
            SensorItem { name: "GPTM".into(), source: "EC".into(), reg_hex: "0xB7".into(), temp_str: "61°C".into(), use_flag: true, hot: false },
            SensorItem { name: "BIOS".into(), source: "BIOS".into(), reg_hex: "WMI".into(), temp_str: "67°C".into(), use_flag: true, hot: false },
            SensorItem { name: "RTMP".into(), source: "EC".into(), reg_hex: "0x58".into(), temp_str: "52°C".into(), use_flag: true, hot: false },
            SensorItem { name: "TMP1".into(), source: "EC".into(), reg_hex: "0x59".into(), temp_str: "49°C".into(), use_flag: true, hot: false },
            SensorItem { name: "TNT2".into(), source: "EC".into(), reg_hex: "0x47".into(), temp_str: "84°C".into(), use_flag: false, hot: false },
            SensorItem { name: "TNT3".into(), source: "EC".into(), reg_hex: "0x48".into(), temp_str: "97°C".into(), use_flag: false, hot: true },
            SensorItem { name: "TNT4".into(), source: "EC".into(), reg_hex: "0x49".into(), temp_str: "N/A".into(), use_flag: false, hot: false },
            SensorItem { name: "TNT5".into(), source: "EC".into(), reg_hex: "0x4B".into(), temp_str: "N/A".into(), use_flag: false, hot: false },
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
    }

    #[test]
    fn test_software_renderer_all_6_tabs_render_cleanly() {
        const W: usize = 1100;
        const H: usize = 720;

        let sw_window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        sw_window.set_size(PhysicalSize::new(W as u32, H as u32));

        let _ = slint::platform::set_platform(Box::new(HeadlessSoftwarePlatform {
            window: sw_window.clone(),
        }));

        let main_window = MainWindow::new().expect("Create headless Slint MainWindow");
        populate_demo_state(&main_window);
        main_window.show().expect("Show headless window");

        let out_dir: Option<PathBuf> = std::env::var_os("OMENMON_SNAPSHOT_DIR").map(PathBuf::from);
        let tabs: &[(i32, &str)] = &[
            (0, "tab0_dashboard.png"),
            (1, "tab1_fan_curves.png"),
            (2, "tab2_power_gpu.png"),
            (3, "tab3_lighting.png"),
            (4, "tab4_ec_registers.png"),
            (5, "tab5_settings.png"),
        ];

        let prev_checksum = RefCell::new(0u64);
        let mut buf = vec![PremultipliedRgbaColor::default(); W * H];

        for &(tab_idx, filename) in tabs {
            main_window.set_active_tab(tab_idx);
            sw_window.request_redraw();
            slint::platform::update_timers_and_animations();
            let rendered = sw_window.draw_if_needed(|renderer| {
                renderer.render(&mut buf, W);
            });
            assert!(rendered, "Tab {} failed to render", tab_idx);

            let mut rgba = Vec::with_capacity(W * H * 4);
            let mut checksum = 0u64;
            let mut non_bg_pixels = 0usize;
            for px in &buf {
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
                non_bg_pixels > 50_000,
                "Tab {} rendered mostly blank ({} non-bg px)",
                tab_idx,
                non_bg_pixels
            );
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
    }
}
