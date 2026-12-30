//! Controls the LEDs on the Steering Wheel.
//!
//! This module is written to optimize speed of translate colorspace and
//! write colorspace functions so they are as efficient as possible.
//!
//! Requires:
//!  - Getting LED topic signal
//!  - SYSFS interface for LEDs as configured in Odysseus
//!    (odysseus_tree/board/wheel lp5009 overlay: 4x LP5009, 3 RGB LEDs each,
//!    one sysfs multi-led object per physical LED)
//!
//! Adding a new LED mode:
//! 1. Add it to `WheelMode`
//! 2. Add it to match in from_settings to give it an official index
//! 3. Add persistent variables you need to access when coding it to a
//!    <Name>Vars variable.  Make sure to derive or impl Default and Debug
//! 4. Code the actual logic in the match in `calculate_settings`
//!
//! Adding a new follower (so the lights follow a specific pattern)
//! 1. Add it to `FollowerItemSettings::from_idex`, giving it its own index
//!    (Zenoh `NERO/Control/Mode/Follower/LR` and `.../Color` select followers by this index)
//! 2. To expose it as a `--color-mode` CLI/env default (not just reachable
//!    over Zenoh), add a variant to `DefaultWheelMode` and match it in
//!    `DefaultWheelMode::into_wheel_mode`, pointing at the index from step 1
//!
//! Adding a new bipolar follower (single signed topic; solid color + LED
//! count driven by sign/magnitude instead of a continuous gradient, e.g.
//! motor current: green while discharging, blue while regenerating)
//! 1. Add it to `BipolarFollowerItemSettings::from_idex`, giving it its own
//!    index (Zenoh `NERO/Control/Mode/BipolarFollower` selects it by this index)
//! 2. To expose it as a `--color-mode` CLI/env default, add a variant to
//!    `DefaultWheelMode` and match it in `DefaultWheelMode::into_wheel_mode`

use palette::{Hsv, IntoColor, LinSrgb, RgbHue, Srgb};
use std::fmt::Debug;
use std::time::Duration;
use std::{array, path::PathBuf, str::FromStr};

use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, trace, warn};

use crate::PublishableMessage;

/// the number of leds (4 banks x 3 LEDs). Each LED is exactly one sysfs
/// multi-led object.
const LED_BANK_SIZE_REAL: usize = 12;
/// the cycle time the color algorithms are recomputed
const CALC_CYCLE_TIME: Duration = Duration::from_millis(10);

/// max length of a value written to sysfs: "255 255 255" is 11 bytes
const SYSFS_STR_LEN: usize = 12;
type SysfsString = heapless::String<SYSFS_STR_LEN>;

/// selects Demo1 (0) or Demo2 (1)
const MODE_TOPIC: &str = "NERO/Control/Mode";
/// switches to a follower, setting the left to right item to the given index
const MODE_FOLLOWER_LR_TOPIC: &str = "NERO/Control/Mode/Follower/LR";
/// switches to a follower, setting the color item to the given index
const MODE_FOLLOWER_COLOR_TOPIC: &str = "NERO/Control/Mode/Follower/Color";
/// switches to a bipolar follower with the given index
const MODE_BIPOLAR_FOLLOWER_TOPIC: &str = "NERO/Control/Mode/BipolarFollower";

/// a color for high level userspace passing off
type WheelColor = Hsv<palette::encoding::Srgb, f32>;
/// the array of colors to make each LED in the banl
type Settings = [WheelColor; LED_BANK_SIZE_REAL];

/// all LEDs off
fn all_off() -> Settings {
    [Hsv::new(0.0, 0.0, 0.0); LED_BANK_SIZE_REAL]
}

#[derive(Default, Debug)]
struct Demo1Vars {
    /// the LED we are currently cycling through
    pub curr_led: usize,
}

#[derive(Default, Debug)]
enum Demo2VarsSequence {
    #[default]
    Red = 0,
    Green,
    Blue,
    Off,
}

#[derive(Default, Debug)]
struct Demo2Vars {
    /// The current LED we are cycling through
    pub curr_led: usize,
    /// the color we are currently on
    pub curr_status: Demo2VarsSequence,
    /// when the color was last switched
    pub last_refresh: Option<tokio::time::Instant>,
}

