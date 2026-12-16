//! Supervision for a single short hardware worker. Hardware inputs and outputs
//! are sent through pipes, never through arguments or environment variables.
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

static HARDWARE_OPERATION: Mutex<()> = Mutex::new(());
const MAX_REQUEST: usize = 128;
const MAX_RESPONSE: u64 = 128;
static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);
#[cfg(test)]
pub(crate) static TEST_SERIAL: Mutex<()> = Mutex::new(());

/// Wait for the active supervised operation to stop after cancellation.
pub fn wait_until_idle(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match HARDWARE_OPERATION.try_lock() {
            Ok(_guard) => return true,
            Err(std::sync::TryLockError::Poisoned(_)) => return false,
            Err(std::sync::TryLockError::WouldBlock) => {}
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn exchange(payload: &[u8], timeout: Duration, cancelled: &AtomicBool) -> anyhow::Result<Vec<u8>> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("--jaiba-usb-worker");
    exchange_command(payload, timeout, cancelled, &mut command)
}

fn exchange_command(
    payload: &[u8],
    timeout: Duration,
    cancelled: &AtomicBool,
    command: &mut Command,
) -> anyhow::Result<Vec<u8>> {
    let id = loop {
        let current = NEXT_REQUEST_ID.load(Ordering::Relaxed);
        let next = current
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("worker request identifier exhausted"))?;
        if NEXT_REQUEST_ID
            .compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            break current;
        }
    };
    let mut request = id.to_be_bytes().to_vec();
    request.extend_from_slice(payload);
    let response = supervise(command, &request, timeout, cancelled)?;
    decode_response(id, &response)
}

/// A selected YubiKey, whose KDBX challenges are handled by a supervised process.
pub struct SupervisedProvider {
    pub serial: u32,
    pub slot: u8,
    pub timeout: Duration,
    pub cancelled: Arc<AtomicBool>,
    #[cfg(test)]
    test_script: Option<&'static str>,
}

impl SupervisedProvider {
    #[cfg(test)]
    pub(crate) fn set_test_script(&mut self, script: Option<&'static str>) {
        self.test_script = script;
    }
    pub fn new(serial: u32, slot: u8, timeout: Duration, cancelled: Arc<AtomicBool>) -> Self {
        Self {
            serial,
            slot,
            timeout,
            cancelled,
            #[cfg(test)]
            test_script: None,
        }
    }
}

impl keepass::ChallengeResponseProvider for SupervisedProvider {
    fn respond(&self, value: &[u8]) -> Result<Vec<u8>, String> {
        #[cfg(test)]
        if let Some(script) = self.test_script {
            let mut command = Command::new("/usr/bin/python3");
            command.arg("-c").arg(script);
            return challenge_command(
                self.serial,
                self.slot,
                value,
                self.timeout,
                &self.cancelled,
                &mut command,
            )
            .map_err(|error| error.to_string());
        }
        challenge(self.serial, self.slot, value, self.timeout, &self.cancelled)
            .map_err(|error| error.to_string())
    }
}

fn decode_response(id: u64, response: &[u8]) -> anyhow::Result<Vec<u8>> {
    if response.len() < 9 || response[..8] != id.to_be_bytes() {
        anyhow::bail!("invalid worker response identifier");
    }
    Ok(response[8..].to_vec())
}

pub type Device = (u32, u8, u8);
pub fn discover(timeout: Duration, cancelled: &AtomicBool) -> anyhow::Result<Vec<Device>> {
    let response = exchange(&[1, 0, 0, 0, 0, 0, 0], timeout, cancelled)?;
    anyhow::ensure!(
        response.first() == Some(&0) && response[1..].chunks_exact(6).remainder().is_empty(),
        "invalid discovery result"
    );
    response[1..]
        .chunks_exact(6)
        .map(|d| Ok((u32::from_be_bytes(d[..4].try_into()?), d[4], d[5])))
        .collect()
}
/// One inventory per attempt. An explicit choice must still be present on rescan.
pub fn select(
    settings: &crate::config::YubiKeyConfig,
    devices: &[Device],
    choice: Option<u32>,
) -> anyhow::Result<Vec<Device>> {
    if settings.serial.is_none() {
        anyhow::ensure!(devices.len() == 1, "ambiguous device selection");
    }
    let mut allowed: Vec<_> = devices
        .iter()
        .copied()
        .filter(|d| settings.permits(d.0))
        .collect();
    allowed.sort_unstable_by_key(|d| d.0);
    anyhow::ensure!(
        !allowed.windows(2).any(|w| w[0].0 == w[1].0),
        "duplicate device identity"
    );
    if let Some(serial) = choice {
        allowed.retain(|d| d.0 == serial);
    } else if let Some(primary) = allowed.iter().find(|d| Some(d.0) == settings.serial) {
        return Ok(vec![*primary]);
    }
    Ok(allowed)
}

