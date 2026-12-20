//! Wheel buttons module.
//!
//! Watches the steering wheel button GPIO lines and, on every press, sends the
//! button index to the rest of the car. Replaces the C `wheel_buttons` program
//! that lived in Odysseus (`odysseus_tree/sources/wheel_buttons`).
//!
//! Behavior matches the C version exactly:
//! - Lines are inputs with pull-down bias, active-high, rising-edge detection
//!   only (presses are reported, releases are not), with a 100 µs debounce.
//! - CAN: one frame per press, standard ID 0x680, DLC 1, `data[0]` = index.
//!   Frames are handed to the shared CAN handler task over `can_handler_tx`.
//! - Unix: one datagram per press to `/var/run/wheel_buttons.sock` containing a
//!   single raw byte (the index, not ASCII). Fire-and-forget: if NERO is not
//!   listening, the message is dropped silently.
//!
//! | Index | GPIO | Name          |
//! |-------|------|---------------|
//! | 0     | 26   | Escape        |
//! | 1     | 21   | Left          |
//! | 2     | 19   | On (launch)   |
//! | 3     | 20   | Up (regen)    |
//! | 4     | 13   | Down (regen)  |
//! | 5     | 16   | Enter         |
//! | 6     | 6    | Right         |
//! | 7     | 12   | Off (launch)  |
//! | 8     | 5    | Up (torque)   |
//! | 9     | 7    | Down (torque) |
//!
//! Enabled with `--wheel-buttons`. Off by default.
//!
//! Status: Alpha

use std::io::ErrorKind;
use std::time::Duration;

use gpiocdev::line::{Bias, EdgeDetection};
use gpiocdev::tokio::AsyncRequest;
use socketcan::{CanFrame, EmbeddedFrame, StandardId};
use tokio::net::UnixDatagram;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

const GPIO_CHIP: &str = "/dev/gpiochip0";
const GPIO_CONSUMER: &str = "wheel-buttons";
const DEBOUNCE: Duration = Duration::from_micros(100);

const CAN_ID: u16 = 0x680;

const NERO_SOCKET: &str = "/var/run/wheel_buttons.sock";

struct Button {
    gpio: u32,
    index: u8,
    name: &'static str,
}

const BUTTONS: [Button; 10] = [
    Button {
        gpio: 26,
        index: 0,
        name: "Escape",
    },
    Button {
        gpio: 21,
        index: 1,
        name: "Left",
    },
    Button {
        gpio: 19,
        index: 2,
        name: "On (launch)",
    },
    Button {
        gpio: 20,
        index: 3,
        name: "Up (regen)",
    },
    Button {
        gpio: 13,
        index: 4,
        name: "Down (regen)",
    },
    Button {
        gpio: 16,
        index: 5,
        name: "Enter",
    },
    Button {
        gpio: 6,
        index: 6,
        name: "Right",
    },
    Button {
        gpio: 12,
        index: 7,
        name: "Off (launch)",
    },
    Button {
        gpio: 5,
        index: 8,
        name: "Up (torque)",
    },
    Button {
        gpio: 7,
        index: 9,
        name: "Down (torque)",
    },
];

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Run the wheel buttons module until `cancel_token` fires.
///
/// Never panics. If setup fails (GPIO request or Unix socket), the error is
/// logged and this module stops without affecting the rest of the daemon.
/// Errors while sending a single press are logged and skipped.
pub async fn wheel_buttons_manager(
    cancel_token: CancellationToken,
    can_handler_tx: mpsc::Sender<CanFrame>,
) {
    if let Err(e) = run(cancel_token, can_handler_tx).await {
        warn!("wheel buttons: module stopped: {e}");
    }
}

async fn run(
    cancel_token: CancellationToken,
    can_handler_tx: mpsc::Sender<CanFrame>,
) -> Result<(), BoxError> {
    let offsets: Vec<u32> = BUTTONS.iter().map(|b| b.gpio).collect();

    let req = gpiocdev::Request::builder()
        .on_chip(GPIO_CHIP)
        .with_consumer(GPIO_CONSUMER)
        .with_lines(&offsets)
        .as_input()
        .with_bias(Bias::PullDown)
        .with_edge_detection(EdgeDetection::RisingEdge)
        .with_debounce_period(DEBOUNCE)
        .request()?;
    let lines = AsyncRequest::new(req);

    let can_id = StandardId::new(CAN_ID).ok_or("invalid CAN ID")?;

    let nero = UnixDatagram::unbound()?;

    info!(
        "wheel buttons: monitoring {} lines on {GPIO_CHIP}, CAN id {CAN_ID:#x}, NERO {NERO_SOCKET}",
        BUTTONS.len()
    );

    loop {
        let edge = tokio::select! {
            _ = cancel_token.cancelled() => {
                info!("wheel buttons: shutting down");
                return Ok(());
            }
            e = lines.read_edge_event() => e?,
        };

        let Some(btn) = BUTTONS.iter().find(|b| b.gpio == edge.offset) else {
            debug!("wheel buttons: edge on unmapped line {}", edge.offset);
            continue;
        };

        send_can(&can_handler_tx, can_id, btn).await;
        send_nero(&nero, btn).await;
    }
}

async fn send_can(can_handler_tx: &mpsc::Sender<CanFrame>, id: StandardId, btn: &Button) {
    let Some(frame) = CanFrame::new(id, &[btn.index]) else {
        warn!("wheel buttons: failed to build CAN frame for {}", btn.name);
        return;
    };
    match can_handler_tx.send(frame).await {
        Ok(()) => debug!("[CAN ] {CAN_ID:#05x} [{} {}]", btn.index, btn.name),
        Err(e) => warn!(
            "wheel buttons: CAN handler unavailable for {}: {e}",
            btn.name
        ),
    }
}

async fn send_nero(nero: &UnixDatagram, btn: &Button) {
    if let Err(e) = nero.send_to(&[btn.index], NERO_SOCKET).await {
        match e.kind() {
            // NERO not listening yet; the C version ignored ENOENT / ECONNREFUSED too.
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
                debug!("wheel buttons: NERO socket unavailable: {e}");
            }
            _ => warn!("wheel buttons: sendto(UNIX) failed: {e}"),
        }
    }
}