#[derive(Default, Debug, Clone, Copy)]
struct FollowerItemSettings {
    /// the topic name to get the data from
    pub topic: &'static str,
    /// the minimum value to display when ranging color or LEDs
    pub min: f32,
    /// the maximum value to display when ranging color or LEDs
    pub max: f32,
    /// the color range to represent (only used in color mode) (min=>max)
    /// Use a site like https://www.hslpicker.com/#00ff6a to decide this
    pub color_range: (RgbHue, RgbHue),
}

impl FollowerItemSettings {
    // ADD NEW FOLLOWER HERE
    fn from_idex(idex: usize) -> Self {
        match idex {
            0 => FollowerItemSettings {
                topic: "BMS/Status/Temp_Internal",
                min: 10f32,
                max: 60f32,
                // green to red with number increasing
                color_range: (RgbHue::from(-40f32), RgbHue::from_degrees(169f32)),
            },
            1 => FollowerItemSettings {
                topic: "VCU/CarState/Speed",
                min: 0f32,
                max: 100f32,
                color_range: (RgbHue::from_degrees(-40f32), RgbHue::from_degrees(169f32)),
            },
            2 => FollowerItemSettings {
                topic: "NERO/FLAPPYBIRD/SCORE",
                min: 0f32,
                max: 20f32,
                color_range: (RgbHue::from_degrees(-40f32), RgbHue::from_degrees(169f32)),
            },
            3.. => {
                warn!("Invalid follower item: {}, using default", idex);
                FollowerItemSettings {
                    topic: "NERO/FLAPPYBIRD/SCORE",
                    min: 0f32,
                    max: 20f32,
                    color_range: (RgbHue::from_degrees(-40f32), RgbHue::from_degrees(169f32)),
                }
            }
        }
    }
}

#[derive(Default, Debug)]
struct FollowerSettings {
    pub lr: FollowerItemSettings,
    pub color: FollowerItemSettings,

    pub lr_val: f32,
    pub color_val: f32,

    /// the indexes used to build lr and color, see FollowerItemSettings::from_idex()
    pub lr_idex: usize,
    pub color_idex: usize,
}

impl FollowerSettings {
    fn to_follower_settings(a: usize, b: usize) -> FollowerSettings {
        let lr = FollowerItemSettings::from_idex(a);
        let color = FollowerItemSettings::from_idex(b);
        FollowerSettings {
            lr,
            color,

            lr_val: lr.min,
            color_val: color.min,

            lr_idex: a,
            color_idex: b,
        }
    }
}

#[derive(Default, Debug, Clone, Copy)]
struct BipolarFollowerItemSettings {
    /// the topic name to get the data from
    pub topic: &'static str,
    /// the magnitude (always positive) at which all LEDs are lit while the value is negative
    pub neg_max: f32,
    /// the magnitude (always positive) at which all LEDs are lit while the value is positive
    pub pos_max: f32,
    /// solid color shown while the value is negative
    pub neg_hue: RgbHue,
    /// solid color shown while the value is positive
    pub pos_hue: RgbHue,
}

impl BipolarFollowerItemSettings {
    // ADD NEW BIPOLAR FOLLOWER HERE
    fn from_idex(idex: usize) -> Self {
        match idex {
            0 => BipolarFollowerItemSettings {
                topic: "DTI/Power/DC_Current",
                neg_max: 75f32,
                pos_max: 180f32,
                neg_hue: RgbHue::from_degrees(240f32), // blue
                pos_hue: RgbHue::from_degrees(120f32), // green
            },
            1.. => {
                warn!("Invalid bipolar follower item: {}, using default", idex);
                BipolarFollowerItemSettings {
                    topic: "DTI/Power/DC_Current",
                    neg_max: 75f32,
                    pos_max: 180f32,
                    neg_hue: RgbHue::from_degrees(240f32),
                    pos_hue: RgbHue::from_degrees(120f32),
                }
            }
        }
    }
}

#[derive(Default, Debug)]
struct BipolarFollowerSettings {
    pub item: BipolarFollowerItemSettings,
    pub val: f32,
}

