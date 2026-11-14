use omenmon_core::hw::bios::BiosSession;
use omenmon_core::hw::ec::EmbeddedController;
use omenmon_core::hw::wmi_info::WmiInfo;

pub fn execute_probe_command() -> anyhow::Result<()> {
    println!("# Hardware Probe Report\n");

    if let Ok(wmi) = WmiInfo::connect() {
        if let Ok(bb) = wmi.get_baseboard() {
            println!("## Baseboard");
            println!("- **Manufacturer:** {}", bb.manufacturer);
            println!("- **Product:** {}", bb.product);
            println!("- **Version:** {}", bb.version);
            println!("- **Serial:** {}\n", bb.serial_number);
        }
    }

    if let Ok(bios) = BiosSession::connect() {
        println!("## BIOS Capabilities");
        if let Ok(bod) = bios.get_born_date() { println!("- **Born Date:** {}", bod); }
        if let Ok(fc) = bios.get_fan_count() { println!("- **Fan Count:** {}", fc); }
        if let Ok(max) = bios.get_max_fan() { println!("- **Max Fan:** {}", max); }
        if let Ok(gpu) = bios.get_gpu_mode() { println!("- **GPU Mode:** {:?}", gpu); }
        if let Ok(temp) = bios.get_temperature() { println!("- **Temperature:** {} °C", temp); }
        if let Ok(bl) = bios.has_backlight() { println!("- **Backlight Support:** {}", bl); }
        println!();
    }

    if let Ok(ec) = EmbeddedController::open() {
        println!("## Embedded Controller (EC) Register Dump");
        if let Ok(dump) = ec.dump() {
            println!("```");
            println!("Offset  00 01 02 03 04 05 06 07 08 09 0A 0B 0C 0D 0E 0F");
            for row in 0..16 {
                let base = row * 16;
                print!("{:02X}:    ", base);
                for col in 0..16 {
                    print!("{:02X} ", dump[base + col]);
                }
                println!();
            }
            println!("```\n");
        }
    }

    Ok(())
}
