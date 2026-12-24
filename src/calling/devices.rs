//! The microphones, speakers and cameras of this computer. Enumeration can be
//! slow or block on a driver: never call it from the UI or an audio callback.
use crate::settings::DeviceChoice;
use cpal::traits::{DeviceTrait, HostTrait};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard},
};

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Devices {
    pub microphones: Vec<DeviceChoice>,
    pub speakers: Vec<DeviceChoice>,
    pub cameras: Vec<DeviceChoice>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Side {
    Input = 0,
    Output = 1,
}

pub(crate) fn list(demo: bool) -> Devices {
    if demo {
        let named = |names: &[&str]| {
            names
                .iter()
                .map(|name| DeviceChoice {
                    id: format!("demo:{name}"),
                    name: (*name).into(),
                })
                .collect()
        };
        return Devices {
            microphones: named(&["Studio Microphone", "Headset Microphone"]),
            speakers: named(&["Built-in Speakers", "Headset"]),
            cameras: named(&["Integrated Camera", "USB Camera"]),
        };
    }
    Devices {
        microphones: audio(Side::Input),
        speakers: audio(Side::Output),
        cameras: cameras()
            .unwrap_or_else(|error| {
                log::warn!("Could not list cameras: {error:#}");
                Vec::new()
            })
            .into_iter()
            .map(|(choice, _)| choice)
            .collect(),
    }
}

/// ALSA lists every plugin of every card. Offer the sound servers and one
/// converting entry per device, named by card so it survives a restart.
#[cfg(target_os = "linux")]
fn offered(id: &cpal::DeviceId) -> bool {
    match id.id().strip_prefix("plughw:CARD=") {
        Some(card) => !card.starts_with(|c: char| c.is_ascii_digit()),
        None => matches!(id.id(), "pipewire" | "pulse"),
    }
}
#[cfg(not(target_os = "linux"))]
fn offered(_: &cpal::DeviceId) -> bool {
    true
}

fn audio(side: Side) -> Vec<DeviceChoice> {
    let devices = match cpal::default_host().devices() {
        Ok(devices) => devices,
        Err(error) => {
            log::warn!("Could not list audio devices: {error}");
            return Vec::new();
        }
    };
    devices
        .filter(|device| match side {
            Side::Input => device.supports_input(),
            Side::Output => device.supports_output(),
        })
        .filter_map(|device| {
            let id = device.id().ok().filter(offered)?;
            Some(DeviceChoice {
                name: device.to_string(),
                id: id.to_string(),
            })
        })
        .collect()
}

pub(super) fn chosen_audio(choice: &DeviceChoice) -> Option<cpal::Device> {
    cpal::default_host().device_by_id(&choice.id.parse().ok()?)
}

pub(super) fn default_audio(side: Side) -> Option<cpal::Device> {
    let host = cpal::default_host();
    match side {
        Side::Input => host.default_input_device(),
        Side::Output => host.default_output_device(),
    }
}

/// Nokhwa starts and stops Media Foundation through one unsynchronized flag,
/// so listing, opening and closing cameras must take turns.
pub(super) fn camera_turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::{
            Media::MediaFoundation::{MF_VERSION, MFSTARTUP_NOSOCKET, MFStartup},
            System::Com::CoIncrementMTAUsage,
        };
        // Cameras are listed and opened from several threads, but nokhwa sets
        // up COM only on the first. Keep a process-wide apartment and one Media
        // Foundation reference so closing a camera cannot break another thread.
        static KEEP: std::sync::Once = std::sync::Once::new();
        KEEP.call_once(|| unsafe {
            if let Err(error) = CoIncrementMTAUsage() {
                log::warn!("Camera setup: {error}");
            }
            if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) {
                log::warn!("Camera setup: {error}");
            }
        });
    }
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Cameras with their current index. The index changes as devices come and go;
/// the identity does not.
pub(super) fn cameras() -> anyhow::Result<Vec<(DeviceChoice, nokhwa::utils::CameraIndex)>> {
    let mut found = {
        let _turn = camera_turn();
        nokhwa::query(nokhwa::utils::ApiBackend::Auto)?
    };
    // A webcam also exposes metadata nodes that never deliver pictures.
    #[cfg(target_os = "linux")]
    found.retain(|camera| {
        std::fs::read_to_string(format!(
            "/sys/class/video4linux/video{}/index",
            camera.index()
        ))
        .map_or(true, |index| index.trim() == "0")
    });
    found.sort_by_key(|camera| camera.index().as_index().unwrap_or(u32::MAX));
    let mut seen = HashMap::<String, usize>::new();
    Ok(found
        .into_iter()
        .map(|camera| {
            let name = camera.human_name();
            let mut id = camera.misc();
            if id.is_empty() {
                // V4L2 has no stable identifier: tell equal models apart by order.
                let count = seen.entry(name.clone()).or_default();
                *count += 1;
                id = format!("{name}#{count}");
            }
            (DeviceChoice { id, name }, camera.index().clone())
        })
        .collect())
}
