//! Finding Cast devices on the network.
//!
//! A Cast device announces itself over mDNS as `_googlecast._tcp`, with a TXT
//! record that names it (`fn`), says what model it is (`md`), gives its
//! stable id (`id`) and what it can do (`ca`). Discovery asks on every
//! network interface, since the device may be on any of them, and lists what
//! answers until it is dropped.

use mdns_sd::{ResolvedService, ServiceDaemon, ServiceEvent};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

/// The DNS-SD service every Cast device announces.
pub const SERVICE: &str = "_googlecast._tcp.local.";

/// Bits of the `ca` capability mask, as Chromium names them.
const VIDEO_OUT: u32 = 1 << 0;
const MULTIZONE_GROUP: u32 = 1 << 5;

/// A Cast device on the network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// The device's own id, the same across restarts and addresses.
    pub id: String,
    /// The name its owner gave it, as "Living Room TV".
    pub name: String,
    /// What it is, as "Chromecast" or "Google TV Streamer".
    pub model: String,
    /// Where its Cast channel listens.
    pub address: SocketAddr,
    /// It shows pictures. Speakers and speaker groups do not.
    pub video: bool,
    /// The mDNS name it answers to, which its departure names.
    fullname: String,
}

impl Device {
    /// A device from what its announcement says: its mDNS name, an address,
    /// its port and the values of its TXT record.
    fn from_announcement<'a>(
        fullname: &str,
        address: IpAddr,
        port: u16,
        txt: impl Fn(&str) -> Option<&'a str>,
    ) -> Option<Self> {
        let capabilities = txt("ca").and_then(|value| value.parse::<u32>().ok());
        let instance = fullname.strip_suffix(SERVICE).unwrap_or(fullname).trim_end_matches('.');
        let name = txt("fn").filter(|name| !name.trim().is_empty()).unwrap_or(instance);
        Some(Self {
            id: txt("id").unwrap_or(instance).to_owned(),
            name: name.trim().to_owned(),
            model: txt("md").unwrap_or_default().trim().to_owned(),
            address: SocketAddr::new(address, port),
            // A device that does not say is offered rather than hidden.
            video: capabilities.is_none_or(|mask| mask & VIDEO_OUT != 0 && mask & MULTIZONE_GROUP == 0),
            fullname: fullname.to_owned(),
        })
    }

    fn from_service(service: &ResolvedService) -> Option<Self> {
        // The relay listens on IPv4, so the device is reached there too. The
        // lowest address is taken, so the same one is used every time.
        let address = service.get_addresses_v4().into_iter().min()?;
        Self::from_announcement(&service.fullname, IpAddr::V4(address), service.port, |key| {
            service.get_property_val_str(key)
        })
    }
}

/// The mDNS responder every search goes through, one for the whole app:
/// mdns-sd hangs on Windows when a process starts a second one
/// (keepsimple1/mdns-sd#478). Dropping it ends its thread.
pub struct Browser {
    daemon: ServiceDaemon,
}

impl Browser {
    pub fn new() -> Result<Self, mdns_sd::Error> {
        Ok(Self { daemon: ServiceDaemon::new()? })
    }

    /// Starts asking for Cast devices. `wake` is called whenever one comes
    /// or goes.
    pub fn search(&self, wake: impl Fn() + Send + 'static) -> Result<Discovery, mdns_sd::Error> {
        let events = self.daemon.browse(SERVICE)?;
        let devices = Arc::new(Mutex::new(Vec::new()));
        let list = devices.clone();
        std::thread::Builder::new()
            .name("cast-discovery".to_owned())
            .spawn(move || {
                // The channel closes, or says the search stopped, once the
                // search is dropped.
                while let Ok(event) = events.recv() {
                    if matches!(event, ServiceEvent::SearchStopped(_)) {
                        return;
                    }
                    let Ok(mut devices) = list.lock() else { return };
                    if record(&mut devices, event) {
                        drop(devices);
                        wake();
                    }
                }
            })
            .map_err(|err| mdns_sd::Error::Msg(format!("could not start discovery: {err}")))?;
        Ok(Discovery { daemon: self.daemon.clone(), devices })
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        // An error only says the daemon already stopped.
        let _ = self.daemon.shutdown();
    }
}

