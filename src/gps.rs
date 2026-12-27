//! A GPS data scraper, using the GPSd TCP protocol.
//!
//! Beta
//!
//! Requires:
//!  - Sending Zenoh messages
//!  - A GPSd instance running at default port

use std::{error::Error, time::UNIX_EPOCH};

use futures_util::SinkExt;
use gpsd_proto::{Att, Pps, Tpv, UnifiedResponse};
use tokio::{net::TcpStream, sync::mpsc::Sender};
use tokio_stream::StreamExt::{self};
use tokio_util::{
    codec::{Framed, LinesCodec},
    sync::CancellationToken,
};
use tracing::{debug, info, trace, warn};

use crate::{PublishableData, PublishableMessage};

/// changes settings and sends GPS data
pub async fn gps_manager(
    cancel_token: CancellationToken,
    zenoh_sender_tx: Sender<PublishableMessage>,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    // lets create some GPS
    let stream = TcpStream::connect("127.0.0.1:2947").await?;
    let mut framed = Framed::new(stream, LinesCodec::new());
    if let Err(e) = framed.send(gpsd_proto::ENABLE_WATCH_CMD).await {
        warn!("Could not watch GPS: {e}");
    }

    loop {
        tokio::select! {
            _ = cancel_token.cancelled() => {
                debug!("Quitting GPS Handler");
                break Ok(());
            },
            res = framed.next() => {
                let time = UNIX_EPOCH.elapsed().unwrap().as_micros() as u64;
                match res {
                    Some(msg) => {
                        match msg {
                            Ok(msg) => {
                                if let Some(data) = handle_gps_msg(msg).await {
                                    send_gps_data(data, &zenoh_sender_tx, time).await;
                                }

                            },
                            Err(err) => {
                                warn!("Error decoding GPS message {err}");
                            }
                        }
                    },
                    None => {
                        warn!("Connected to GPS over, exiting!");
                        break Ok(());
                    },
                }
            }
        }
    }
}

async fn handle_gps_msg(msg: String) -> Option<UnifiedResponse> {
    trace!("Recieved GPS message {msg}");
    match serde_json::from_str(&msg) {
        Ok(a) => Some(a),
        Err(e) => {
            warn!("Could not decode GPS message: {msg} -- {e}");
            None
        }
    }
}

async fn send_gps_data(
    data: UnifiedResponse,
    zenoh_sender_tx: &Sender<PublishableMessage>,
    time: u64,
) {
    let msgs = match data {
        UnifiedResponse::Version(v) => {
            trace!("Got GPS Version: {:?}", v);
            info!(
                "Connected to GPSD {}.{}.{}",
                v.proto_major, v.proto_minor, v.release
            );
            return;
        }
        UnifiedResponse::Devices(devices) => {
            trace!("Got GPS devices: {:?}", devices);
            return;
        }
        UnifiedResponse::Watch(watch) => {
            trace!("Got GPS watch: {:?}", watch);
            return;
        }
        UnifiedResponse::Device(device) => {
            trace!("Got GPS device: {:?}", device);
            return;
        }
        UnifiedResponse::Tpv(tpv) => {
            trace!("Got GPS Tpv: {:?}", tpv);
            parse_tpv(tpv, time)
        }
        UnifiedResponse::Sky(sky) => {
            trace!("Got GPS sky: {:?}", sky);
            return;
        }
        UnifiedResponse::Pps(pps) => {
            trace!("Got GPS pps: {:?}", pps);
            parse_pps(pps, time)
        }
        UnifiedResponse::Gst(gst) => {
            trace!("Got GPS Gst: {:?}", gst);
            return;
        }
        UnifiedResponse::Att(att) => {
            trace!("Got GPS att: {:?}", att);
            parse_att(att, time)
        }
        UnifiedResponse::Imu(att) => {
            // not parsing this Att, as it is ESF MEAS, above Att should be HNR as configured
            trace!("Got GPS imu: {:?}", att);
            return;
        }
        UnifiedResponse::Toff(pps) => {
            trace!("Got GPS pps toff: {:?}", pps);
            parse_pps(pps, time)
        }
        UnifiedResponse::Osc(osc) => {
            trace!("Got GPS osc: {:?}", osc);
            return;
        }
        UnifiedResponse::Poll(poll) => {
            trace!("Got GPS poll: {:?}", poll);
            return;
        }
        UnifiedResponse::Subframe(value) => {
            trace!("Got GPS subframe: {:?}", value);
            return;
        }
        e => {
            warn!("Unknown message: {:?}", e);
            return;
        }
    };

    for msg in msgs {
        if let Err(e) = zenoh_sender_tx.send(msg).await {
            warn!("Error sending GPS message: {}", e);
        }
    }
}

