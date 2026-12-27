//! Plaintext data logger using length prepended protobuf.
//! It creates a file upon HV going on, and writes all topics to it.
//! This file can then be uploaded with the uploader binary included.
//!
//! Beta, well tested
//!
//! Requires:
//!  - All Zenoh messages
//!  - Getting HV topic signal
//!

use std::error::Error;

use protobuf::Message;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::{
    fs::File,
    io::{AsyncWriteExt, BufWriter},
};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::{HVTransition, PublishableMessage, SAVE_LOCATION, playback_data};

/// runs the mute/unmute functionality
/// Takes in a receiver of all Zenoh messages
pub async fn logger_manager(
    cancel_token: CancellationToken,
    mut zenoh_recv_rx: tokio::sync::broadcast::Receiver<PublishableMessage>,
    mut hv_stat_recv: tokio::sync::watch::Receiver<HVTransition>,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let mut writer: Option<BufWriter<File>> = None;

    // time is wrong for a while upon boot.  hold on until it is OK
    while !SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .is_ok_and(|time| time > Duration::from_millis(1730247194876))
    {
        info!("Waiting for good time");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }

    loop {
        tokio::select! {
            _ = cancel_token.cancelled() => {
                if let Some(writer) = writer.as_mut() {
                    return Ok(writer.flush().await?)
                }
                return Ok(())
            },
            new = hv_stat_recv.changed() => {
              new?;
              let val = *hv_stat_recv.borrow_and_update();
              match val {
                  HVTransition::TransitionOn(hvon_data) => {
                        let filename = format!("{}/event-{}/data_dump.log", SAVE_LOCATION.get().unwrap(), hvon_data.time_ms);
                        writer = Some(BufWriter::new(File::create_new(filename).await.expect("Could not create log file!")));
                  },
                  HVTransition::TransitionOff => {
                    if let Some(writ) = writer.as_mut() {
                        writ.flush().await?;
                        writer = None;

                    } else {
                        warn!("Logger - Transition off was unexpected");
                    }
                  },
              }

            },
            msg = zenoh_recv_rx.recv() => {
                if writer.is_none() {
                    continue;
                }

                match msg  {
                    Ok(msg) => {
                        let msg = playback_data::PlaybackData {
                            topic: msg.topic,
                            unit: msg.unit,
                            time_us: msg.time,
                            data: Some(msg.data.into()),
                            ..Default::default()
                        };
                        if let Some(writ) = writer.as_mut()
                            && let Err(err) = writ.write(&msg.write_length_delimited_to_bytes().unwrap()).await {
                                warn!("Could not write to log! {}", err);
                            }
                    },
                    Err(err) => {
                        warn!("Could not receive message: Err: {}", err);
                        continue;
                    }
                }
                //println!("{:?}", parsed_msg.write_to_bytes());
            }
        }
    }
}