impl BipolarFollowerSettings {
    fn to_bipolar_follower_settings(idex: usize) -> Self {
        BipolarFollowerSettings {
            item: BipolarFollowerItemSettings::from_idex(idex),
            val: 0f32,
        }
    }
}

#[derive(Debug)]
enum WheelMode {
    /// A hue sweep of HSV on a loop
    Demo1(Demo1Vars),
    /// A RGB cycle through each LED
    Demo2(Demo2Vars),
    /// A follower.  One item defines the follower left to right, the other defines the follower for coloring
    /// See FollowerItemSettings::from_idex()
    Follower(FollowerSettings),
    /// A follower driven by a single signed value: LED count grows outward
    /// from zero by magnitude, color is a solid hue selected by sign
    /// (rather than a continuous gradient). See BipolarFollowerItemSettings::from_idex()
    BipolarFollower(BipolarFollowerSettings),
}

impl WheelMode {
    /// Convert from the Zenoh settings to a valid Wheel Mode
    /// If an invalid setting is passed in wheel mode is reset to Demo1
    /// Followers are selected via their own topics, see `MODE_FOLLOWER_*_TOPIC`
    fn from_settings(value: u8) -> Self {
        match value {
            0 => Self::Demo1(Demo1Vars::default()),
            1 => Self::Demo2(Demo2Vars::default()),
            2.. => {
                warn!("Invalid mode, switching to demo 1!");
                Self::Demo1(Demo1Vars::default())
            }
        }
    }
}

/// The default wheel mode to boot the color controller into, before any
/// `NERO/Control/Mode` command has been received over Zenoh.
#[derive(clap::ValueEnum, Clone, Copy, Debug, Default)]
pub enum DefaultWheelMode {
    /// A hue sweep of HSV on a loop
    Demo1,
    /// A RGB cycle through each LED
    Demo2,
    /// A follower reacting to NERO/FlappyBirdScore
    #[default]
    Flappy,
    /// A bipolar follower reacting to DTI/Power/DC_Current
    Power,
}

impl DefaultWheelMode {
    fn into_wheel_mode(self) -> WheelMode {
        match self {
            DefaultWheelMode::Demo1 => WheelMode::Demo1(Demo1Vars::default()),
            DefaultWheelMode::Demo2 => WheelMode::Demo2(Demo2Vars::default()),
            // FlappyBirdScore is follower index 2 -- see FollowerItemSettings::from_idex
            DefaultWheelMode::Flappy => {
                WheelMode::Follower(FollowerSettings::to_follower_settings(2, 2))
            }
            // DTI/Power/DC_Current is bipolar follower index 0 -- see BipolarFollowerItemSettings::from_idex
            DefaultWheelMode::Power => {
                WheelMode::BipolarFollower(BipolarFollowerSettings::to_bipolar_follower_settings(0))
            }
        }
    }
}

/// The sysfs multi-led objects, one per physical LED, in physical order
/// (index 0 = leftmost). Names come from the `label`s in the Odysseus overlay.
///
/// On the PCB each bank's LEDs sit right-to-left relative to the chip's
/// output order: left to right a bank reads D5 (LED_3, OUT6-8),
/// D3 (LED_2, OUT3-5), D4 (LED_1, OUT0-2). So within each bank the
/// order here is led2, led1, led0.
/// Banks left to right: A, B, C, D = LedBank0, 1, 2, 3.
const LED_BANK_WRITE_LISTINGS: [&str; LED_BANK_SIZE_REAL] = [
    "/sys/class/leds/bank0_led2/",
    "/sys/class/leds/bank0_led1/",
    "/sys/class/leds/bank0_led0/",
    "/sys/class/leds/bank1_led2/",
    "/sys/class/leds/bank1_led1/",
    "/sys/class/leds/bank1_led0/",
    "/sys/class/leds/bank2_led2/",
    "/sys/class/leds/bank2_led1/",
    "/sys/class/leds/bank2_led0/",
    "/sys/class/leds/bank3_led2/",
    "/sys/class/leds/bank3_led1/",
    "/sys/class/leds/bank3_led0/",
];