/// Execute a fresh challenge for the selected serial and slot.
pub fn challenge(
    serial: u32,
    slot: u8,
    value: &[u8],
    timeout: Duration,
    cancelled: &AtomicBool,
) -> anyhow::Result<Vec<u8>> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("--jaiba-usb-worker");
    challenge_command(serial, slot, value, timeout, cancelled, &mut command)
}

fn challenge_command(
    serial: u32,
    slot: u8,
    value: &[u8],
    timeout: Duration,
    cancelled: &AtomicBool,
    command: &mut Command,
) -> anyhow::Result<Vec<u8>> {
    if serial == 0 || !matches!(slot, 1 | 2) || value.is_empty() || value.len() >= 64 {
        anyhow::bail!("invalid YubiKey challenge request");
    }
    let mut request = vec![1, 1, slot];
    request.extend_from_slice(&serial.to_be_bytes());
    request.push(value.len() as u8);
    request.extend_from_slice(value);
    let response = exchange_command(&request, timeout, cancelled, command)?;
    if response.len() != 21 || response[0] != 0 {
        anyhow::bail!("YubiKey challenge failed");
    }
    Ok(response[1..].to_vec())
}

/// Private process entry point. Only USB operations happen here; it cannot
/// access database paths or authorize database replacement.
pub fn hardware_worker() -> std::io::Result<()> {
    let mut request = Vec::new();
    std::io::stdin()
        .take((MAX_REQUEST + 1) as u64)
        .read_to_end(&mut request)?;
    if request.len() < 8 || request.len() > MAX_REQUEST {
        return Ok(());
    }
    let mut response = request[..8].to_vec();
    response.extend_from_slice(&hardware_request(&request[8..]).unwrap_or_else(|_| vec![1]));
    std::io::stdout().write_all(&response)
}

fn hardware_request(request: &[u8]) -> anyhow::Result<Vec<u8>> {
    use challenge_response::{
        ChallengeResponse,
        config::{Config, Mode, Slot},
    };
    if request.len() < 7 || request.len() > MAX_REQUEST || request[0] != 1 {
        anyhow::bail!("invalid request");
    }
    let serial = u32::from_be_bytes(request[3..7].try_into()?);
    let mut client = ChallengeResponse::new()?;
    match request[1] {
        0 if request == [1, 0, 0, 0, 0, 0, 0] => {
            let mut response = vec![0];
            for device in client
                .find_all_devices()?
                .into_iter()
                .filter(|d| d.vendor_id == 0x1050)
            {
                response.extend_from_slice(&device.serial.unwrap_or_default().to_be_bytes());
                response.extend_from_slice(&[device.bus_id, device.address_id]);
            }
            Ok(response)
        }
        1 if request.len() >= 9 && serial != 0 && matches!(request[2], 1 | 2) => {
            let len = request[7] as usize;
            if len == 0 || len >= 64 || request.len() != 8 + len {
                anyhow::bail!("invalid challenge");
            }
            let mut matches = client
                .find_all_devices()?
                .into_iter()
                .filter(|d| d.vendor_id == 0x1050 && d.serial == Some(serial));
            let device = matches
                .next()
                .ok_or_else(|| anyhow::anyhow!("selected key unavailable"))?;
            anyhow::ensure!(matches.next().is_none(), "ambiguous serial");
            let slot = Slot::from_int(request[2] as usize)
                .ok_or_else(|| anyhow::anyhow!("invalid slot"))?;
            let config = Config::new_from(device)
                .set_variable_size(true)
                .set_mode(Mode::Sha1)
                .set_slot(slot);
            let response = client.challenge_response_hmac(&request[8..], config)?;
            let mut bytes = vec![0];
            bytes.extend_from_slice(&response);
            Ok(bytes)
        }
        _ => anyhow::bail!("invalid operation"),
    }
}

