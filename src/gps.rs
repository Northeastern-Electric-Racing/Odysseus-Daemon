//! A GPS data scraper, using the GPSd TCP protocol.
//!
//! Beta
//!
//! Requires:
//!  - Sending Zenoh messages
//!  - A GPSd instance running at default port

use std::{error::Error, time::UNIX_EPOCH};

use futures_util::SinkExt;
use gpsd_proto::{Pps, Tpv, UnifiedResponse};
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
            return;
        }
        UnifiedResponse::Imu(att) => {
            trace!("Got GPS imu: {:?}", att);
            return;
        }
        UnifiedResponse::Toff(pps) => {
            trace!("Got GPS pps: {:?}", pps);
            return;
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
            unit: "knot".to_string(),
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

    if let Some(tpv_alt_hae) = tpv.alt_hae {
        ret.push(PublishableMessage {
            topic: ALT.to_string(),
            data: PublishableData::ValF(tpv_alt_hae),
            unit: "meter".to_string(),
            time,
        });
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
