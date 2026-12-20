use std::sync::Arc;

use clap::Parser;
use odysseus_daemon::{
    HVTransition, PublishableMessage, SAVE_LOCATION,
    audible::audible_manager,
    can::can_data_scraper,
    can_handler::can_handler,
    color::{DefaultWheelMode, color_controller},
    daq_monitor::monitor_daq,
    gps::gps_manager,
    halow::halow_scraper,
    lockdown::lockdown_runner,
    logger::logger_manager,
    mqtt_handler::MqttProcessor,
    net::network_scraper,
    numerical::collect_data,
    playback_data,
    sys_parser::sys_parser,
    visual::{SavePipelineOpts, run_save_pipeline},
    wheel_buttons::wheel_buttons_manager,
    zenoh_bridge::{zenoh_fwd, zenoh_rev},
    zenoh_handler::ZenohProcessor,
};
use rumqttc::v5::{AsyncClient, mqttbytes::v5::Publish};
use tokio::{
    signal,
    sync::{broadcast, mpsc, watch},
};

use std::path::PathBuf;
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use tracing::{info, level_filters::LevelFilter};
use tracing_subscriber::{EnvFilter, fmt::format::FmtSpan};

use socketcan::CanFrame;

/// ody-visual command line arguments
#[derive(Parser, Debug)]
#[command(version)]
struct VisualArgs {
    /// Augment HV on
    #[arg(long, env = "ODYSSEUS_DAEMON_AUGMENT_HV")]
    mock: bool,

    /// Enable lockdown module
    #[arg(short = 's', long, env = "ODYSSEUS_DAEMON_LOCKDOWN_ENABLE")]
    lockdown: bool,

    /// USB device ports (as seen on usbip list -l) to lock down
    #[arg(long, env = "ODYSSEUS_DAEMON_LOCKDOWN_USBS", num_args = 1..4)]
    usbs_locked: Option<Vec<String>>,

    /// Enable audio module
    #[arg(short = 'a', long, env = "ODYSSEUS_DAEMON_AUDIBLE_ENABLE")]
    audible: bool,

    /// Enable data module
    #[arg(short = 'd', long, env = "ODYSSEUS_DAEMON_DATA_ENABLE")]
    data: bool,

    /// Enable daq module
    #[arg(long, env = "ODYSSEUS_DAEMON_DAQ_ENABLE")]
    daq: bool,

    /// Daq USB device
    #[arg(long, env = "ODYSSEUS_DAEMON_DAQ_DEVICE")]
    daq_device: Option<String>,

    /// Enable logger
    #[arg(long, env = "ODYSSEUS_DAEMON_LOGGER_ENABLE")]
    logger: bool,

    /// Enable video module
    #[arg(short = 'v', long, env = "ODYSSEUS_DAEMON_VIDEO_ENABLE")]
    video: bool,

    /// Enable Mosquitto SYS translator module
    #[arg(long, env = "ODYSSEUS_DAEMON_SYS_ENABLE")]
    sys: bool,

    /// Enable wheel LED color controller
    #[arg(long, env = "ODYSSEUS_DAEMON_COLOR_ENABLE")]
    color: bool,

