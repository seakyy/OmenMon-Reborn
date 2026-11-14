use comfy_table::Cell;
use omenmon_core::hw::bios::BiosSession;
use omenmon_core::hw::bios_types::*;
use omenmon_core::hw::wmi_info::WmiInfo;
use crate::format::create_styled_table;

pub fn execute_bios_command(
    fan_mode: Option<String>,
    fan_max: Option<bool>,
    fan_level: Option<String>,
    gpu_mode: Option<String>,
    backlight: Option<bool>,
    color: Option<String>,
    pl1: Option<u8>,
    pl4: Option<u8>,
    xmp: Option<bool>,
    idle: Option<bool>,
) -> anyhow::Result<()> {
    let bios = match BiosSession::connect() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("Error connecting to BIOS WMI interface: {}", e);
            eprintln!("Note: Running as Administrator is required for low-level WMI BIOS methods.");
            return Ok(());
        }
    };

    let mut applied_any = false;

    if let Some(mode_str) = fan_mode {
        if let Some(mode) = FanMode::parse_str(&mode_str) {
            println!("Setting fan performance mode: {:?}", mode);
            if let Err(e) = bios.set_fan_mode(mode) {
                eprintln!("Failed to set fan mode: {}", e);
            } else {
                println!("Fan performance mode successfully updated.");
            }
        } else {
            eprintln!("Unknown fan mode: '{}'. Valid modes: default, performance, cool, quiet", mode_str);
        }
        applied_any = true;
    }

    if let Some(enable) = fan_max {
        println!("Setting maximum fan speed mode: {}", enable);
        if let Err(e) = bios.set_max_fan(enable) {
            eprintln!("Failed to set max fan: {}", e);
        } else {
            println!("Max fan mode updated.");
        }
        applied_any = true;
    }

    if let Some(level_str) = fan_level {
        let parts: Vec<&str> = level_str.split(',').collect();
        if parts.len() == 2 {
            if let (Ok(f1), Ok(f2)) = (parts[0].trim().parse::<u8>(), parts[1].trim().parse::<u8>()) {
                println!("Setting fan levels: CPU={}, GPU={}", f1, f2);
                if let Err(e) = bios.set_fan_level(f1, f2) {
                    eprintln!("Failed to set fan levels: {}", e);
                } else {
                    println!("Fan levels successfully updated.");
                }
            }
        } else {
            eprintln!("Invalid format for fanlevel. Expected 'cpu,gpu' e.g. '35,40'");
        }
        applied_any = true;
    }

    if let Some(gpu_str) = gpu_mode {
        if let Some(mode) = GpuMode::parse_str(&gpu_str) {
            println!("Setting graphics mode: {:?} (requires reboot)", mode);
            if let Err(e) = bios.set_gpu_mode(mode) {
                eprintln!("Failed to set GPU mode: {}", e);
            } else {
                println!("Graphics mode set to {:?}. Please reboot your laptop for changes to take effect.", mode);
            }
        } else {
            eprintln!("Unknown GPU mode: '{}'. Valid modes: hybrid, discrete, optimus", gpu_str);
        }
        applied_any = true;
    }

    if let Some(enable) = backlight {
        let b = if enable { Backlight::On } else { Backlight::Off };
        println!("Setting keyboard backlight: {:?}", b);
        if let Err(e) = bios.set_backlight(b) {
            eprintln!("Failed to set backlight: {}", e);
        } else {
            println!("Keyboard backlight updated.");
        }
        applied_any = true;
    }

    if let Some(hex_str) = color {
        let parts: Vec<&str> = hex_str.split(':').collect();
        let mut table = ColorTable::default();
        if parts.len() == 1 {
            if let Some(c) = RgbColor::from_hex(parts[0]) {
                table.zones = [c; 4];
                println!("Applying static RGB color to all 4 zones: #{:06X}", c.to_u32_rgb());
                if let Err(e) = bios.set_color_table(&table) {
                    eprintln!("Failed to set keyboard colors: {}", e);
                }
            } else {
                eprintln!("Invalid hex color: '{}'. Expected RRGGBB (e.g. FF8800)", hex_str);
            }
        } else if parts.len() == 4 {
            for (i, p) in parts.iter().enumerate() {
                if let Some(c) = RgbColor::from_hex(p) {
                    table.zones[i] = c;
                }
            }
            println!("Applying 4-zone RGB colors: {}", hex_str);
            if let Err(e) = bios.set_color_table(&table) {
                eprintln!("Failed to set keyboard colors: {}", e);
            }
        }
        applied_any = true;
    }

    if let Some(val) = pl1 {
        println!("Setting CPU PL1 limit: {} W", val);
        if let Err(e) = bios.set_cpu_power1(val) {
            eprintln!("Failed to set PL1: {}", e);
        }
        applied_any = true;
    }

    if let Some(val) = pl4 {
        println!("Setting CPU PL4 limit: {} W", val);
        if let Err(e) = bios.set_cpu_power4(val) {
            eprintln!("Failed to set PL4: {}", e);
        }
        applied_any = true;
    }

    if let Some(enable) = xmp {
        println!("Setting memory XMP: {}", enable);
        if let Err(e) = bios.set_memory_xmp(enable) {
            eprintln!("Failed to set memory XMP: {}", e);
        }
        applied_any = true;
    }

    if let Some(enable) = idle {
        println!("Setting idle mode: {}", enable);
        if let Err(e) = bios.set_idle(enable) {
            eprintln!("Failed to set idle mode: {}", e);
        }
        applied_any = true;
    }

    // If no assignment parameters were supplied, query and print all BIOS statuses!
    if !applied_any {
        print_bios_status(&bios);
    }

    Ok(())
}