/// Runs at most one worker, bounding its execution and reaping it on failure.
/// The caller must validate the worker-specific response protocol.
pub fn supervise(
    command: &mut Command,
    request: &[u8],
    timeout: Duration,
    cancelled: &AtomicBool,
) -> anyhow::Result<Vec<u8>> {
    if request.len() > MAX_REQUEST || timeout.is_zero() {
        anyhow::bail!("invalid worker request or timeout");
    }
    let _operation = HARDWARE_OPERATION
        .try_lock()
        .map_err(|_| anyhow::anyhow!("hardware operation already in progress"))?;
    if cancelled.load(Ordering::Acquire) {
        anyhow::bail!("hardware operation cancelled");
    }
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| anyhow::anyhow!("invalid worker timeout"))?;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| anyhow::anyhow!("worker stdin unavailable"))?;
    if let Err(error) = input.write_all(request) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error.into());
    }
    drop(input);
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("worker stdout unavailable"))?;
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = sender.send(result);
    });
    loop {
        if cancelled.load(Ordering::Acquire) || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("hardware operation cancelled or timed out");
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    anyhow::bail!("hardware worker failed");
                }
                let bytes = loop {
                    if cancelled.load(Ordering::Acquire) || Instant::now() >= deadline {
                        anyhow::bail!("hardware operation cancelled or timed out");
                    }
                    match receiver.recv_timeout(
                        Duration::from_millis(10)
                            .min(deadline.saturating_duration_since(Instant::now())),
                    ) {
                        Ok(bytes) => break bytes?,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            anyhow::bail!("worker output unavailable")
                        }
                    }
                };
                if bytes.len() as u64 > MAX_RESPONSE {
                    anyhow::bail!("oversized worker response");
                }
                if cancelled.load(Ordering::Acquire) || Instant::now() >= deadline {
                    anyhow::bail!("hardware operation cancelled or timed out");
                }
                return Ok(bytes);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kdbx_open_uses_supervised_provider_and_rejects_bad_or_cancelled_responses() {
        use keepass::{ChallengeResponseKey, Database, DatabaseKey, ExternalChallengeProvider};
        let _test = TEST_SERIAL.lock().unwrap();
        let software = DatabaseKey::new().with_challenge_response_key(
            ChallengeResponseKey::LocalChallenge("0102030405060708090a0b0c0d0e0f1011121314".into()),
        );
        let mut fixture = Vec::new();
        let mut db = Database::new();
        db.root_mut().add_entry();
        db.save(&mut fixture, software).unwrap();
        const GOOD: &str = "import sys,hmac,hashlib\nr=sys.stdin.buffer.read()\nassert r[8:11]==bytes([1,1,2]) and int.from_bytes(r[11:15],'big')==123\nc=r[16:]\nassert len(c)==r[15]\nsys.stdout.buffer.write(r[:8]+b'\\x00'+hmac.new(bytes.fromhex('0102030405060708090a0b0c0d0e0f1011121314'),c,hashlib.sha1).digest())";
        const GOOD_SLOT_1: &str = "import sys,hmac,hashlib\nr=sys.stdin.buffer.read()\nassert r[8:11]==bytes([1,1,1]) and int.from_bytes(r[11:15],'big')==123\nc=r[16:]\nassert len(c)==r[15]\nsys.stdout.buffer.write(r[:8]+b'\\x00'+hmac.new(bytes.fromhex('0102030405060708090a0b0c0d0e0f1011121314'),c,hashlib.sha1).digest())";
        const BAD: &str = "import sys\nr=sys.stdin.buffer.read()\nsys.stdout.buffer.write(r[:8]+b'\\x00'+bytes(20))";
        const SLOW: &str = "import sys,time\nr=sys.stdin.buffer.read()\ntime.sleep(3)\nsys.stdout.buffer.write(r[:8]+b'\\x00'+bytes(20))";
        let open = |script, timeout, cancelled: Arc<AtomicBool>| {
            let mut provider = SupervisedProvider::new(123, 2, timeout, cancelled);
            provider.test_script = Some(script);
            let key = DatabaseKey::new().with_challenge_response_key(
                ChallengeResponseKey::External(ExternalChallengeProvider::new(Arc::new(provider))),
            );
            Database::open(&mut fixture.as_slice(), key)
        };
        assert_eq!(
            open(
                GOOD,
                Duration::from_secs(2),
                Arc::new(AtomicBool::new(false))
            )
            .unwrap()
            .num_entries(),
            1
        );
        let mut slot_one = SupervisedProvider::new(
            123,
            1,
            Duration::from_secs(2),
            Arc::new(AtomicBool::new(false)),
        );
        slot_one.test_script = Some(GOOD_SLOT_1);
        let key = DatabaseKey::new().with_challenge_response_key(ChallengeResponseKey::External(
            ExternalChallengeProvider::new(Arc::new(slot_one)),
        ));
        assert_eq!(
            Database::open(&mut fixture.as_slice(), key)
                .unwrap()
                .num_entries(),
            1
        );
        let mut wrong_slot = SupervisedProvider::new(
            123,
            1,
            Duration::from_secs(2),
            Arc::new(AtomicBool::new(false)),
        );
        wrong_slot.test_script = Some(GOOD);
        let key = DatabaseKey::new().with_challenge_response_key(ChallengeResponseKey::External(
            ExternalChallengeProvider::new(Arc::new(wrong_slot)),
        ));
        assert!(Database::open(&mut fixture.as_slice(), key).is_err());
        assert!(
            open(
                BAD,
                Duration::from_secs(2),
                Arc::new(AtomicBool::new(false))
            )
            .is_err()
        );
        assert!(
            open(
                SLOW,
                Duration::from_millis(50),
                Arc::new(AtomicBool::new(false))
            )
            .is_err()
        );
        assert!(
            open(
                GOOD,
                Duration::from_secs(2),
                Arc::new(AtomicBool::new(true))
            )
            .is_err()
        );
        let flag = Arc::new(AtomicBool::new(false));
        std::thread::scope(|scope| {
            let signal = flag.clone();
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                signal.store(true, Ordering::Release);
            });
            assert!(open(SLOW, Duration::from_secs(2), flag.clone()).is_err());
        });
    }

    #[test]
    fn times_out_and_can_start_a_subsequent_worker() {
        let _test = TEST_SERIAL.lock().unwrap();
        let cancel = AtomicBool::new(false);
        let mut slow = Command::new("/bin/sleep");
        slow.arg("5");
        assert!(supervise(&mut slow, b"", Duration::from_millis(50), &cancel).is_err());
        let mut next = Command::new("/usr/bin/true");
        assert_eq!(
            supervise(&mut next, b"", Duration::from_secs(2), &cancel).unwrap(),
            b""
        );
    }

    #[test]
    fn rejects_oversized_worker_response() {
        let _test = TEST_SERIAL.lock().unwrap();
        let cancel = AtomicBool::new(false);
        let mut command = Command::new("/usr/bin/printf");
        command.arg("%0200d").arg("0");
        assert!(supervise(&mut command, b"", Duration::from_secs(2), &cancel).is_err());
    }

    #[test]
    fn cancels_and_reaps_worker() {
        let _test = TEST_SERIAL.lock().unwrap();
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let signal = cancel.clone();
        let handle = std::thread::spawn(move || {
            let mut command = Command::new("/bin/sleep");
            command.arg("5");
            supervise(&mut command, b"", Duration::from_secs(3), &signal)
        });
        std::thread::sleep(Duration::from_millis(100));
        cancel.store(true, Ordering::Release);
        assert!(handle.join().unwrap().is_err());
        let mut command = Command::new("/usr/bin/true");
        assert!(
            supervise(
                &mut command,
                b"",
                Duration::from_secs(2),
                &AtomicBool::new(false)
            )
            .is_ok()
        );
    }

    #[test]
    fn authorized_device_order_and_explicit_choice() {
        let mut cfg = crate::config::YubiKeyConfig::default();
        let p = (123, 1, 1);
        let b = (456, 1, 2);
        let c = (789, 1, 3);
        let other = (50, 2, 1);
        assert!(select(&cfg, &[p, b], None).is_err());
        assert_eq!(select(&cfg, &[p], None).unwrap(), [p]);
        cfg.serial = Some(123);
        cfg.backup_serials = vec![456, 789];
        for devices in [[b, p, c], [c, b, p], [p, b, c]] {
            assert_eq!(select(&cfg, &devices, None).unwrap(), [p]);
        }
        assert_eq!(select(&cfg, &[other, b], None).unwrap(), [b]);
        assert_eq!(select(&cfg, &[c, other, b], None).unwrap(), [b, c]);
        assert!(select(&cfg, &[other], None).unwrap().is_empty());
        assert!(select(&cfg, &[b, b], None).is_err());
        assert!(select(&cfg, &[p, b], Some(789)).unwrap().is_empty());
        assert!(select(&cfg, &[p, other], Some(50)).unwrap().is_empty());
    }
    #[test]
    fn rejects_invalid_protocol_without_hardware() {
        assert!(hardware_request(&[]).is_err());
        assert!(hardware_request(&[2, 0, 0, 0, 0, 0, 0]).is_err());
        assert!(hardware_request(&[0; MAX_REQUEST + 1]).is_err());
        assert!(decode_response(2, &[0, 0, 0, 0, 0, 0, 0, 1, 0]).is_err());
        assert_eq!(
            decode_response(1, &[0, 0, 0, 0, 0, 0, 0, 1, 0]).unwrap(),
            vec![0]
        );
    }

    #[test]
    fn refuses_overlap_and_recovers_after_crash() {
        let _test = TEST_SERIAL.lock().unwrap();
        let operation = HARDWARE_OPERATION.lock().unwrap();
        let mut command = Command::new("/usr/bin/true");
        assert!(
            supervise(
                &mut command,
                b"",
                Duration::from_secs(2),
                &AtomicBool::new(false)
            )
            .is_err()
        );
        drop(operation);
        let mut crashed = Command::new("/usr/bin/false");
        assert!(
            supervise(
                &mut crashed,
                b"",
                Duration::from_secs(2),
                &AtomicBool::new(false)
            )
            .is_err()
        );
        let mut next = Command::new("/usr/bin/true");
        assert!(
            supervise(
                &mut next,
                b"",
                Duration::from_secs(2),
                &AtomicBool::new(false)
            )
            .is_ok()
        );
    }
}