const MODE: &str = "TPU/GPS/Mode";
const SPEED: &str = "TPU/GPS/GroundSpeed";
const LAT: &str = "TPU/GPS/Latitude";
const LON: &str = "TPU/GPS/Longitude";
const ALT: &str = "TPU/GPS/Altitude";
const MAGDEC: &str = "TPU/GPS/MagneticDeclination";
fn parse_tpv(tpv: Tpv, time: u64) -> Vec<PublishableMessage> {
    let mut ret = vec![];

    ret.push(PublishableMessage {
        topic: MODE.to_string(),
        data: PublishableData::ValI(tpv.mode as i32),
        unit: "enum".to_string(),
        time,
    });

    if let Some(tpv_speed) = tpv.speed {
        ret.push(PublishableMessage {
            topic: SPEED.to_string(),
            data: PublishableData::ValF(tpv_speed),
            unit: "m/s".to_string(),
            time,
        });
    }

    if let Some(lat) = tpv.lat
        && let Some(lon) = tpv.lon
    {
        ret.push(PublishableMessage {
            topic: LAT.to_string(),
            data: PublishableData::ValF(lat as f32),
            unit: "coordinate".to_string(),
            time,
        });
        ret.push(PublishableMessage {
            topic: LON.to_string(),
            data: PublishableData::ValF(lon as f32),
            unit: "coordinate".to_string(),
            time,
        });
    }

    if let Some(tpv_alt_hae) = tpv.alt {
        ret.push(PublishableMessage {
            topic: ALT.to_string(),
            data: PublishableData::ValF(tpv_alt_hae),
            unit: "meter".to_string(),
            time,
        });
    }

    if let Some(magdec) = tpv.magvar {
        ret.push(PublishableMessage {
            topic: MAGDEC.to_string(),
            data: PublishableData::ValF(magdec),
            unit: "deg".to_string(),
            time,
        });
    }

    ret
}

const ACCELERATION_X: &str = "TPU/GPS/Acceleration_X";
const ACCELERATION_Y: &str = "TPU/GPS/Acceleration_Y";
const ACCELERATION_Z: &str = "TPU/GPS/Acceleration_Z";
const GYRO_X: &str = "TPU/GPS/Gyro_X";
const GYRO_Y: &str = "TPU/GPS/Gyro_Y";
const GYRO_Z: &str = "TPU/GPS/Gyro_Z";
// note, there most likely isnt a magnetomotr
const MAG_X: &str = "TPU/GPS/Mag_X";
const MAG_Y: &str = "TPU/GPS/Mag_Y";
const MAG_Z: &str = "TPU/GPS/Mag_Z";

const HEADING: &str = "TPU/GPS/Heading";
const MAG_HEADING: &str = "TPU/GPS/MagneticHeading";
const PITCH: &str = "TPU/GPS/Pitch";
const RATE: &str = "TPU/GPS/RateOfTurn";
const YAW: &str = "TPU/GPS/Yaw";
const ROLL: &str = "TPU/GPS/Roll";

