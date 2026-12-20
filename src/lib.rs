// HELPERS
pub mod can_handler;
pub mod mqtt_handler;
pub mod uploader;
pub mod zenoh_handler;

// MODULES
pub mod audible;
pub mod can;
pub mod color;
pub mod daq;
pub mod daq_monitor;
pub mod gps;
pub mod halow;
pub mod lockdown;
pub mod logger;
pub mod net;
pub mod numerical;
pub mod sys_parser;
pub mod visual;
pub mod wheel_buttons;
pub mod zenoh_bridge;

// PROTOBUF
pub mod playback_data;
pub mod serverdata;

/// A message to be sent
#[derive(std::fmt::Debug, Clone)]
pub struct PublishableMessage {
    pub topic: String,
    pub data: Vec<f32>,
    pub unit: String,
    pub time: u64,
}

/// Indicate a HV transition
#[derive(Clone, Copy)]
pub enum HVTransition {
    TransitionOn(HVOnData),
    TransitionOff,
}
#[derive(Clone, Copy)]
pub struct HVOnData {
    /// Time HV enabled
    pub time_ms: u64,
}

/// the topic to listen for for HV enable, 1 is off and 0 is on
pub const HV_EN_TOPIC: &str = "BMS/Shutdown/State";

/// the topic to listen for mute enable, 1 is on 0 is off
pub const MUTE_EN_TOPIC: &str = "WHEEL/Buttons/Mute";

/// the topic to listen for when to send video to scylla, 1 means send
pub const SEND_VIDEO_DATA: &str = "Scylla/Video/Send";

/// the topic to listen for when to send logger data to scylla, 1 means send
pub const SEND_LOGGER_DATA: &str = "Scylla/Logger/Send";

/// the topic to listen for when to send serial data to scylla, 1 means send
pub const SEND_SERIAL_DATA: &str = "Scylla/Serial/Send";

///pub const SEND_
/// The save location for all files
pub static SAVE_LOCATION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