    /// Default wheel color mode to boot into if no mode command has been
    /// received yet over MQTT
    #[arg(
        long,
        env = "ODYSSEUS_DAEMON_COLOR_MODE",
        value_enum,
        default_value = "flappy"
    )]
    color_mode: DefaultWheelMode,

    /// Enable wheel buttons module
    #[arg(long, env = "ODYSSEUS_DAEMON_WHEEL_BUTTONS_ENABLE")]
    wheel_buttons: bool,

    /// The input video file
    #[arg(short = 'l', long, env = "ODYSSEUS_DAEMON_VIDEO_FILE")]
    video_uri: Option<String>,

    /// The MQTT/Siren URL
    #[arg(
        short = 'u',
        long,
        default_value = "localhost:1883",
        env = "ODYSSEUS_DAEMON_SIREN_URL"
    )]
    mqtt_url: String,

    /// Use Zenoh instead of MQTT -- will eventually become default
    #[arg(short = 'z', long, env = "ODYSSEUS_DAEMON_ZENOH")]
    zenoh: bool,

    /// The Scylla URL
    #[arg(short = 'S', long, env = "ODYSSEUS_DAEMON_SCYLLA_URL")]
    scylla_url: Option<String>,

    /// The output folder of data (videos, audio, text logs, etc), no trailing slash
    #[arg(short = 'f', long, env = "ODYSSEUS_DAEMON_OUTPUT_FOLDER")]
    output_folder: String,

    /// The SocketCAN interface port
    #[arg(
        short = 'c',
        long,
        env = "ODYSSEUS_DAEMON_SOCKETCAN_IFACE",
        default_value = "vcan0"
    )]
    socketcan_iface: String,

    /// Whether to enable the GPS module
    #[arg(long, env = "ODYSSEUS_DAEMON_GPS")]
    gps: bool,

    /// Whether to enable the Network statistics module
    #[arg(long, env = "ODYSSEUS_DAEMON_NET_STATS")]
    net: bool,

    /// Whether to enable the Network statistics module
    #[arg(long, env = "ODYSSEUS_DAEMON_HALOW_STATS")]
    halow: bool,

    /// Whether to enable the Network statistics module
    #[arg(long, env = "ODYSSEUS_DAEMON_CAN_STATS")]
    can: bool,

    /// The internet interfaces to gather statistics from (for net)
    #[arg(long, env = "ODYSSEUS_DAEMON_NET_IFACES")]
    net_ifaces: Option<Vec<String>>,

    /// The Halow interfaces to gather statistics from (for halow)
    #[arg(long, env = "ODYSSEUS_DAEMON_HW_IFACES", default_value = "wlan0")]
    hw_iface: String,

    /// The base MQTT topic/node name (for net, halow)
    #[arg(long, env = "ODYSSEUS_DAEMON_BASE_NODE", default_value = "TPU")]
    base_node: String,

    /// Zenoh bridge (MQTT->Zenoh) support
    #[arg(long, env = "ODYSSEUS_DAEMON_ZENOH_BRIDGE_FWD")]
    zenoh_fwd: bool,

    /// Zenoh bridge (Zenoh->MQTT) support
    #[arg(long, env = "ODYSSEUS_DAEMON_ZENOH_BRIDGE_REV")]
    zenoh_rev: bool,

    /// Zenoh conf file
    #[arg(
        long,
        env = "ODYSSEUS_DAEMON_ZENOH_CONF",
        default_value_os = "./zenoh.json5"
    )]
    zenoh_conf: PathBuf,
}