fn print_bios_status(bios: &BiosSession) {
    let mut table = create_styled_table(&["Property", "Value", "Notes"]);

    // Baseboard info
    if let Ok(wmi) = WmiInfo::connect() {
        if let Ok(bb) = wmi.get_baseboard() {
            table.add_row(vec![
                Cell::new("Baseboard Product"),
                Cell::new(&bb.product),
                Cell::new("Motherboard model identifier"),
            ]);
            table.add_row(vec![
                Cell::new("Manufacturer"),
                Cell::new(&bb.manufacturer),
                Cell::new(""),
            ]);
        }
    }

    if let Ok(date) = bios.get_born_date() {
        table.add_row(vec![
            Cell::new("Born-on Date (BOD)"),
            Cell::new(&date),
            Cell::new("Factory manufacturing date"),
        ]);
    }

    if let Ok(count) = bios.get_fan_count() {
        table.add_row(vec![
            Cell::new("Fan Count"),
            Cell::new(count.to_string()),
            Cell::new("Total cooling fans"),
        ]);
    }

    if let Ok((f1, f2)) = bios.get_fan_level() {
        table.add_row(vec![
            Cell::new("Fan Speed Levels"),
            Cell::new(format!("CPU: 0x{:02X}, GPU: 0x{:02X}", f1, f2)),
            Cell::new("Current active speed setpoints"),
        ]);
    }

    if let Ok(max) = bios.get_max_fan() {
        table.add_row(vec![
            Cell::new("Max Fan Mode"),
            Cell::new(if max { "Enabled" } else { "Disabled" }),
            Cell::new("100% full-throttle override"),
        ]);
    }

    if let Ok(temp) = bios.get_temperature() {
        table.add_row(vec![
            Cell::new("Thermal Sensor"),
            Cell::new(format!("{} °C", temp)),
            Cell::new("BIOS package temperature"),
        ]);
    }

    if let Ok(throttling) = bios.get_throttling() {
        table.add_row(vec![
            Cell::new("Throttling"),
            Cell::new(format!("{:?}", throttling)),
            Cell::new("Performance thermal throttling state"),
        ]);
    }

    if let Ok(gpu_mode) = bios.get_gpu_mode() {
        table.add_row(vec![
            Cell::new("Graphics Mode"),
            Cell::new(format!("{:?}", gpu_mode)),
            Cell::new("Hybrid / Discrete GPU switcher"),
        ]);
    }

    if let Ok(gpu_power) = bios.get_gpu_power() {
        table.add_row(vec![
            Cell::new("GPU Power Profile"),
            Cell::new(format!("Custom TGP: {}, PPAB: {}, State: D{}", gpu_power.custom_tgp, gpu_power.ppab, gpu_power.d_state)),
            Cell::new("Dynamic boost power configuration"),
        ]);
    }

    if let Ok(has_bl) = bios.has_backlight() {
        let bl_status = bios.get_backlight().unwrap_or(Backlight::Off);
        table.add_row(vec![
            Cell::new("Keyboard Backlight"),
            Cell::new(format!("Supported: {}, State: {:?}", has_bl, bl_status)),
            Cell::new(""),
        ]);
    }

    if let Ok(colors) = bios.get_color_table() {
        let color_summary = format!(
            "Z1: #{:06X} | Z2: #{:06X} | Z3: #{:06X} | Z4: #{:06X}",
            colors.zones[0].to_u32_rgb(),
            colors.zones[1].to_u32_rgb(),
            colors.zones[2].to_u32_rgb(),
            colors.zones[3].to_u32_rgb()
        );
        table.add_row(vec![
            Cell::new("RGB Color Zones"),
            Cell::new(color_summary),
            Cell::new("4-zone keyboard backlight colors"),
        ]);
    }

    println!("\n=== HP Omen / Victus BIOS Hardware Status ===\n");
    println!("{}", table);
}
