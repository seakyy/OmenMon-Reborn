use clap::{Args, Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "omenmon",
    author = "OmenMon Contributors",
    version,
    about = "OmenMon Reborn: HP Omen & Victus hardware monitoring and control"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Commands>,

    /// Run in JSON output mode
    #[arg(short, long, global = true)]
    pub json: bool,

    /// Verbose logging output
    #[arg(short, long, global = true)]
    pub verbose: bool,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Inspect or modify BIOS hardware settings (performance, graphics, backlight, limits)
    Bios(BiosArgs),

    /// Read, write, or dump Embedded Controller (EC) registers
    Ec(EcArgs),

    /// Live real-time terminal monitor of EC register changes
    Ecmon(EcmonArgs),

    /// Cooling fan monitoring and manual setpoint controls
    Fan(FanArgs),

    /// Run full hardware probe and generate Markdown report
    Probe,

    /// Generate comprehensive diagnostic bundle for issue reporting
    Diag,

    /// Launch or control the OmenMon graphical user interface
    Gui(GuiArgs),
}

#[derive(Args, Debug)]
pub struct BiosArgs {
    /// Fan performance mode (default, performance, cool, quiet)
    #[arg(long)]
    pub fanmode: Option<String>,

    /// Toggle 100% maximum fan speed override (true/false, on/off)
    #[arg(long)]
    pub fanmax: Option<bool>,

    /// Set fan speed level as 'cpu,gpu' (e.g. '35,40')
    #[arg(long)]
    pub fanlevel: Option<String>,

    /// Switch graphics mode (hybrid, discrete, optimus) - requires reboot
    #[arg(long)]
    pub gpumode: Option<String>,

    /// Toggle keyboard backlight (true/false, on/off)
    #[arg(long)]
    pub backlight: Option<bool>,

    /// Set keyboard RGB color (e.g. 'FF8800' or 'FF0000:00FF00:0000FF:FFFFFF')
    #[arg(long)]
    pub color: Option<String>,

    /// Set CPU PL1 power limit [W]
    #[arg(long)]
    pub pl1: Option<u8>,

    /// Set CPU PL4 power limit [W]
    #[arg(long)]
    pub pl4: Option<u8>,

    /// Switch memory XMP profile
    #[arg(long)]
    pub xmp: Option<bool>,

    /// Toggle idle mode
    #[arg(long)]
    pub idle: Option<bool>,

    /// Optional legacy key=value or property argument
    pub op: Option<String>,
}

#[derive(Args, Debug)]
pub struct EcArgs {
    /// Register address in hex (e.g. '0x57') or assignment ('0x62=0x06')
    pub register: Option<String>,

    /// Treat register read/write as 16-bit word (two consecutive registers)
    #[arg(short, long)]
    pub word: bool,
}

#[derive(Args, Debug)]
pub struct EcmonArgs {
    /// Polling interval in milliseconds
    #[arg(short, long, default_value = "1000")]
    pub interval: u64,
}

#[derive(Args, Debug)]
pub struct FanArgs {
    /// Set fan performance mode (default, performance, cool, quiet)
    #[arg(short, long)]
    pub mode: Option<String>,

    /// Toggle maximum fan speed (on/off)
    #[arg(long)]
    pub max: Option<bool>,

    /// Set manual fan level (cpu,gpu e.g. '35,40')
    #[arg(short, long)]
    pub level: Option<String>,
}

#[derive(Args, Debug)]
pub struct GuiArgs {
    /// Toggle GUI window visibility
    #[arg(long)]
    pub toggle: bool,

    /// Start minimized to system tray
    #[arg(long)]
    pub minimize: bool,
}
