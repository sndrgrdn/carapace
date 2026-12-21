use std::collections::VecDeque;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use gary_wm_config::{
    BusLinkEffect, BusLinkEvent, GaryBusDisplay, GaryBusMessage, GaryBusReconnect, encode_hello,
    encode_subscribe_wm, parse_bus_message,
};
use gary_wm_core::effect::Level;
use gary_wm_core::event::Event;

use super::super::{Seam, bounded};

const MAX_LINE_BYTES: usize = 1024 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
const CLIENT_NAME: &str = "gary-wm";

/// Resolves the `garyd` Unix socket path from `GARYD_SOCKET` or `$TMPDIR/garyd.sock`.
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "OS adapter resolves GARYD_SOCKET / TMPDIR once at daemon startup"
)]
pub fn default_garyd_socket_path() -> PathBuf {
    if let Some(custom) = std::env::var_os("GARYD_SOCKET").filter(|v| !v.is_empty()) {
        return PathBuf::from(custom);
    }
    let tmp = std::env::var_os("TMPDIR")
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    tmp.join("garyd.sock")
}

struct SharedControl {
    stop_requested: bool,
    active_stream: Option<UnixStream>,
}

/// Optional non-blocking client connecting `gary-wm` to `garyd.sock` for live theme colors,
/// reserved screen insets, and display topology change notifications.
pub struct GaryBusSource {
    control: Arc<(Mutex<SharedControl>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl GaryBusSource {
    /// Spawns the background `garyd` bus reader/reconnect loop targeting `socket_path`.
    #[must_use]
    pub fn start(socket_path: PathBuf, seam: Seam) -> Self {
        let control = Arc::new((
            Mutex::new(SharedControl {
                stop_requested: false,
                active_stream: None,
            }),
            Condvar::new(),
        ));
        let ctrl_bg = Arc::clone(&control);
        let thread = thread::Builder::new()
            .name("gary-wm.garyd-bus".to_owned())
            .spawn(move || run_bus_loop(&socket_path, &seam, &ctrl_bg))
            .ok();
        Self { control, thread }
    }

    /// Signals the background reader to shut down and waits up to `within` for it to exit.
    pub fn stop(&mut self, within: Duration) -> bool {
        let (lock, cvar) = &*self.control;
        if let Ok(mut guard) = lock.lock() {
            guard.stop_requested = true;
            if let Some(stream) = guard.active_stream.take() {
                drop(stream.shutdown(Shutdown::Both));
            }
            cvar.notify_all();
        }
        let Some(thread) = self.thread.take() else {
            return true;
        };
        bounded("gary-wm.garyd-bus-stop", within, move || {
            drop(thread.join());
        })
    }
}

impl Drop for GaryBusSource {
    fn drop(&mut self) {
        let _ = self.stop(Duration::from_millis(500));
    }
}

fn is_stopping(control: &(Mutex<SharedControl>, Condvar)) -> bool {
    control.0.lock().is_ok_and(|guard| guard.stop_requested)
}

fn wait_backoff(control: &(Mutex<SharedControl>, Condvar), duration: Duration) -> bool {
    let (lock, cvar) = control;
    let Ok(guard) = lock.lock() else {
        return true;
    };
    if guard.stop_requested {
        return true;
    }
    let result = cvar.wait_timeout_while(guard, duration, |st| !st.stop_requested);
    match result {
        Ok((g, _)) => g.stop_requested,
        Err(_) => true,
    }
}

fn read_bounded_line(
    reader: &mut BufReader<UnixStream>,
    buf: &mut Vec<u8>,
) -> Result<Option<String>, ()> {
    buf.clear();
    loop {
        let max_read =
            u64::try_from((MAX_LINE_BYTES + 1).saturating_sub(buf.len())).unwrap_or(u64::MAX);
        match reader.by_ref().take(max_read).read_until(b'\n', buf) {
            Ok(0) => {
                if buf.is_empty() {
                    return Ok(None);
                }
                break;
            }
            Ok(_) => {
                if buf.len() > MAX_LINE_BYTES {
                    buf.clear();
                    return Err(());
                }
                if buf.last() == Some(&b'\n') {
                    break;
                }
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(_) => {
                buf.clear();
                return Err(());
            }
        }
    }
    let line = String::from_utf8_lossy(buf).into_owned();
    buf.clear();
    Ok(Some(line))
}

fn connect_and_handshake(
    socket_path: &Path,
    control: &(Mutex<SharedControl>, Condvar),
) -> Option<(u64, BufReader<UnixStream>, Vec<u8>)> {
    let mut stream = UnixStream::connect(socket_path).ok()?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT)).ok()?;
    stream
        .write_all(encode_hello(CLIENT_NAME).as_bytes())
        .ok()?;
    stream.flush().ok()?;

    let reader_stream = stream.try_clone().ok()?;
    let shutdown_handle = stream.try_clone().ok()?;
    {
        let (lock, _) = control;
        let Ok(mut guard) = lock.lock() else {
            return None;
        };
        if guard.stop_requested {
            drop(stream.shutdown(Shutdown::Both));
            return None;
        }
        guard.active_stream = Some(shutdown_handle);
    }

    let mut reader = BufReader::new(reader_stream);
    let mut line_buf = Vec::with_capacity(512);
    let welcome_line = match read_bounded_line(&mut reader, &mut line_buf) {
        Ok(Some(line)) => line,
        Ok(None) | Err(()) => {
            clear_active_stream(control);
            return None;
        }
    };
    let Ok(GaryBusMessage::Welcome { client }) = parse_bus_message(&welcome_line) else {
        clear_active_stream(control);
        return None;
    };
    if stream.write_all(encode_subscribe_wm().as_bytes()).is_err() || stream.flush().is_err() {
        clear_active_stream(control);
        return None;
    }
    drop(reader.get_ref().set_read_timeout(None));
    Some((client, reader, line_buf))
}

fn clear_active_stream(control: &(Mutex<SharedControl>, Condvar)) {
    let (lock, _) = control;
    if let Ok(mut guard) = lock.lock()
        && let Some(stream) = guard.active_stream.take()
    {
        drop(stream.shutdown(Shutdown::Both));
    }
}

fn run_bus_loop(socket_path: &Path, seam: &Seam, control: &(Mutex<SharedControl>, Condvar)) {
    let mut sm = GaryBusReconnect::new();
    let mut pending: VecDeque<BusLinkEffect> = VecDeque::new();
    pending.push_back(BusLinkEffect::AttemptConnect);

    while !is_stopping(control) {
        let Some(effect) = pending.pop_front() else {
            break;
        };
        match effect {
            BusLinkEffect::AttemptConnect => {
                let Some((client, mut reader, mut line_buf)) =
                    connect_and_handshake(socket_path, control)
                else {
                    pending.extend(sm.step(BusLinkEvent::ConnectFailed));
                    continue;
                };
                pending.extend(sm.step(BusLinkEvent::Connected { client }));
                let mut last_displays: Option<Vec<GaryBusDisplay>> = None;

                while !is_stopping(control) {
                    let line = match read_bounded_line(&mut reader, &mut line_buf) {
                        Ok(Some(line)) => line,
                        Ok(None) | Err(()) => break,
                    };
                    match parse_bus_message(&line) {
                        Ok(GaryBusMessage::Theme { palette, preview }) => {
                            seam.deliver(Event::GaryTheme { palette, preview });
                        }
                        Ok(GaryBusMessage::Insets { insets }) => {
                            seam.deliver(Event::GaryInsets(insets));
                        }
                        Ok(GaryBusMessage::Displays { displays }) => {
                            if let Some(prev) = &last_displays
                                && prev != &displays
                            {
                                seam.deliver(Event::ScreenParametersChanged);
                            }
                            last_displays = Some(displays);
                        }
                        Ok(GaryBusMessage::Error { message }) => {
                            seam.log(Level::Warning, format!("garyd bus: {message}"));
                        }
                        Ok(
                            GaryBusMessage::Welcome { .. }
                            | GaryBusMessage::Pong
                            | GaryBusMessage::Ignored,
                        )
                        | Err(_) => {}
                    }
                }
                clear_active_stream(control);
                if is_stopping(control) {
                    pending.extend(sm.step(BusLinkEvent::Stop));
                } else {
                    pending.extend(sm.step(BusLinkEvent::Disconnected));
                }
            }
            BusLinkEffect::WaitBackoff(delay) => {
                if wait_backoff(control, delay) {
                    pending.extend(sm.step(BusLinkEvent::Stop));
                } else {
                    pending.extend(sm.step(BusLinkEvent::BackoffElapsed));
                }
            }
            BusLinkEffect::NotifyDisconnected => {
                seam.deliver(Event::GaryBusDisconnected);
            }
            BusLinkEffect::Shutdown => break,
        }
    }
    clear_active_stream(control);
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::disallowed_methods)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::platform::{Item, Queue};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_sock(label: &str) -> PathBuf {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "gary-wm-bus-{label}-{}-{seq}.sock",
            std::process::id()
        ))
    }

    fn drain_events(queue: &Arc<Queue>) -> Vec<Event> {
        let mut out = Vec::new();
        while let Some(item) = queue.pop() {
            if let Item::Event(ev) = item {
                out.push(ev);
            }
        }
        out
    }

    fn wait_for_events(queue: &Arc<Queue>, pred: impl Fn(&[Event]) -> bool) -> Vec<Event> {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut seen = Vec::new();
        while std::time::Instant::now() < deadline {
            seen.extend(drain_events(queue));
            if pred(&seen) {
                return seen;
            }
            thread::sleep(Duration::from_millis(10));
        }
        seen
    }

    #[test]
    fn gary_bus_source_streams_theme_insets_displays_reconnects_and_stops() {
        let sock = temp_sock("stream");
        drop(std::fs::remove_file(&sock));
        let listener = UnixListener::bind(&sock).expect("bind mock garyd");

        let server = thread::spawn(move || {
            let (mut s1, _) = listener.accept().expect("accept 1");
            let mut r1 = BufReader::new(s1.try_clone().expect("clone 1"));
            let mut line = String::new();
            let _ = r1.read_line(&mut line).expect("read hello 1");
            s1.write_all(b"{\"type\":\"welcome\",\"client\":1}\n")
                .expect("welcome 1");
            line.clear();
            let _ = r1.read_line(&mut line).expect("read sub 1");
            assert!(line.contains("setSubscriptions"));

            s1.write_all(
                b"{\"type\":\"theme\",\"preview\":true,\"theme\":{\"colors\":{\"background\":{\"r\":0.1,\"g\":0.1,\"b\":0.15,\"a\":1.0},\"accent\":{\"r\":0.4,\"g\":0.7,\"b\":0.9,\"a\":1.0}}}}\n",
            )
            .expect("theme 1");
            s1.write_all(
                b"{\"type\":\"insets\",\"insets\":{\"cg-1\":{\"top\":32,\"bottom\":0,\"left\":0,\"right\":0}}}\n",
            )
            .expect("insets 1");
            s1.write_all(
                b"{\"type\":\"displays\",\"displays\":[{\"id\":\"cg-1\",\"index\":0,\"band\":32.0,\"refresh_rate\":120,\"notch\":null}]}\n",
            )
            .expect("displays 1");
            s1.write_all(
                b"{\"type\":\"displays\",\"displays\":[{\"id\":\"cg-1\",\"index\":0,\"band\":32.0,\"refresh_rate\":120,\"notch\":{\"left\":760.0,\"right\":968.0}}]}\n",
            )
            .expect("displays 2");
            s1.flush().expect("flush 1");
            thread::sleep(Duration::from_millis(80));
            drop(r1);
            drop(s1);

            let (mut s2, _) = listener.accept().expect("accept 2");
            let mut r2 = BufReader::new(s2.try_clone().expect("clone 2"));
            line.clear();
            let _ = r2.read_line(&mut line).expect("read hello 2");
            s2.write_all(b"{\"type\":\"welcome\",\"client\":2}\n")
                .expect("welcome 2");
            line.clear();
            let _ = r2.read_line(&mut line).expect("read sub 2");
            s2.write_all(
                b"{\"type\":\"insets\",\"insets\":{\"cg-1\":{\"top\":40,\"bottom\":0,\"left\":0,\"right\":0}}}\n",
            )
            .expect("insets 2");
            s2.flush().expect("flush 2");
            thread::sleep(Duration::from_millis(120));
        });

        let queue = Queue::new(|| {}, true);
        let mut source = GaryBusSource::start(sock.clone(), Arc::clone(&queue));
        let events = wait_for_events(&queue, |evs| {
            let saw_theme = evs
                .iter()
                .any(|e| matches!(e, Event::GaryTheme { preview: true, .. }));
            let saw_disp = evs
                .iter()
                .any(|e| matches!(e, Event::ScreenParametersChanged));
            let saw_disc = evs.iter().any(|e| matches!(e, Event::GaryBusDisconnected));
            let saw_reconnected_insets = evs
                .iter()
                .any(|e| matches!(e, Event::GaryInsets(i) if i.for_display(1, "").top == 40));
            saw_theme && saw_disp && saw_disc && saw_reconnected_insets
        });
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::GaryTheme { preview: true, .. }))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::GaryInsets(i) if i.for_display(1, "").top == 32))
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::ScreenParametersChanged))
                .count(),
            1
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::GaryBusDisconnected))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::GaryInsets(i) if i.for_display(1, "").top == 40))
        );

        assert!(source.stop(Duration::from_millis(500)));
        server.join().expect("server thread");
        drop(std::fs::remove_file(&sock));
    }
}
