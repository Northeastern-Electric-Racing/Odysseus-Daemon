// HELPERS
pub mod can_handler;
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
pub mod visual;

// PROTOBUF
pub mod playback_data;
pub mod serverdata;

pub type PublishableData = serverdata::server_data::Data;

impl PublishableData {
    /// The value as a float, converting integers
    pub fn as_f32(&self) -> f32 {
        match *self {
            Self::ValF(f) => f,
            Self::ValI(i) => i as f32,
        }
    }
}

/// A message to be sent
#[derive(std::fmt::Debug, Clone)]
pub struct PublishableMessage {
    pub topic: String,
    pub data: PublishableData,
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

impl From<serverdata::server_data::Data> for playback_data::playback_data::Data {
    fn from(value: serverdata::server_data::Data) -> Self {
        match value {
            serverdata::server_data::Data::ValF(f) => playback_data::playback_data::Data::ValF(f),
            serverdata::server_data::Data::ValI(i) => playback_data::playback_data::Data::ValI(i),
        }
    }
}
impl From<playback_data::playback_data::Data> for serverdata::server_data::Data {
    fn from(value: playback_data::playback_data::Data) -> Self {
        match value {
            playback_data::playback_data::Data::ValF(f) => serverdata::server_data::Data::ValF(f),
            playback_data::playback_data::Data::ValI(i) => serverdata::server_data::Data::ValI(i),
        }
    }
}