fn parse_att(att: Att, time: u64) -> Vec<PublishableMessage> {
    let mut ret = vec![];

    if let Some(a_x) = att.acc_x {
        ret.push(PublishableMessage {
            topic: ACCELERATION_X.to_string(),
            data: PublishableData::ValF(a_x),
            unit: "m/s^2".to_string(),
            time,
        })
    }

    if let Some(a_y) = att.acc_y {
        ret.push(PublishableMessage {
            topic: ACCELERATION_Y.to_string(),
            data: PublishableData::ValF(a_y),
            unit: "m/s^2".to_string(),
            time,
        })
    }

    if let Some(a_z) = att.acc_z {
        ret.push(PublishableMessage {
            topic: ACCELERATION_Z.to_string(),
            data: PublishableData::ValF(a_z),
            unit: "m/s^2".to_string(),
            time,
        })
    }

    if let Some(g_x) = att.gyro_x {
        ret.push(PublishableMessage {
            topic: GYRO_X.to_string(),
            data: PublishableData::ValF(g_x),
            unit: "deg/s".to_string(),
            time,
        })
    }

    if let Some(g_y) = att.gyro_y {
        ret.push(PublishableMessage {
            topic: GYRO_Y.to_string(),
            data: PublishableData::ValF(g_y),
            unit: "deg/s".to_string(),
            time,
        })
    }

    if let Some(g_z) = att.gyro_z {
        ret.push(PublishableMessage {
            topic: GYRO_Z.to_string(),
            data: PublishableData::ValF(g_z),
            unit: "deg/s".to_string(),
            time,
        })
    }

    if let Some(m_x) = att.mag_x {
        ret.push(PublishableMessage {
            topic: MAG_X.to_string(),
            data: PublishableData::ValF(m_x),
            unit: "gauss?".to_string(),
            time,
        })
    }

    if let Some(m_y) = att.mag_y {
        ret.push(PublishableMessage {
            topic: MAG_Y.to_string(),
            data: PublishableData::ValF(m_y),
            unit: "gauss?".to_string(),
            time,
        })
    }

    if let Some(m_z) = att.mag_z {
        ret.push(PublishableMessage {
            topic: MAG_Z.to_string(),
            data: PublishableData::ValF(m_z),
            unit: "gauss?".to_string(),
            time,
        })
    }

    if let Some(head) = att.heading {
        ret.push(PublishableMessage {
            topic: HEADING.to_string(),
            data: PublishableData::ValF(head),
            unit: "deg".to_string(),
            time,
        })
    }

    if let Some(mhead) = att.mheading {
        ret.push(PublishableMessage {
            topic: MAG_HEADING.to_string(),
            data: PublishableData::ValF(mhead),
            unit: "deg".to_string(),
            time,
        })
    }

    if let Some(pitch) = att.pitch {
        ret.push(PublishableMessage {
            topic: PITCH.to_string(),
            data: PublishableData::ValF(pitch),
            unit: "deg".to_string(),
            time,
        })
    }

    if let Some(rate) = att.rot {
        ret.push(PublishableMessage {
            topic: RATE.to_string(),
            data: PublishableData::ValF(rate),
            unit: "deg/m".to_string(),
            time,
        })
    }

    if let Some(yaw) = att.yaw {
        ret.push(PublishableMessage {
            topic: YAW.to_string(),
            data: PublishableData::ValF(yaw),
            unit: "deg".to_string(),
            time,
        })
    }

    if let Some(roll) = att.roll {
        ret.push(PublishableMessage {
            topic: ROLL.to_string(),
            data: PublishableData::ValF(roll),
            unit: "deg".to_string(),
            time,
        })
    }

    ret
}

const PPS: &str = "TPU/GPS/PPS";
fn parse_pps(pps: Pps, time: u64) -> Vec<PublishableMessage> {
    if let Some(pps_precision) = pps.precision {
        vec![PublishableMessage {
            topic: PPS.to_string(),
            data: PublishableData::ValF(pps_precision),
            unit: "NTP precison".to_string(),
            time,
        }]
    } else {
        vec![]
    }
}
