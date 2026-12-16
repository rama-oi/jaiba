//! Bind supervised serial discovery to an IOKit attachment, never a reusable USB address.
use crate::app::{App, lock_app};
use std::{
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
pub type Session = Arc<OnceLock<Watch>>;
pub struct Watch {
    last: Mutex<Option<Instant>>,
    #[cfg(test)]
    simulated: bool,
}
const MAX_AGE: Duration = Duration::from_secs(1);
type Devices = Vec<(u8, u8, u64)>;

#[cfg(target_os = "macos")]
pub fn snapshot() -> anyhow::Result<Devices> {
    use nusb::MaybeFuture;
    Ok(nusb::list_devices()
        .wait()?
        .filter(|d| d.vendor_id() == 0x1050)
        .map(|d| {
            (
                (d.location_id() >> 24) as u8,
                d.device_address(),
                d.registry_entry_id(),
            )
        })
        .collect())
}
#[cfg(not(target_os = "macos"))]
pub fn snapshot() -> anyhow::Result<Devices> {
    anyhow::bail!("disconnect monitoring requires macOS")
}

fn selected(list: &Devices, bus: u8, address: u8) -> Option<u64> {
    let mut ids = list.iter().filter(|d| (d.0, d.1) == (bus, address));
    let id = ids.next()?.2;
    (id != 0 && ids.next().is_none()).then_some(id)
}
pub fn bind(session: &Session, list: Devices, bus: u8, address: u8) -> anyhow::Result<()> {
    let id =
        selected(&list, bus, address).ok_or_else(|| anyhow::anyhow!("unknown USB attachment"))?;
    anyhow::ensure!(
        selected(&snapshot()?, bus, address) == Some(id),
        "device changed"
    );
    let _ = session.set(Watch {
        last: Mutex::new(Some(Instant::now())),
        #[cfg(test)]
        simulated: false,
    });
    let weak = Arc::downgrade(session);
    std::thread::Builder::new().spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(200));
            if weak.strong_count() == 0 {
                break;
            }
            let start = Instant::now();
            let ok = snapshot().is_ok_and(|list| selected(&list, bus, address) == Some(id));
            let Some(session) = weak.upgrade() else { break };
            let Ok(mut last) = session.get().unwrap().last.lock() else {
                break;
            };
            if !ok || last.is_none_or(|t| t.elapsed() >= MAX_AGE) {
                *last = None;
                break;
            }
            *last = Some(start);
        }
    })?;
    Ok(())
}
#[cfg(test)]
pub fn simulate(session: &Session) {
    let _ = session.set(Watch {
        last: Mutex::new(Some(Instant::now())),
        simulated: true,
    });
}
#[cfg(test)]
pub fn remove(session: &Session) {
    *session.get().unwrap().last.lock().unwrap() = None;
}
pub fn valid(session: &Session, since: Option<Instant>) -> bool {
    let Some(w) = session.get() else { return true };
    let Ok(last) = w.last.lock() else {
        return false;
    };
    #[cfg(test)]
    if w.simulated {
        return last.is_some();
    }
    last.is_some_and(|t| t.elapsed() < MAX_AGE && since.is_none_or(|s| t >= s))
}
pub fn fresh(session: &Session) -> anyhow::Result<()> {
    let start = Instant::now();
    while !valid(session, Some(start)) {
        anyhow::ensure!(
            valid(session, None) && start.elapsed() < MAX_AGE,
            "USB monitor unavailable"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}
pub fn enforce(app: &mut App) -> bool {
    // A user may opt out of idle locking. A multi-key session still needs
    // continuous attachment proof for authentication and every write.
    if app.config.lock_on_disconnect == Some(false)
        && app.hardware_attempt.is_none()
        && !app.unsaved_changes
    {
        return false;
    }
    if valid(&app.presence, None) {
        return false;
    }
    let dirty = app.save.consent;
    lock_app(app);
    app.login_error = Some(
        if dirty {
            "Key removed or monitor lost. Draft discarded. R to retry."
        } else {
            "Key removed or monitor lost. R to authenticate."
        }
        .into(),
    );
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_heartbeat_is_not_presence() {
        let session = Session::default();
        let _ = session.set(Watch {
            last: Mutex::new(Some(Instant::now() - MAX_AGE)),
            simulated: false,
        });
        assert!(!valid(&session, None));
        assert!(fresh(&session).is_err());
    }
    #[test]
    fn selected_attachment_survives_unrelated_removal_but_not_replug() {
        let all = vec![(1, 2, 111), (1, 3, 222)];
        let id = selected(&all, 1, 2);
        assert_eq!(id, Some(111));
        assert_eq!(id, selected(&vec![all[0]], 1, 2));
        assert_ne!(id, selected(&vec![all[1]], 1, 2));
        assert_ne!(id, selected(&vec![(1, 2, 333)], 1, 2));
        assert_eq!(None, selected(&vec![all[0], all[0]], 1, 2));
    }
}
