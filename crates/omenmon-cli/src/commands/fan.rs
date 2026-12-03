use comfy_table::Cell;
use omenmon_core::hw::bios_types::FanMode;
use omenmon_core::hw::platform::Platform;
use crate::format::create_styled_table;

pub fn execute_fan_command(
    set_mode: Option<String>,
    max: Option<bool>,
    level: Option<String>,
) -> anyhow::Result<()> {
    let mut platform = match Platform::new() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Failed to initialize hardware platform: {}", e);
            return Ok(());
        }
    };

    if let Some(mode_str) = set_mode {
        if let Some(mode) = FanMode::parse_str(&mode_str) {
            println!("Setting fan performance mode: {:?}", mode);
            platform.set_fan_mode(mode)?;
            println!("Fan performance mode updated.");
        } else {
            eprintln!("Unknown fan mode: '{}'", mode_str);
        }
    }

    if let Some(enable_max) = max {
        println!("Setting max fan: {}", enable_max);
        platform.set_max_fan(enable_max)?;
        println!("Max fan updated.");
    }

    if let Some(level_str) = level {
        let parts: Vec<&str> = level_str.split(',').collect();
        if parts.len() == 2 {
            if let (Ok(f1), Ok(f2)) = (parts[0].trim().parse::<u8>(), parts[1].trim().parse::<u8>()) {
                println!("Setting fan levels: Fan1={}, Fan2={}", f1, f2);
                platform.set_fan_levels(f1, f2)?;
                println!("Fan levels updated.");
            }
        }
    }

    // Display live fan status
    let cpu_temp = platform.get_cpu_temperature();
    let gpu_temp = platform.get_gpu_temperature();
    let (fan0_rpm, fan1_rpm) = platform.get_fan_speeds();
    let (fan0_lvl, fan1_lvl) = platform.get_fan_levels();

    let mut table = create_styled_table(&["Component", "RPM", "Speed Level", "Temperature"]);

    table.add_row(vec![
        Cell::new("Fan 1 (CPU)"),
        Cell::new(format!("{} RPM", fan0_rpm)),
        Cell::new(format!("0x{:02X} ({} krpm)", fan0_lvl, fan0_lvl)),
        Cell::new(format!("{} °C", cpu_temp)),
    ]);

    table.add_row(vec![
        Cell::new("Fan 2 (GPU)"),
        Cell::new(format!("{} RPM", fan1_rpm)),
        Cell::new(format!("0x{:02X} ({} krpm)", fan1_lvl, fan1_lvl)),
        Cell::new(format!("{} °C", gpu_temp)),
    ]);

    println!("\n=== Cooling & Fan Status ===\n");
    println!("Platform Model Preset: {}", platform.preset.display_name);
    println!("Motherboard ID: {}\n", platform.product_id);
    println!("{}", table);

    Ok(())
}