/// Translates (r, g, b) per LED into the `multi_intensity` string for that
/// LED's sysfs object. The value order must match the child LED order in the
/// Odysseus overlay, which is G, R, B on this board.
fn translate_colorspace(
    data: [(u8, u8, u8); LED_BANK_SIZE_REAL],
) -> Result<[SysfsString; LED_BANK_SIZE_REAL], heapless::CapacityError> {
    let mut ret: [SysfsString; LED_BANK_SIZE_REAL] = array::from_fn(|_| SysfsString::new());
    for (out, (r, g, b)) in ret.iter_mut().zip(data) {
        *out = SysfsString::from_str(&format!("{g} {r} {b}"))?;
    }
    Ok(ret)
}

/// Writes the data to the given paths
async fn write_paths(
    data: [SysfsString; LED_BANK_SIZE_REAL],
    path_cache: &[PathBuf; LED_BANK_SIZE_REAL],
) -> () {
    for item in data.into_iter().zip(path_cache) {
        trace!("Color: Writing to file {:?} with {}", item.1, item.0);
        if let Err(err) = tokio::fs::write(item.1, item.0).await {
            warn!("Could not write to file for color controller! {}", err);
        }
    }
}

/// Writes to the path given a identical value for each and every path.
/// Useful for setting brightness
async fn execute_brightness_step(brightness: u8, path_cache: &[PathBuf; LED_BANK_SIZE_REAL]) {
    write_paths(
        // TODO replace with array::repeat
        array::from_fn(|_| SysfsString::from_str(&brightness.to_string()).unwrap()),
        path_cache,
    )
    .await;
}

/// Runs a "tick" at which all of the LED settings are
/// asynchronously converted to RGB and sent
async fn execute_step(settings: Settings, path_cache: &[PathBuf; LED_BANK_SIZE_REAL]) {
    let Ok(res) = translate_colorspace(settings.map(|f| {
        let srgb: Srgb<f32> = f.into_color();
        let lin_rgb_f32: LinSrgb<f32> = srgb.into_color();
        let s2: LinSrgb<u8> = lin_rgb_f32.into_format();
        s2.into_components()
    })) else {
        warn!("Could not translate colorspace for color controller!");
        return;
    };
    write_paths(res, path_cache).await;
}

