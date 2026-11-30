//! Printer and cash-drawer abstractions.
//!
//! Byte generation lives in [`crate::receipt`]; this module only moves
//! bytes to a printer (or, for tests, into memory). Nothing here talks to
//! real hardware — [`MockPrinter`] is the stand-in used by tests and by
//! `df-edge` when no printer is attached.
//!
//! [`TcpPrinter`] is the one real driver: it opens a fresh TCP
//! connection to a network printer (ESC/POS receipt printer or ZPL
//! label printer — both speak raw bytes over TCP, usually port
//! 9100) and writes the bytes. There is deliberately no USB/serial
//! device-path form: the store's printers are network printers, and
//! a `host:port` target is what the Admin screen stores.

use crate::error::HwError;
use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::Duration;

/// How long a TCP printer connect may block: a dead printer IP must
/// fail the sale's print step fast, never hang the till.
const TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// A receipt printer. Implementations must be shareable across threads so
/// a single printer can be held behind `Arc<dyn Printer>`.
pub trait Printer: Send + Sync {
    /// Send raw ESC/POS bytes to the printer.
    fn print(&self, bytes: &[u8]) -> Result<(), HwError>;
    /// Human-readable printer name, e.g. `"mock"` or a model string.
    fn name(&self) -> &str;
}

/// In-memory printer for tests and offline use. `print` appends a copy of
/// the bytes; nothing is sent anywhere.
pub struct MockPrinter {
    captured: Mutex<Vec<Vec<u8>>>,
}

impl MockPrinter {
    pub fn new() -> Self {
        Self {
            captured: Mutex::new(Vec::new()),
        }
    }

    /// All byte chunks received so far, in order.
    pub fn captured(&self) -> Vec<Vec<u8>> {
        self.captured.lock().expect("mock printer lock").clone()
    }

    /// All captured bytes concatenated and lossily decoded as UTF-8, so
    /// tests can assert on the printable text of a receipt.
    pub fn captured_text(&self) -> String {
        let bytes: Vec<u8> = self.captured.lock().expect("mock printer lock").concat();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Discard everything captured so far.
    pub fn clear(&self) {
        self.captured.lock().expect("mock printer lock").clear();
    }
}

impl Default for MockPrinter {
    fn default() -> Self {
        Self::new()
    }
}

impl Printer for MockPrinter {
    fn print(&self, bytes: &[u8]) -> Result<(), HwError> {
        self.captured
            .lock()
            .expect("mock printer lock")
            .push(bytes.to_vec());
        Ok(())
    }

    fn name(&self) -> &str {
        "mock"
    }
}

/// A network printer reached over TCP: opens a fresh connection per
/// `print` call, writes the bytes, and closes it. One connection
/// per print keeps the driver stateless — a printer that reboots
/// between sales needs no reconnect logic — at the cost of a TCP
/// handshake per receipt (negligible on the store LAN against the
/// cost of the print itself).
///
/// Used for both targets the Admin screen stores: the ESC/POS
/// receipt printer (`receipt_printer_host`/`port`) and the ZPL
/// label printer (`zpl_printer_host`/`port`). The bytes differ
/// (ESC/POS vs ZPL); the transport is the same, and the two
/// printers are never mixed up — each target gets its own
/// `TcpPrinter` instance held by the edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TcpPrinter {
    host: String,
    port: u16,
}