/// Folder hierarchy
/// Main folder --> specified by the user --output_folder
///                                               |
///                                               |
///                                         event-<TIME_MS>
///                                               |
///                                              / \
/// (video): ner24-frontcam.avi; (logger): data_dump.log; (serial): serial_dump.log; (audio): ner24-comms.mp3
#[tokio::main]
async fn main() {
    let cli = VisualArgs::parse();

    println!("Initializing odysseus daemon...");
    println!("Initializing fmt subscriber");
    // construct a subscriber that prints formatted traces to stdout
    // if RUST_LOG is not set, defaults to loglevel INFO
    let subscriber = tracing_subscriber::fmt()
        .with_thread_ids(true)
        .with_ansi(true)
        .with_thread_names(true)
        .with_span_events(FmtSpan::CLOSE)
        .with_env_filter(
            EnvFilter::builder()
                .with_default_directive(LevelFilter::INFO.into())
                .from_env_lossy(),
        )
        .finish();
    // use that subscriber to process traces emitted after this point
    tracing::subscriber::set_global_default(subscriber).expect("Could not init tracing");

    // set save location
    SAVE_LOCATION.get_or_init(|| cli.output_folder.clone());

    // channel to pass the mqtt data
    // TODO tune buffer size
    let (mqtt_sender_tx, mqtt_sender_rx) = mpsc::channel::<PublishableMessage>(1000);

    let (mqtt_sys_tx, mqtt_sys_rx) = if cli.sys {
        let res = mpsc::channel::<Publish>(100);
        (Some(res.0), Some(res.1))
    } else {
        (None, None)
    };

    let (can_handler_tx, can_handler_rx) = mpsc::channel::<CanFrame>(1000);

    let (hv_stat_send, hv_stat_recv) = watch::channel(HVTransition::TransitionOff);
    let (mute_stat_send, mute_stat_recv) = watch::channel(false);

    // create wildcard mqtt channel only if logger is enabled
    let (mqtt_recv_tx, mqtt_recv_rx) = if cli.logger || cli.color || cli.zenoh_fwd {
        let (tx, rx) = broadcast::channel::<playback_data::PlaybackData>(1000);
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };

    let task_tracker = TaskTracker::new();
    let token = CancellationToken::new();

    if cli.zenoh {
        info!("Running zenoh processor");
        let processor = ZenohProcessor::new(
            token.clone(),
            mqtt_sender_rx,
            hv_stat_send,
            cli.mock,
            mute_stat_send,
            mqtt_recv_tx,
            cli.zenoh_conf.clone(),
            cli.scylla_url,
        )
        .await;
        task_tracker.spawn(processor.process_zenoh());
    } else {
        info!("Running MQTT processor");
        let (recv, opts) = MqttProcessor::new(
            token.clone(),
            mqtt_sender_rx,
            hv_stat_send,
            cli.mock,
            mute_stat_send,
            mqtt_recv_tx,
            mqtt_sys_tx,
            cli.mqtt_url,
            cli.scylla_url,
        );

        let (client, eventloop) = AsyncClient::new(opts, 600);
        let client_sharable: Arc<AsyncClient> = Arc::new(client);
        task_tracker.spawn(recv.process_mqtt(client_sharable.clone(), eventloop));
    }

    // TASK SPAWNING

    info!("Enable CAN handler");
    task_tracker.spawn(can_handler(
        token.clone(),
        cli.socketcan_iface.clone(),
        can_handler_rx,
    ));

    if cli.video {
        info!("Running video module");
        task_tracker.spawn(run_save_pipeline(
            token.clone(),
            hv_stat_recv.clone(),
            SavePipelineOpts {
                video: cli
                    .video_uri
                    .expect("Must provide video URI if video is enabled!"),
            },
        ));
    }
    if cli.data {
        info!("Running TPU data collector");
        task_tracker.spawn(collect_data(token.clone(), mqtt_sender_tx.clone()));
    }
    if cli.daq {
        info!("Running DAQ data collector");
        task_tracker.spawn(monitor_daq(
            token.clone(),
            cli.daq_device.expect("failed to init daq device"),
            mqtt_sender_tx.clone(),
            can_handler_tx.clone(),
        ));
    }

    if cli.lockdown {
        info!("Running lockdown module");
        task_tracker.spawn(lockdown_runner(
            token.clone(),
            hv_stat_recv.clone(),
            cli.usbs_locked
                .expect("USBs required when enabling lockdown module"),
        ));
    }

    if cli.audible {
        info!("Running audio module");
        task_tracker.spawn(audible_manager(token.clone(), mute_stat_recv));
    }
    if cli.logger {
        info!("Running logger module");
        task_tracker.spawn(logger_manager(
            token.clone(),
            mqtt_recv_rx.as_ref().unwrap().resubscribe(),
            hv_stat_recv.clone(),
        ));
    }

    if cli.zenoh_rev {
        info!("Running Zenoh Rev");
        task_tracker.spawn(zenoh_rev(
            token.clone(),
            cli.zenoh_conf,
            mqtt_sender_tx.clone(),
        ));
    } else if cli.zenoh_fwd {
        info!("Running Zenoh Fwd");
        task_tracker.spawn(zenoh_fwd(
            token.clone(),
            cli.zenoh_conf,
            (*(mqtt_recv_rx.as_ref().unwrap())).resubscribe(),
        ));
    }

    if cli.sys {
        info!("Running SYS translator");
        task_tracker.spawn(sys_parser(
            token.clone(),
            mqtt_sys_rx.unwrap(),
            mqtt_sender_tx.clone(),
        ));
    }

    if cli.gps {
        info!("Running GPS Manager");
        task_tracker.spawn(gps_manager(token.clone(), mqtt_sender_tx.clone()));
    }

    if cli.color {
        info!("Running color controller for wheel");
        task_tracker.spawn(color_controller(
            token.clone(),
            mqtt_recv_rx.unwrap(),
            cli.color_mode,
        ));
    }

    if cli.wheel_buttons {
        info!("Running wheel buttons module");
        task_tracker.spawn(wheel_buttons_manager(
            token.clone(),
            can_handler_tx.clone(),
        ));
    }

    if cli.net
        && let Some(ifaces) = cli.net_ifaces
    {
        info!("Running network statistics scraper");
        task_tracker.spawn(network_scraper(
            token.clone(),
            mqtt_sender_tx.clone(),
            cli.base_node.clone(),
            ifaces,
        ));
    }

    if cli.halow {
        info!("Running halow statistics scraper");
        task_tracker.spawn(halow_scraper(
            token.clone(),
            cli.base_node.clone(),
            mqtt_sender_tx.clone(),
        ));
    }

    if cli.can {
        info!("Running CAN statistics scraper");
        task_tracker.spawn(can_data_scraper(
            token.clone(),
            mqtt_sender_tx,
            cli.base_node,
            cli.socketcan_iface,
        ));
    }

    task_tracker.close();

    info!("Initialization complete, ready...");
    info!("Use Ctrl+C or SIGINT to exit cleanly!");

    // listen for ctrl_c, then cancel, close, and await for all tasks in the tracker.  Other tasks cancel vai the default tokio system
    signal::ctrl_c()
        .await
        .expect("Could not read cancellation trigger (ctr+c)");
    info!("Received exit signal, shutting down!");
    token.cancel();
    task_tracker.wait().await;
}