/// Uses the current mode to calculate the current LED conditions and
/// returns them.
///
/// Returns None of no settings changes are required
fn calculate_settings(mode: &mut WheelMode, last_settings: &Settings) -> Option<Settings> {
    match mode {
        WheelMode::Demo1(demo1_vars) => {
            let mut new_settings = *last_settings;
            // force full saturation/value so the sweeping LED is visible
            // immediately, instead of relying on it having been lit already
            new_settings[demo1_vars.curr_led].saturation = 1f32;
            new_settings[demo1_vars.curr_led].value = 1f32;
            new_settings[demo1_vars.curr_led].hue += RgbHue::from_degrees(1f32);
            if new_settings[demo1_vars.curr_led].hue.into_degrees() > 179f32 {
                new_settings[demo1_vars.curr_led] = Hsv::from_components((0f32, 1f32, 1f32));
                demo1_vars.curr_led += 1;
                if demo1_vars.curr_led >= LED_BANK_SIZE_REAL {
                    demo1_vars.curr_led = 0;
                }
                new_settings[demo1_vars.curr_led] = Hsv::from_components((0f32, 1f32, 1f32));
            }
            Some(new_settings)
        }
        WheelMode::Demo2(demo2_vars) => {
            let mut new_settings = *last_settings;

            match demo2_vars.last_refresh {
                Some(time) => {
                    if time.elapsed() > Duration::from_secs(1) {
                        demo2_vars.last_refresh = Some(tokio::time::Instant::now());
                    } else {
                        return None;
                    }
                }
                None => demo2_vars.last_refresh = Some(tokio::time::Instant::now()),
            }
            match demo2_vars.curr_status {
                Demo2VarsSequence::Red => {
                    new_settings[demo2_vars.curr_led] =
                        Srgb::from_components((1f32, 0f32, 0f32)).into_color();
                    demo2_vars.curr_status = Demo2VarsSequence::Green;
                }
                Demo2VarsSequence::Green => {
                    new_settings[demo2_vars.curr_led] =
                        Srgb::from_components((0f32, 1f32, 0f32)).into_color();
                    demo2_vars.curr_status = Demo2VarsSequence::Blue;
                }
                Demo2VarsSequence::Blue => {
                    new_settings[demo2_vars.curr_led] =
                        Srgb::from_components((0f32, 0f32, 1f32)).into_color();
                    demo2_vars.curr_status = Demo2VarsSequence::Off;
                }
                Demo2VarsSequence::Off => {
                    new_settings[demo2_vars.curr_led] =
                        Srgb::from_components((0f32, 0f32, 0f32)).into_color();
                    demo2_vars.curr_status = Demo2VarsSequence::Red;
                    demo2_vars.curr_led += 1;
                    if demo2_vars.curr_led >= LED_BANK_SIZE_REAL {
                        demo2_vars.curr_led = 0;
                    }
                }
            }

            Some(new_settings)
        }
        WheelMode::Follower(settings) => {
            let mut new_settings = *last_settings;
            // first handle the lr, getting amt_on, the amount of LEDs that should be lit (left to right)
            let amt_on = if settings.lr_val >= settings.lr.max {
                LED_BANK_SIZE_REAL
            } else if settings.lr_val <= settings.lr.min {
                1 // always one led on
            } else {
                // there are effectively LED_BANK_SIZE_REAL - 1 steps since the first one is always on
                ((LED_BANK_SIZE_REAL - 1) as f32
                    * ((settings.lr_val - settings.lr.min) / (settings.lr.max - settings.lr.min)))
                    .round() as usize
                    + 1
            };

            // now get the hue of each lit up LED
            let color_range = settings.color.max - settings.color.min;
            let multiplier = if color_range.abs() <= f32::EPSILON {
                0f32
            } else {
                (settings
                    .color_val
                    .clamp(settings.color.min, settings.color.max)
                    - settings.color.min)
                    / color_range
            };
            let hue_raw = (multiplier
                * (settings.color.color_range.1.into_positive_degrees()
                    - settings.color.color_range.0.into_positive_degrees()))
                + settings.color.color_range.0.into_positive_degrees();

            for (index, value) in new_settings.iter_mut().enumerate() {
                if index + 1 > amt_on {
                    *value = Hsv::new_srgb_const(RgbHue::new(0.0f32), 0.0f32, 0.0f32);
                    continue;
                } else {
                    *value = Hsv::new_srgb_const(RgbHue::new(hue_raw), 1.0f32, 1.0f32);
                }
            }

            Some(new_settings)
        }
        WheelMode::BipolarFollower(settings) => {
            let mut new_settings = *last_settings;

            // pick the solid color and full-scale magnitude for whichever
            // side of zero the value currently sits on
            let (hue, magnitude, max) = if settings.val < 0f32 {
                (settings.item.neg_hue, -settings.val, settings.item.neg_max)
            } else {
                (settings.item.pos_hue, settings.val, settings.item.pos_max)
            };

            let amt_on = if max.abs() <= f32::EPSILON {
                1 // always one led on
            } else {
                // there are effectively LED_BANK_SIZE_REAL - 1 steps since the first one is always on
                ((LED_BANK_SIZE_REAL - 1) as f32 * (magnitude.clamp(0f32, max) / max)).round()
                    as usize
                    + 1
            };

            for (index, value) in new_settings.iter_mut().enumerate() {
                if index + 1 > amt_on {
                    *value = Hsv::new_srgb_const(RgbHue::new(0.0f32), 0.0f32, 0.0f32);
                } else {
                    *value = Hsv::new_srgb_const(hue, 1.0f32, 1.0f32);
                }
            }

            Some(new_settings)
        }
    }
}