impl TcpPrinter {
    /// `host` is a hostname or IP as stored (no `tcp://` scheme,
    /// no port — callers validate that before constructing).
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
        }
    }

    /// The `host:port` target, for diagnostics and logging.
    pub fn target(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

impl Printer for TcpPrinter {
    fn print(&self, bytes: &[u8]) -> Result<(), HwError> {
        let addr = format!("{}:{}", self.host, self.port)
            .to_socket_addrs()
            .map_err(|err| {
                HwError::Printer(format!("cannot resolve printer {}: {err}", self.target()))
            })?
            .next()
            .ok_or_else(|| HwError::Printer(format!("cannot resolve printer {}", self.target())))?;
        let mut stream = TcpStream::connect_timeout(&addr, TCP_CONNECT_TIMEOUT).map_err(|err| {
            HwError::Printer(format!(
                "cannot connect to printer {}: {err}",
                self.target()
            ))
        })?;
        stream.write_all(bytes).map_err(|err| {
            HwError::Printer(format!("cannot write to printer {}: {err}", self.target()))
        })?;
        stream.flush().map_err(|err| {
            HwError::Printer(format!("cannot flush to printer {}: {err}", self.target()))
        })?;
        Ok(())
    }

    fn name(&self) -> &str {
        "tcp"
    }
}

/// In-memory cash drawer for tests. Counts kicks; no hardware is involved.
pub struct MockDrawer {
    kicks: Mutex<usize>,
}

impl MockDrawer {
    pub fn new() -> Self {
        Self {
            kicks: Mutex::new(0),
        }
    }

    /// Record one drawer kick.
    pub fn kick(&self) {
        *self.kicks.lock().expect("mock drawer lock") += 1;
    }

    /// How many times [`MockDrawer::kick`] has been called.
    pub fn kick_count(&self) -> usize {
        *self.kicks.lock().expect("mock drawer lock")
    }
}

impl Default for MockDrawer {
    fn default() -> Self {
        Self::new()
    }
}

/// ESC/POS cash-drawer kick sequence: `ESC p m t1 t2` with `m = 0`
/// (drawer 1), 25 ms on / 250 ms off pulse.
pub fn drawer_kick_bytes() -> Vec<u8> {
    vec![0x1B, 0x70, 0x00, 0x19, 0xFA]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn mock_printer_captures_bytes_and_text() {
        let printer = MockPrinter::new();
        assert_eq!(printer.name(), "mock");
        printer.print(b"hello ").unwrap();
        printer.print(b"world").unwrap();
        assert_eq!(
            printer.captured(),
            vec![b"hello ".to_vec(), b"world".to_vec()]
        );
        assert_eq!(printer.captured_text(), "hello world");
        printer.clear();
        assert!(printer.captured().is_empty());
        assert_eq!(printer.captured_text(), "");
    }

    #[test]
    fn mock_printer_is_shareable_as_arc_dyn_printer() {
        let printer: Arc<dyn Printer> = Arc::new(MockPrinter::new());
        printer.print(b"shared").unwrap();
        assert_eq!(printer.name(), "mock");
    }

    #[test]
    fn drawer_kick_bytes_are_esc_p_m0() {
        assert_eq!(drawer_kick_bytes(), vec![0x1B, 0x70, 0x00, 0x19, 0xFA]);
    }

    #[test]
    fn mock_drawer_counts_kicks() {
        let drawer = MockDrawer::new();
        assert_eq!(drawer.kick_count(), 0);
        drawer.kick();
        drawer.kick();
        assert_eq!(drawer.kick_count(), 2);
    }

    #[test]
    fn tcp_printer_reports_its_target() {
        let printer = TcpPrinter::new("192.168.1.50", 9100);
        assert_eq!(printer.target(), "192.168.1.50:9100");
        assert_eq!(printer.name(), "tcp");
    }

    #[test]
    fn tcp_printer_delivers_bytes_to_a_listening_socket() {
        use std::io::Read;
        use std::net::TcpListener;
        // A loopback listener stands in for the store's network
        // printer: whatever `print` sends must arrive byte-exact.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut received = Vec::new();
            stream.read_to_end(&mut received).unwrap();
            received
        });
        let printer = TcpPrinter::new("127.0.0.1", port);
        printer.print(b"hello printer").unwrap();
        let received = handle.join().unwrap();
        assert_eq!(received, b"hello printer");
    }

    #[test]
    fn tcp_printer_fails_fast_on_an_unreachable_target() {
        // Nothing listens on this port: connect must fail (not
        // hang), surfaced as a printer error naming the target.
        let printer = TcpPrinter::new("127.0.0.1", 1);
        let err = printer.print(b"hello").unwrap_err();
        assert!(matches!(err, HwError::Printer(_)));
        assert!(err.to_string().contains("127.0.0.1:1"));
    }

    #[test]
    fn tcp_printer_fails_on_an_unresolvable_host() {
        // A single DNS label over 63 characters is rejected by the
        // resolver itself, with no network involved — unlike a
        // plausible-looking name, which some resolvers answer with a
        // wildcard. The failure surfaces as a printer error naming
        // the target.
        let host = format!("{}.invalid", "a".repeat(100));
        let printer = TcpPrinter::new(host.clone(), 9100);
        let err = printer.print(b"hello").unwrap_err();
        assert!(matches!(err, HwError::Printer(_)));
        assert!(err.to_string().contains(&host));
    }
}