/// A search while it runs. Dropping it stops asking.
pub struct Discovery {
    daemon: ServiceDaemon,
    devices: Arc<Mutex<Vec<Device>>>,
}

impl Discovery {

    /// The devices found so far, by name.
    pub fn devices(&self) -> Vec<Device> {
        let Ok(devices) = self.devices.lock() else {
            return Vec::new();
        };
        let mut list = devices.clone();
        list.sort_by_key(|device| device.name.to_lowercase());
        list
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        // An error only says the daemon already stopped.
        let _ = self.daemon.stop_browse(SERVICE);
    }
}

/// Puts an event into the list. True when the list changed.
fn record(devices: &mut Vec<Device>, event: ServiceEvent) -> bool {
    match event {
        ServiceEvent::ServiceResolved(service) => match Device::from_service(&service) {
            Some(device) => upsert(devices, device),
            None => false,
        },
        ServiceEvent::ServiceRemoved(_, fullname) => {
            let before = devices.len();
            devices.retain(|device| device.fullname != fullname);
            devices.len() != before
        }
        _ => false,
    }
}

/// Adds a device, or updates the one with its id: a device that comes back
/// at another address is still the same device.
fn upsert(devices: &mut Vec<Device>, device: Device) -> bool {
    match devices.iter_mut().find(|known| known.id == device.id) {
        Some(known) if *known == device => false,
        Some(known) => {
            *known = device;
            true
        }
        None => {
            devices.push(device);
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::net::Ipv4Addr;

    const FULLNAME: &str = "Chromecast-Ultra-0c1d2e3f._googlecast._tcp.local.";

    fn announce(txt: &[(&'static str, &'static str)]) -> Option<Device> {
        let txt: HashMap<&str, &'static str> = txt.iter().copied().collect();
        Device::from_announcement(FULLNAME, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 30)), 8009, |key| {
            txt.get(key).copied()
        })
    }

    #[test]
    fn a_television_is_named_as_its_owner_named_it() {
        let device = announce(&[("id", "0c1d2e3f"), ("fn", "Living Room TV"), ("md", "Chromecast Ultra"), ("ca", "201221")]);

        assert_eq!(
            device,
            Some(Device {
                id: "0c1d2e3f".to_owned(),
                name: "Living Room TV".to_owned(),
                model: "Chromecast Ultra".to_owned(),
                address: "192.168.1.30:8009".parse().unwrap(),
                video: true,
                fullname: FULLNAME.to_owned(),
            })
        );
    }

    #[test]
    fn a_speaker_shows_no_pictures() {
        let device = announce(&[("fn", "Kitchen speaker"), ("md", "Google Nest Mini"), ("ca", "199172")]);

        assert_eq!(device.map(|device| device.video), Some(false));
    }

    #[test]
    fn a_speaker_group_shows_no_pictures() {
        let device = announce(&[("fn", "Whole house"), ("md", "Google Cast Group"), ("ca", "199717")]);

        assert_eq!(device.map(|device| device.video), Some(false));
    }

    #[test]
    fn a_device_that_does_not_say_what_it_can_do_is_offered() {
        let device = announce(&[("fn", "Bedroom")]);

        assert_eq!(device.map(|device| device.video), Some(true));
    }

    #[test]
    fn a_device_without_a_name_goes_by_its_instance_name() {
        let device = announce(&[("md", "Chromecast")]);

        assert_eq!(device.map(|device| device.name), Some("Chromecast-Ultra-0c1d2e3f".to_owned()));
    }

    #[test]
    fn a_device_seen_again_unchanged_changes_nothing() {
        let device = announce(&[("id", "a"), ("fn", "TV")]).unwrap();
        let mut devices = vec![device.clone()];

        assert!(!upsert(&mut devices, device));
    }

    #[test]
    fn a_device_at_a_new_address_replaces_its_old_entry() {
        let device = announce(&[("id", "a"), ("fn", "TV")]).unwrap();
        let mut devices = vec![device.clone()];
        let moved = Device { address: "192.168.1.31:8009".parse().unwrap(), ..device };

        upsert(&mut devices, moved.clone());

        assert_eq!(devices, [moved]);
    }
}