/// Handle recieving a Zenoh message, which could either do nothing or
/// mutate the brightness or mode.
///
/// Returns whether existing settings should be reset
fn handle_recv_msg(msg: PublishableMessage, brightness: &mut u8, mode: &mut WheelMode) -> bool {
    // handle following
    match mode {
        WheelMode::Demo1(_) => (),
        WheelMode::Demo2(_) => (),
        WheelMode::Follower(settings) => {
            let mut updated = false;
            if msg.topic == settings.lr.topic {
                settings.lr_val = msg.data;
                updated = true;
            }
            if msg.topic == settings.color.topic {
                settings.color_val = msg.data;
                updated = true;
            }
            if updated {
                return false;
            }
        }
        WheelMode::BipolarFollower(settings) => {
            if msg.topic == settings.item.topic {
                settings.val = msg.data;
                return false;
            }
        }
    }
    match msg.topic.as_str() {
        "NERO/Control/LEDBrightness" => {
            let val = msg.data;
            if !(0.0f32..=1.0f32).contains(&val) {
                warn!("Invalid brightness value: {}", val);
                return false;
            }
            *brightness = (val * 255.0f32) as u8;
            false
        }
        MODE_TOPIC => {
            *mode = WheelMode::from_settings(msg.data as u8);
            info!("Switching color controller to mode: {:?}", mode);
            true
        }
        MODE_FOLLOWER_LR_TOPIC | MODE_FOLLOWER_COLOR_TOPIC => {
            let idex = msg.data as usize;
            // keep the other half of an existing follower, otherwise use the same item for both
            let (lr, color) = match mode {
                WheelMode::Follower(settings) => (settings.lr_idex, settings.color_idex),
                _ => (idex, idex),
            };
            let (lr, color) = if msg.topic == MODE_FOLLOWER_LR_TOPIC {
                (idex, color)
            } else {
                (lr, idex)
            };
            *mode = WheelMode::Follower(FollowerSettings::to_follower_settings(lr, color));
            info!("Switching color controller to mode: {:?}", mode);
            true
        }
        MODE_BIPOLAR_FOLLOWER_TOPIC => {
            *mode = WheelMode::BipolarFollower(
                BipolarFollowerSettings::to_bipolar_follower_settings(msg.data as usize),
            );
            info!("Switching color controller to mode: {:?}", mode);
            true
        }
        _ => false,
    }
}

pub async fn color_controller(
    cancel_token: CancellationToken,
    mut zenoh_recv_rx: broadcast::Receiver<PublishableMessage>,
    default_mode: DefaultWheelMode,
) {
    // cache the paths for quick reuse here, because building a Path is zero cost but also I am afraid
    let path_cache: [PathBuf; LED_BANK_SIZE_REAL] = LED_BANK_WRITE_LISTINGS.map(|f| {
        PathBuf::from_str(&format!("{}multi_intensity", f)).expect("Could not parse path")
    });
    let brightness_cache: [PathBuf; LED_BANK_SIZE_REAL] = LED_BANK_WRITE_LISTINGS
        .map(|f| PathBuf::from_str(&format!("{}brightness", f)).expect("Could not parse path"));

    // smaller than fastest human color change (about 13ms)
    let mut tick_size = tokio::time::interval(CALC_CYCLE_TIME);

    // the default boot mode, chosen via CLI/env (falls back to Flappy if unset)
    let mut current_mode = default_mode.into_wheel_mode();
    let mut current_brightness = 175;
    // boot brightness is always zero for some reason with multi-led
    let mut last_brightness = 0;

    // default to all LEDs off before a boot mode kicks in
    let mut last_settings: Settings = all_off();

    loop {
        tokio::select! {
            _ = cancel_token.cancelled() => {
                debug!("Shutting down color controller!");
                break;
            },
            _ = tick_size.tick() => {
                // only update brightness if it changes
                if last_brightness != current_brightness {
                    trace!("Updating brightness to {}", current_brightness);
                    execute_brightness_step(current_brightness, &brightness_cache).await;
                    last_brightness = current_brightness;
                }
                // only update settings if they change, as this write can be expensive
                if let Some(settings) = calculate_settings(&mut current_mode, &last_settings) {
                    // yet another check
                    if settings != last_settings {
                        trace!("Writing new settings for color! {:?}", settings);
                        execute_step(settings, &path_cache).await;
                        last_settings = settings;
                    }
                }
            },
            Ok(msg) = zenoh_recv_rx.recv() => {
                if handle_recv_msg(msg, &mut current_brightness, &mut current_mode) {
                    last_settings = all_off();
                }
            }
        }
    }
}
