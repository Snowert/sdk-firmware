//! Bounded, non-blocking ESP32 serial capture and background ring-buffer
//! monitor sessions.
//!
//! Uses `serialport` directly (no `espflash monitor` child process) so COM-port
//! handles are guaranteed to close deterministically on Windows via RAII
//! `Drop`, avoiding orphaned handles that block subsequent flashes.
//!
//! Two complementary modes are provided:
//! - **Mode A ([`capture_serial_bounded`])**: one-shot capture with a hard
//!   duration ceiling, early stop on pattern/idle/panic, optional DTR/RTS
//!   reset, and USB-CDC reopen retry.
//! - **Mode B ([`MonitorManager`])**: background reader threads storing ANSI-
//!   stripped lines in a bounded ring buffer with monotonic cursors, an
//!   inactivity TTL watchdog (auto-closing forgotten COM ports), and explicit
//!   port release hooks for flash coordination.

use crate::tools::{
	find_esp_binutil, inspect_project_flash_config, resolve_elf_path, run_compact_command,
};
use serialport::{SerialPort, SerialPortType};
use std::{
	collections::{HashMap, HashSet, VecDeque},
	io::{ErrorKind, Read},
	path::Path,
	sync::{
		Arc, Mutex,
		atomic::{AtomicBool, Ordering},
	},
	thread::{self, JoinHandle},
	time::{Duration, Instant},
};
use tokio::sync::Notify;

/// Default UART console baud rate (distinct from the `921_600` flash rate).
pub const DEFAULT_MONITOR_BAUD: u32 = 115_200;
/// Default duration for one-shot bounded serial captures (milliseconds).
pub const DEFAULT_CAPTURE_MS: u64 = 5_000;
/// Hard ceiling for one-shot bounded serial captures (milliseconds).
pub const MAX_CAPTURE_MS: u64 = 30_000;
/// Hard ceiling for incremental `monitor_read` waits (milliseconds).
pub const MAX_READ_WAIT_MS: u64 = 10_000;
/// Default inactivity timeout for background monitor sessions (seconds).
pub const DEFAULT_MONITOR_TTL_SECS: u64 = 120;
/// Hard ceiling for background monitor inactivity TTL (seconds).
pub const MAX_MONITOR_TTL_SECS: u64 = 300;
/// Default ring-buffer capacity in lines.
pub const DEFAULT_RING_MAX_LINES: usize = 512;
/// Default ring-buffer capacity in bytes.
pub const DEFAULT_RING_MAX_BYTES: usize = 64 * 1024;

/// Grace window after detecting a panic line so the full backtrace arrives.
const PANIC_TAIL_GRACE_MS: u64 = 450;
/// Default retry window for reopening a port after ESP32-S3 USB-CDC reset.
const DEFAULT_REOPEN_RETRY_MS: u64 = 2_500;
/// Per-read poll timeout allowing timely stop-flag and deadline checks.
const SERIAL_POLL_TIMEOUT_MS: u64 = 50;
/// Delay between reopen attempts during USB-CDC re-enumeration.
const REOPEN_POLL_MS: u64 = 100;
/// Cap per line so binary noise or missing newlines cannot exhaust memory.
const MAX_LINE_BYTES: usize = 2_048;
/// Maximum deduplicated backtrace addresses returned per capture/read.
const MAX_BACKTRACE_ADDRS: usize = 32;
/// Known USB VIDs for Espressif native USB-Serial-JTAG and common UART bridges.
const ESP_USB_VIDS: [u16; 4] = [
	0x303A, // Espressif USB-Serial-JTAG / USB-OTG
	0x10C4, // Silicon Labs CP210x
	0x1A86, // WCH CH340/CH341/CH9102
	0x0403, // FTDI FT232/FT2232
];

/// Strips ANSI escape sequences (CSI `\x1b[...`, OSC `\x1b]...`), carriage
/// returns, and NUL bytes so serial logs stay clean and token-efficient.
pub fn strip_ansi(input: &str) -> String {
	let mut out = String::with_capacity(input.len());
	let bytes = input.as_bytes();
	let mut i = 0;
	while i < bytes.len() {
		let b = bytes[i];
		if b == 0x1B {
			if i + 1 < bytes.len() {
				match bytes[i + 1] {
					// CSI sequence: ESC [ <params/intermediates> <final byte
					// 0x40..=0x7E>
					b'[' => {
						i += 2;
						while i < bytes.len() {
							let c = bytes[i];
							i += 1;
							if (0x40..=0x7E).contains(&c) {
								break;
							}
						}
						continue;
					}
					// OSC sequence: ESC ] ... (BEL or ESC \)
					b']' => {
						i += 2;
						while i < bytes.len() {
							if bytes[i] == 0x07 {
								i += 1;
								break;
							}
							if bytes[i] == 0x1B && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
								i += 2;
								break;
							}
							i += 1;
						}
						continue;
					}
					_ => {
						// Single-character escape (e.g. ESC c).
						i += 2;
						continue;
					}
				}
			}
			i += 1;
			continue;
		}
		if b == b'\r' || b == 0 {
			i += 1;
			continue;
		}
		if let Some(ch) = input[i..].chars().next() {
			out.push(ch);
			i += ch.len_utf8();
		} else {
			i += 1;
		}
	}
	out
}

/// Returns `true` if a cleaned serial log line indicates a panic, guru
/// meditation, stack guard violation, or backtrace header.
pub fn is_panic_line(line: &str) -> bool {
	line.contains("PANIC")
		|| line.contains("panicked at ")
		|| line.contains("Guru Meditation Error")
		|| line.contains("Backtrace:")
		|| line.contains("Detected a write to the stack guard")
		|| line.contains("Stack overflow")
}

/// Extracts up to `32` deduplicated 8-hex-digit ESP32 instruction addresses
/// (`0x40......` or `0x42......`) appearing at or after a panic/backtrace line.
pub fn extract_backtrace_addresses(lines: &[String]) -> Vec<String> {
	let mut seen_panic = false;
	let mut seen_addrs = HashSet::new();
	let mut addrs = Vec::new();
	for line in lines {
		if is_panic_line(line) {
			seen_panic = true;
		}
		if !seen_panic {
			continue;
		}
		for token in line.split(|c: char| !(c.is_ascii_hexdigit() || c == 'x' || c == 'X')) {
			let hex = if let Some(rest) = token.strip_prefix("0x") {
				rest
			} else if let Some(rest) = token.strip_prefix("0X") {
				rest
			} else {
				continue;
			};
			if hex.len() != 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
				continue;
			}
			let lower = format!("0x{}", hex.to_ascii_lowercase());
			if !(lower.starts_with("0x40") || lower.starts_with("0x42")) {
				continue;
			}
			if seen_addrs.insert(lower.as_str().to_owned()) {
				addrs.push(lower);
				if addrs.len() >= MAX_BACKTRACE_ADDRS {
					return addrs;
				}
			}
		}
	}
	addrs
}

/// Normalizes a serial port name for map lookup (`COM6` == `com6` on Windows;
/// exact match on Unix paths like `/dev/ttyACM0`).
pub fn normalize_port_key(port: &str) -> String {
	let trimmed = port.trim();
	if cfg!(windows) {
		trimmed.to_ascii_uppercase()
	} else {
		trimmed.to_owned()
	}
}

/// Resolves an explicit serial port or auto-selects a connected ESP32 port.
pub fn resolve_serial_port(explicit: Option<&str>) -> Result<String, String> {
	if let Some(port) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
		return Ok(port.to_owned());
	}
	let ports = serialport::available_ports()
		.map_err(|e| format!("failed to enumerate serial ports: {e}"))?;
	if ports.is_empty() {
		return Err("no serial ports found".to_owned());
	}
	if ports.len() == 1 {
		return Ok(ports[0].port_name.as_str().to_owned());
	}
	let esp_matches: Vec<&str> = ports
		.iter()
		.filter(|info| match &info.port_type {
			SerialPortType::UsbPort(usb) => ESP_USB_VIDS.contains(&usb.vid),
			_ => false,
		})
		.map(|info| info.port_name.as_str())
		.collect();
	if esp_matches.len() == 1 {
		return Ok(esp_matches[0].to_owned());
	}
	let listed: Vec<&str> = ports.iter().map(|p| p.port_name.as_str()).collect();
	Err(format!(
		"multiple serial ports found ({}); pass --port / port explicitly",
		listed.join(", ")
	))
}

/// Resolves panic backtrace hex addresses to function names and `file:line`
/// using the ESP toolchain `addr2line` binary and project ELF.
pub async fn decode_panic_addresses(
	project_root: &Path,
	elf_override: Option<&Path>,
	release: bool,
	addresses: &[String],
) -> Result<Vec<String>, String> {
	if addresses.is_empty() {
		return Ok(Vec::new());
	}
	let cfg = inspect_project_flash_config(project_root);
	let elf = match elf_override {
		Some(path) => path.to_path_buf(),
		None => resolve_elf_path(project_root, &cfg, release)?,
	};
	let Some(a2l_bin) = find_esp_binutil("addr2line", cfg.target.as_deref()) else {
		return Err("no esp-elf-addr2line binary found in ~/.rustup/toolchains/esp".to_owned());
	};
	let a2l_str = a2l_bin.to_string_lossy().into_owned();
	let elf_str = elf.to_string_lossy().into_owned();
	let mut args: Vec<&str> = vec!["-pfiaC", "-e", &elf_str];
	for addr in addresses {
		args.push(addr.as_str());
	}
	let out = run_compact_command(&a2l_str, &args, None).await?;
	let mut lines = Vec::new();
	lines.push(format!("elf: {}", elf.display()));
	for line in out.lines() {
		lines.push(line.to_owned());
	}
	Ok(lines)
}

/// Accumulates arbitrary serial byte chunks into bounded, ANSI-cleaned lines.
struct LineAccumulator {
	buf: Vec<u8>,
}

impl LineAccumulator {
	fn new() -> Self {
		Self { buf: Vec::new() }
	}

	/// Feeds raw bytes and returns any completed lines (also flushing if a
	/// line exceeds [`MAX_LINE_BYTES`]).
	fn push_bytes(&mut self, chunk: &[u8]) -> Vec<String> {
		let mut completed = Vec::new();
		for &b in chunk {
			if b == b'\n' {
				let raw = String::from_utf8_lossy(&self.buf);
				completed.push(strip_ansi(&raw));
				self.buf.clear();
			} else if self.buf.len() < MAX_LINE_BYTES {
				self.buf.push(b);
			} else {
				let raw = String::from_utf8_lossy(&self.buf);
				completed.push(strip_ansi(&raw));
				self.buf.clear();
				self.buf.push(b);
			}
		}
		completed
	}

	/// Flushes any trailing unterminated bytes on capture stop/disconnect.
	fn flush_partial(&mut self) -> Option<String> {
		if self.buf.is_empty() {
			return None;
		}
		let clean = {
			let raw = String::from_utf8_lossy(&self.buf);
			strip_ansi(&raw)
		};
		self.buf.clear();
		if clean.is_empty() { None } else { Some(clean) }
	}
}

/// Opens a serial port with a short read timeout and bounded retry loop.
///
/// After a flash or hard reset on ESP32-S3 native USB-Serial-JTAG, the OS
/// briefly unmounts and re-enumerates the COM port (~300-800 ms). Retrying
/// inside `retry_window` avoids failing immediately while remaining strictly
/// bounded.
fn open_serial_with_retry(
	port: &str,
	baud: u32,
	retry_window: Duration,
) -> Result<Box<dyn SerialPort>, String> {
	let start = Instant::now();
	loop {
		match serialport::new(port, baud)
			.timeout(Duration::from_millis(SERIAL_POLL_TIMEOUT_MS))
			.open()
		{
			Ok(handle) => return Ok(handle),
			Err(err) => {
				if start.elapsed() >= retry_window {
					return Err(format!("failed to open serial port '{port}': {err}"));
				}
				thread::sleep(Duration::from_millis(REOPEN_POLL_MS));
			}
		}
	}
}

/// Pulses ESP32 auto-reset lines (`EN` low then high) without asserting
/// `GPIO0` download mode.
///
/// Standard Espressif auto-program circuits wire `DTR`/`RTS` so that
/// `DTR=false, RTS=true` pulls `EN` (CHIP_PU) low while keeping `GPIO0` high;
/// releasing `RTS=false` lets the chip boot normally from flash. On native
/// USB-Serial-JTAG, the hardware bridge interprets the same sequence to trigger
/// a chip reset.
fn pulse_esp_reset(port: &mut dyn SerialPort) {
	let _ = port.write_data_terminal_ready(false);
	let _ = port.write_request_to_send(true);
	thread::sleep(Duration::from_millis(50));
	let _ = port.write_request_to_send(false);
	let _ = port.clear(serialport::ClearBuffer::Input);
}

/// Options for one-shot bounded serial capture ([`capture_serial_bounded`]).
#[derive(Debug, Clone)]
pub struct SerialCaptureOptions {
	/// Explicit serial port name (`None` auto-selects when unambiguous).
	pub port: Option<String>,
	/// UART baud rate (defaults to [`DEFAULT_MONITOR_BAUD`]).
	pub baud: u32,
	/// Maximum capture duration in milliseconds (clamped to
	/// `100..=MAX_CAPTURE_MS`).
	pub duration_ms: u64,
	/// Optional early-stop silence window in milliseconds after at least one
	/// line has been received.
	pub idle_ms: Option<u64>,
	/// Optional substring trigger that stops capture immediately when matched.
	pub stop_on: Option<String>,
	/// Pulse DTR/RTS to reset the board before reading (clean boot from t=0).
	pub reset_board: bool,
	/// Retry window while opening/reopening the COM port after flash/reset.
	pub reopen_retry_ms: u64,
	/// Maximum lines stored in the report (oldest kept up to cap; excess
	/// counted in `dropped_lines`).
	pub max_lines: usize,
}

impl Default for SerialCaptureOptions {
	fn default() -> Self {
		Self {
			port: None,
			baud: DEFAULT_MONITOR_BAUD,
			duration_ms: DEFAULT_CAPTURE_MS,
			idle_ms: None,
			stop_on: None,
			reset_board: false,
			reopen_retry_ms: DEFAULT_REOPEN_RETRY_MS,
			max_lines: DEFAULT_RING_MAX_LINES,
		}
	}
}

/// Reason a bounded serial capture finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureStopReason {
	/// Matched the caller-provided `stop_on` pattern.
	StopPatternMatched,
	/// No new bytes arrived for `idle_ms` after receiving at least one line.
	IdleTimeout,
	/// Detected a panic/backtrace and captured the grace tail.
	PanicCaptured,
	/// Reached the hard `duration_ms` deadline.
	DurationReached,
	/// The serial port disconnected or errored irrecoverably.
	PortDisconnected,
}

impl CaptureStopReason {
	/// Short machine-readable label for compact CLI/MCP output.
	pub fn as_str(self) -> &'static str {
		match self {
			Self::StopPatternMatched => "stop_pattern_matched",
			Self::IdleTimeout => "idle_timeout",
			Self::PanicCaptured => "panic_captured",
			Self::DurationReached => "duration_reached",
			Self::PortDisconnected => "port_disconnected",
		}
	}
}

/// Result returned by [`capture_serial_bounded`].
#[derive(Debug, Clone)]
pub struct SerialCaptureReport {
	/// Serial port that was read.
	pub port: String,
	/// UART baud rate used.
	pub baud: u32,
	/// Total elapsed capture time in milliseconds.
	pub elapsed_ms: u64,
	/// Why the capture stopped.
	pub stop_reason: CaptureStopReason,
	/// Cleaned captured lines (ANSI stripped).
	pub lines: Vec<String>,
	/// Number of lines omitted because `max_lines` was reached.
	pub dropped_lines: usize,
	/// Whether a panic/backtrace indicator was seen.
	pub panic_detected: bool,
	/// Deduplicated `0x40...`/`0x42...` addresses extracted after a panic.
	pub backtrace_addresses: Vec<String>,
}

/// Performs a guaranteed-terminating serial capture on a blocking worker
/// thread so it never stalls a `current_thread` Tokio runtime.
pub async fn capture_serial_bounded(
	opts: &SerialCaptureOptions,
) -> Result<SerialCaptureReport, String> {
	let owned = SerialCaptureOptions {
		port: opts.port.as_deref().map(str::to_owned),
		baud: opts.baud,
		duration_ms: opts.duration_ms,
		idle_ms: opts.idle_ms,
		stop_on: opts.stop_on.as_deref().map(str::to_owned),
		reset_board: opts.reset_board,
		reopen_retry_ms: opts.reopen_retry_ms,
		max_lines: opts.max_lines,
	};
	tokio::task::spawn_blocking(move || capture_serial_blocking(&owned))
		.await
		.map_err(|e| format!("serial capture task failed: {e}"))?
}

fn capture_serial_blocking(opts: &SerialCaptureOptions) -> Result<SerialCaptureReport, String> {
	let port_name = resolve_serial_port(opts.port.as_deref())?;
	let duration_ms = opts.duration_ms.clamp(100, MAX_CAPTURE_MS);
	let retry_window = Duration::from_millis(opts.reopen_retry_ms.min(MAX_CAPTURE_MS));
	let max_lines = opts.max_lines.max(1);
	let stop_needle = opts
		.stop_on
		.as_deref()
		.map(str::trim)
		.filter(|s| !s.is_empty());

	let mut port = open_serial_with_retry(&port_name, opts.baud, retry_window)?;
	if opts.reset_board {
		pulse_esp_reset(&mut *port);
	}

	let started = Instant::now();
	let hard_deadline = started + Duration::from_millis(duration_ms);
	let mut last_rx: Option<Instant> = None;
	let mut panic_deadline: Option<Instant> = None;
	let mut panic_detected = false;
	let mut lines: Vec<String> = Vec::new();
	let mut dropped_lines: usize = 0;
	let mut acc = LineAccumulator::new();
	let mut raw = [0u8; 1024];
	let stop_reason = 'outer: loop {
		let now = Instant::now();
		if now >= hard_deadline {
			break CaptureStopReason::DurationReached;
		}
		if let Some(pd) = panic_deadline
			&& now >= pd
		{
			break CaptureStopReason::PanicCaptured;
		}
		if let (Some(idle_ms), Some(last)) = (opts.idle_ms, last_rx)
			&& now.duration_since(last) >= Duration::from_millis(idle_ms)
		{
			break CaptureStopReason::IdleTimeout;
		}

		match port.read(&mut raw) {
			Ok(0) => {}
			Ok(n) => {
				last_rx = Some(Instant::now());
				for line in acc.push_bytes(&raw[..n]) {
					if is_panic_line(&line) {
						panic_detected = true;
						if panic_deadline.is_none() {
							panic_deadline =
								Some(Instant::now() + Duration::from_millis(PANIC_TAIL_GRACE_MS));
						}
					}
					let matched = stop_needle.is_some_and(|pat| line.contains(pat));
					if lines.len() < max_lines {
						lines.push(line);
					} else {
						dropped_lines += 1;
					}
					if matched {
						break 'outer CaptureStopReason::StopPatternMatched;
					}
				}
			}
			Err(err) if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {}
			Err(err) if err.kind() == ErrorKind::Interrupted => {}
			Err(_) => {
				// On ESP32-S3 native USB-Serial-JTAG, a reset briefly drops the
				// port. Attempt one bounded reopen before reporting disconnect.
				drop(port);
				let remaining = hard_deadline.saturating_duration_since(Instant::now());
				let reopen_cap = remaining.min(Duration::from_millis(REOPEN_POLL_MS * 10));
				if reopen_cap.is_zero() {
					break CaptureStopReason::DurationReached;
				}
				match open_serial_with_retry(&port_name, opts.baud, reopen_cap) {
					Ok(reopened) => {
						port = reopened;
					}
					Err(_) => {
						break CaptureStopReason::PortDisconnected;
					}
				}
			}
		}
	};

	if let Some(tail) = acc.flush_partial() {
		if is_panic_line(&tail) {
			panic_detected = true;
		}
		if lines.len() < max_lines {
			lines.push(tail);
		} else {
			dropped_lines += 1;
		}
	}

	let backtrace_addresses = if panic_detected {
		extract_backtrace_addresses(&lines)
	} else {
		Vec::new()
	};

	Ok(SerialCaptureReport {
		port: port_name,
		baud: opts.baud,
		elapsed_ms: started.elapsed().as_millis() as u64,
		stop_reason,
		lines,
		dropped_lines,
		panic_detected,
		backtrace_addresses,
	})
}

/// One ANSI-cleaned line recorded by a background monitor session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorLine {
	/// Monotonically increasing sequence number (starts at `1`).
	pub seq: u64,
	/// Milliseconds elapsed since the monitor session started.
	pub elapsed_ms: u64,
	/// Cleaned line content.
	pub text: String,
}

/// Bounded FIFO ring buffer storing recent serial monitor lines.
///
/// Tracks `next_seq` monotonically so callers can pass their previous
/// `next_cursor` back into [`Self::read_since`] and detect exact eviction gaps
/// (`dropped_count`) when lines were overwritten before they polled.
struct RingLogBuffer {
	lines: VecDeque<MonitorLine>,
	total_bytes: usize,
	max_lines: usize,
	max_bytes: usize,
	next_seq: u64,
	panic_detected: bool,
	closed_reason: Option<String>,
}

impl RingLogBuffer {
	fn new(max_lines: usize, max_bytes: usize) -> Self {
		Self {
			lines: VecDeque::new(),
			total_bytes: 0,
			max_lines: max_lines.max(1),
			max_bytes: max_bytes.max(MAX_LINE_BYTES),
			next_seq: 1,
			panic_detected: false,
			closed_reason: None,
		}
	}

	fn push(&mut self, elapsed_ms: u64, text: String) -> u64 {
		if is_panic_line(&text) {
			self.panic_detected = true;
		}
		let seq = self.next_seq;
		self.next_seq += 1;
		let line_bytes = text.len();
		self.total_bytes += line_bytes;
		self.lines.push_back(MonitorLine {
			seq,
			elapsed_ms,
			text,
		});
		while self.lines.len() > self.max_lines
			|| (self.total_bytes > self.max_bytes && self.lines.len() > 1)
		{
			if let Some(evicted) = self.lines.pop_front() {
				self.total_bytes = self.total_bytes.saturating_sub(evicted.text.len());
			}
		}
		seq
	}

	fn read_since(
		&self,
		since_cursor: u64,
		filter: Option<&str>,
	) -> (Vec<MonitorLine>, u64, u64, bool, Option<String>) {
		let requested_first = since_cursor.saturating_add(1);
		let oldest_retained = self.lines.front().map_or(self.next_seq, |l| l.seq);
		// If the caller's next expected line is older than what remains in the
		// ring buffer, compute the exact number of evicted lines missed.
		let dropped = oldest_retained.saturating_sub(requested_first);
		let filter_lower = filter.map(|f| f.to_ascii_lowercase());
		let matched: Vec<MonitorLine> = self
			.lines
			.iter()
			.filter(|l| l.seq > since_cursor)
			.filter(|l| match filter_lower.as_deref() {
				Some(needle) => l.text.to_ascii_lowercase().contains(needle),
				None => true,
			})
			.cloned()
			.collect();
		let next_cursor = self.next_seq.saturating_sub(1);
		(
			matched,
			next_cursor,
			dropped,
			self.panic_detected,
			self.closed_reason.as_deref().map(str::to_owned),
		)
	}
}

/// Shared mutable state between a background monitor thread and MCP callers.
struct MonitorShared {
	buffer: Mutex<RingLogBuffer>,
	last_activity: Mutex<Instant>,
	stop_flag: AtomicBool,
	notify: Notify,
}

/// Handle to one active background monitor session.
struct ActiveMonitor {
	port: String,
	baud: u32,
	ttl_secs: u64,
	shared: Arc<MonitorShared>,
	join: Option<JoinHandle<()>>,
}

impl ActiveMonitor {
	fn request_stop(&self) {
		self.shared.stop_flag.store(true, Ordering::Release);
		self.shared.notify.notify_waiters();
	}

	fn stop_and_join(mut self) {
		self.request_stop();
		if let Some(handle) = self.join.take() {
			let _ = handle.join();
		}
	}

	fn is_closed(&self) -> bool {
		self.shared
			.buffer
			.lock()
			.is_ok_and(|buf| buf.closed_reason.is_some())
	}
}

/// Options for starting a background monitor session.
#[derive(Debug, Clone)]
pub struct MonitorStartOptions {
	/// Explicit serial port name (`None` auto-selects when unambiguous).
	pub port: Option<String>,
	/// UART baud rate (defaults to [`DEFAULT_MONITOR_BAUD`]).
	pub baud: u32,
	/// Inactivity TTL in seconds before the port is auto-closed (clamped to
	/// `10..=MAX_MONITOR_TTL_SECS`).
	pub ttl_secs: u64,
	/// Pulse DTR/RTS to reset the board when attaching.
	pub reset_board: bool,
	/// Maximum lines retained in the ring buffer.
	pub max_lines: usize,
	/// Maximum bytes retained in the ring buffer.
	pub max_bytes: usize,
}

impl Default for MonitorStartOptions {
	fn default() -> Self {
		Self {
			port: None,
			baud: DEFAULT_MONITOR_BAUD,
			ttl_secs: DEFAULT_MONITOR_TTL_SECS,
			reset_board: false,
			max_lines: DEFAULT_RING_MAX_LINES,
			max_bytes: DEFAULT_RING_MAX_BYTES,
		}
	}
}

/// Metadata returned when a background monitor session starts.
#[derive(Debug, Clone)]
pub struct MonitorStartReport {
	/// Serial port being monitored.
	pub port: String,
	/// UART baud rate used.
	pub baud: u32,
	/// Configured inactivity watchdog timeout in seconds.
	pub ttl_secs: u64,
	/// Initial cursor (`0` for a fresh session).
	pub cursor: u64,
	/// Whether an existing session on this port was replaced.
	pub replaced_existing: bool,
}

/// Options for reading lines from a background monitor session.
#[derive(Debug, Clone)]
pub struct MonitorReadOptions {
	/// Optional serial port (`None` selects the single active session).
	pub port: Option<String>,
	/// Return only lines with `seq > since_cursor`.
	pub since_cursor: u64,
	/// Optional wait time in milliseconds (clamped to `0..=MAX_READ_WAIT_MS`)
	/// for new lines or `stop_on`.
	pub wait_ms: u64,
	/// Optional substring that ends a `wait_ms` poll early once matched.
	pub stop_on: Option<String>,
	/// Optional case-insensitive substring filter applied to returned lines.
	pub filter: Option<String>,
}

/// Result returned by [`MonitorManager::read`].
#[derive(Debug, Clone)]
pub struct MonitorReadReport {
	/// Serial port of the session.
	pub port: String,
	/// Matched lines newer than `since_cursor`.
	pub lines: Vec<MonitorLine>,
	/// Pass this value back as `since_cursor` on the next call.
	pub next_cursor: u64,
	/// Exact number of evicted lines missed since `since_cursor`.
	pub dropped_count: u64,
	/// Whether any panic/backtrace indicator has been seen in this session.
	pub panic_detected: bool,
	/// Deduplicated `0x40...`/`0x42...` addresses from returned lines if panic
	/// was detected.
	pub backtrace_addresses: Vec<String>,
	/// Whether the session is still actively reading.
	pub active: bool,
	/// Populated if the session closed (manual stop, TTL expiry, disconnect).
	pub closed_reason: Option<String>,
}

/// Info about a monitor temporarily released so flashing can claim the port.
#[derive(Debug, Clone)]
pub struct ReleasedMonitor {
	/// Released port name.
	pub port: String,
	/// Previous baud rate.
	pub baud: u32,
	/// Previous inactivity TTL in seconds.
	pub ttl_secs: u64,
}

/// Manages background ring-buffer serial monitor sessions safely across
/// concurrent MCP tool calls.
pub struct MonitorManager {
	sessions: Mutex<HashMap<String, ActiveMonitor>>,
}

impl Default for MonitorManager {
	fn default() -> Self {
		Self::new()
	}
}

impl MonitorManager {
	/// Creates an empty [`MonitorManager`].
	pub fn new() -> Self {
		Self {
			sessions: Mutex::new(HashMap::new()),
		}
	}

	/// Starts (or replaces) a background monitor session on the target port.
	pub fn start(&self, opts: &MonitorStartOptions) -> Result<MonitorStartReport, String> {
		let port_name = resolve_serial_port(opts.port.as_deref())?;
		let key = normalize_port_key(&port_name);
		let ttl_secs = opts.ttl_secs.clamp(10, MAX_MONITOR_TTL_SECS);
		let ttl = Duration::from_secs(ttl_secs);

		let previous = {
			let mut map = self
				.sessions
				.lock()
				.map_err(|_| "monitor registry lock poisoned".to_owned())?;
			map.remove(&key)
		};
		let replaced_existing = previous.is_some();
		if let Some(prev) = previous {
			// Ensure the old COM handle is fully released before reopening.
			prev.stop_and_join();
		}

		let mut port = open_serial_with_retry(
			&port_name,
			opts.baud,
			Duration::from_millis(DEFAULT_REOPEN_RETRY_MS),
		)?;
		if opts.reset_board {
			pulse_esp_reset(&mut *port);
		}

		let shared = Arc::new(MonitorShared {
			buffer: Mutex::new(RingLogBuffer::new(opts.max_lines, opts.max_bytes)),
			last_activity: Mutex::new(Instant::now()),
			stop_flag: AtomicBool::new(false),
			notify: Notify::new(),
		});

		let thread_shared = Arc::clone(&shared);
		let thread_port_name = port_name.as_str().to_owned();
		let thread_baud = opts.baud;
		let join = thread::Builder::new()
			.name(format!("sdk-mon-{key}"))
			.spawn(move || {
				run_monitor_thread(port, &thread_port_name, thread_baud, ttl, thread_shared);
			})
			.map_err(|e| format!("failed to spawn serial monitor thread: {e}"))?;

		let mut map = self
			.sessions
			.lock()
			.map_err(|_| "monitor registry lock poisoned".to_owned())?;
		map.insert(
			key,
			ActiveMonitor {
				port: port_name.as_str().to_owned(),
				baud: opts.baud,
				ttl_secs,
				shared,
				join: Some(join),
			},
		);

		Ok(MonitorStartReport {
			port: port_name,
			baud: opts.baud,
			ttl_secs,
			cursor: 0,
			replaced_existing,
		})
	}

	/// Reads lines newer than `opts.since_cursor`, optionally waiting up to
	/// `opts.wait_ms` (capped at [`MAX_READ_WAIT_MS`]) for new data or
	/// `opts.stop_on`.
	pub async fn read(&self, opts: &MonitorReadOptions) -> Result<MonitorReadReport, String> {
		let (port_name, shared) = self.lookup_session(opts.port.as_deref())?;
		// Refresh inactivity watchdog on every poll.
		if let Ok(mut last) = shared.last_activity.lock() {
			*last = Instant::now();
		}

		let wait_ms = opts.wait_ms.min(MAX_READ_WAIT_MS);
		let deadline = Instant::now() + Duration::from_millis(wait_ms);
		let stop_needle = opts
			.stop_on
			.as_deref()
			.map(str::trim)
			.filter(|s| !s.is_empty());

		loop {
			let (lines, next_cursor, dropped_count, panic_detected, closed_reason) = {
				let buf = shared
					.buffer
					.lock()
					.map_err(|_| "monitor buffer lock poisoned".to_owned())?;
				buf.read_since(opts.since_cursor, opts.filter.as_deref())
			};

			let matched_stop =
				stop_needle.is_some_and(|needle| lines.iter().any(|l| l.text.contains(needle)));
			let has_lines = !lines.is_empty();
			let should_return = wait_ms == 0
				|| closed_reason.is_some()
				|| matched_stop
				|| (stop_needle.is_none() && has_lines)
				|| Instant::now() >= deadline;

			if should_return {
				let backtrace_addresses = if panic_detected {
					let texts: Vec<String> =
						lines.iter().map(|l| l.text.as_str().to_owned()).collect();
					extract_backtrace_addresses(&texts)
				} else {
					Vec::new()
				};
				return Ok(MonitorReadReport {
					port: port_name,
					lines,
					next_cursor,
					dropped_count,
					panic_detected,
					backtrace_addresses,
					active: closed_reason.is_none(),
					closed_reason,
				});
			}

			let remaining = deadline.saturating_duration_since(Instant::now());
			let _ = tokio::time::timeout(remaining, shared.notify.notified()).await;
		}
	}

	/// Stops the specified monitor session (or all sessions if `port` is
	/// `None`) and joins its reader thread so the COM port is released.
	pub fn stop(&self, port: Option<&str>) -> Vec<String> {
		let to_stop: Vec<ActiveMonitor> = {
			let Ok(mut map) = self.sessions.lock() else {
				return Vec::new();
			};
			if let Some(raw_port) = port.map(str::trim).filter(|s| !s.is_empty()) {
				let key = normalize_port_key(raw_port);
				map.remove(&key).into_iter().collect()
			} else {
				map.drain().map(|(_, m)| m).collect()
			}
		};
		let mut stopped = Vec::with_capacity(to_stop.len());
		for session in to_stop {
			stopped.push(session.port.as_str().to_owned());
			session.stop_and_join();
		}
		stopped
	}

	/// Releases any active monitor holding `port` (or all active monitors when
	/// `port` is `None`) before flashing or querying board info.
	pub fn release_port_for_flash(&self, port: Option<&str>) -> Vec<ReleasedMonitor> {
		let to_stop: Vec<ActiveMonitor> = {
			let Ok(mut map) = self.sessions.lock() else {
				return Vec::new();
			};
			if let Some(raw_port) = port.map(str::trim).filter(|s| !s.is_empty()) {
				let key = normalize_port_key(raw_port);
				map.remove(&key).into_iter().collect()
			} else {
				map.drain().map(|(_, m)| m).collect()
			}
		};
		let mut released = Vec::new();
		for session in to_stop {
			let was_active = !session.is_closed();
			let info = ReleasedMonitor {
				port: session.port.as_str().to_owned(),
				baud: session.baud,
				ttl_secs: session.ttl_secs,
			};
			session.stop_and_join();
			if was_active {
				released.push(info);
			}
		}
		released
	}

	fn lookup_session(&self, port: Option<&str>) -> Result<(String, Arc<MonitorShared>), String> {
		let map = self
			.sessions
			.lock()
			.map_err(|_| "monitor registry lock poisoned".to_owned())?;
		if let Some(raw_port) = port.map(str::trim).filter(|s| !s.is_empty()) {
			let key = normalize_port_key(raw_port);
			let session = map
				.get(&key)
				.ok_or_else(|| format!("no monitor session active for '{raw_port}'"))?;
			return Ok((
				session.port.as_str().to_owned(),
				Arc::clone(&session.shared),
			));
		}
		if map.is_empty() {
			return Err("no monitor session active; call sdk_monitor_start first".to_owned());
		}
		if map.len() > 1 {
			let names: Vec<&str> = map.values().map(|s| s.port.as_str()).collect();
			return Err(format!(
				"multiple monitor sessions active ({}); specify 'port'",
				names.join(", ")
			));
		}
		let Some(session) = map.values().next() else {
			return Err("no monitor session active; call sdk_monitor_start first".to_owned());
		};
		Ok((
			session.port.as_str().to_owned(),
			Arc::clone(&session.shared),
		))
	}
}

impl Drop for MonitorManager {
	fn drop(&mut self) {
		if let Ok(mut map) = self.sessions.lock() {
			let drained: Vec<ActiveMonitor> = map.drain().map(|(_, m)| m).collect();
			drop(map);
			for session in drained {
				session.stop_and_join();
			}
		}
	}
}

fn run_monitor_thread(
	mut port: Box<dyn SerialPort>,
	port_name: &str,
	baud: u32,
	ttl: Duration,
	shared: Arc<MonitorShared>,
) {
	let started = Instant::now();
	let mut acc = LineAccumulator::new();
	let mut raw = [0u8; 1024];

	let close_reason = loop {
		if shared.stop_flag.load(Ordering::Acquire) {
			break "stopped".to_owned();
		}
		// Inactivity watchdog: automatically drops the COM handle if no caller
		// polled within `ttl`, preventing abandoned sessions from locking COM6.
		if let Ok(last) = shared.last_activity.lock()
			&& last.elapsed() >= ttl
		{
			break format!("ttl_expired ({}s)", ttl.as_secs());
		}

		match port.read(&mut raw) {
			Ok(0) => {}
			Ok(n) => {
				let completed = acc.push_bytes(&raw[..n]);
				if !completed.is_empty() {
					let elapsed_ms = started.elapsed().as_millis() as u64;
					if let Ok(mut buf) = shared.buffer.lock() {
						for line in completed {
							buf.push(elapsed_ms, line);
						}
					}
					shared.notify.notify_waiters();
				}
			}
			Err(err) if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {}
			Err(err) if err.kind() == ErrorKind::Interrupted => {}
			Err(err) => {
				// Attempt a brief bounded reopen in case the board reset.
				drop(port);
				match open_serial_with_retry(
					port_name,
					baud,
					Duration::from_millis(DEFAULT_REOPEN_RETRY_MS),
				) {
					Ok(reopened) => port = reopened,
					Err(_) => break format!("port_disconnected ({err})"),
				}
			}
		}
	};

	if let Some(tail) = acc.flush_partial()
		&& let Ok(mut buf) = shared.buffer.lock()
	{
		buf.push(started.elapsed().as_millis() as u64, tail);
	}
	if let Ok(mut buf) = shared.buffer.lock() {
		buf.closed_reason = Some(close_reason);
	}
	shared.notify.notify_waiters();
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn strips_ansi_csi_osc_cr_and_nul() {
		let input = "\x1b[32m[INFO]\x1b[0m hello\x1b]0;title\x07\x1b[95m!\x1b[0m\r\0";
		assert_eq!(strip_ansi(input), "[INFO] hello!");
	}

	#[test]
	fn line_accumulator_handles_chunked_lines_and_partial_flush() {
		let mut acc = LineAccumulator::new();
		assert!(acc.push_bytes(b"\x1b[34m[INFO] ").is_empty());
		let lines = acc.push_bytes(b"boot\r\nsecond\npart");
		assert_eq!(lines, vec!["[INFO] boot", "second"]);
		assert_eq!(acc.flush_partial().as_deref(), Some("part"));
		assert_eq!(acc.flush_partial(), None);
	}

	#[test]
	fn ring_buffer_tracks_cursors_eviction_and_filter() {
		let mut ring = RingLogBuffer::new(3, 10_000);
		ring.push(10, "INFO boot".to_owned());
		ring.push(20, "WARN wifi slow".to_owned());
		ring.push(30, "INFO ready".to_owned());

		let (lines, cursor, dropped, panic, closed) = ring.read_since(0, None);
		assert_eq!(lines.len(), 3);
		assert_eq!(cursor, 3);
		assert_eq!(dropped, 0);
		assert!(!panic);
		assert!(closed.is_none());

		// Push two more lines: seq 1 and seq 2 are evicted.
		ring.push(40, "INFO request 1".to_owned());
		ring.push(50, "ERROR timeout".to_owned());

		let (missed, next, dropped_after, _, _) = ring.read_since(0, None);
		assert_eq!(dropped_after, 2);
		assert_eq!(next, 5);
		assert_eq!(
			missed.iter().map(|l| l.seq).collect::<Vec<_>>(),
			vec![3, 4, 5]
		);

		let (filtered, _, _, _, _) = ring.read_since(2, Some("error"));
		assert_eq!(filtered.len(), 1);
		assert_eq!(filtered[0].text, "ERROR timeout");
	}

	#[test]
	fn ring_buffer_enforces_byte_cap() {
		let mut ring = RingLogBuffer::new(100, MAX_LINE_BYTES);
		let big = "a".repeat(1_200);
		ring.push(1, big.clone());
		ring.push(2, big);
		assert_eq!(ring.lines.len(), 1);
		assert_eq!(ring.lines[0].seq, 2);
	}

	#[test]
	fn detects_panics_and_extracts_esp32_backtrace_addresses() {
		let lines = vec![
			"[INFO] before panic 0x42001111".to_owned(),
			"====================== PANIC ======================".to_owned(),
			"Detected a write to the stack guard value on ProCpu".to_owned(),
			"Backtrace:".to_owned(),
			"0x4215753d".to_owned(),
			"0x4037ca10".to_owned(),
			"0x4215753d".to_owned(), // duplicate
			"0x3fc91234".to_owned(), // RAM data address, ignored
		];
		assert!(!is_panic_line(&lines[0]));
		assert!(is_panic_line(&lines[1]));
		assert!(is_panic_line(&lines[2]));
		let addrs = extract_backtrace_addresses(&lines);
		assert_eq!(addrs, vec!["0x4215753d", "0x4037ca10"]);
	}

	#[test]
	fn normalizes_port_keys_per_platform() {
		if cfg!(windows) {
			assert_eq!(normalize_port_key(" com6 "), "COM6");
		} else {
			assert_eq!(normalize_port_key(" /dev/ttyACM0 "), "/dev/ttyACM0");
		}
	}

	#[test]
	fn line_accumulator_splits_overlong_lines() {
		let mut acc = LineAccumulator::new();
		let payload = vec![b'x'; MAX_LINE_BYTES + 12];
		let completed = acc.push_bytes(&payload);
		assert_eq!(completed.len(), 1);
		assert_eq!(completed[0].len(), MAX_LINE_BYTES);
		assert_eq!(acc.flush_partial().map(|s| s.len()), Some(12));
	}

	#[test]
	fn ring_buffer_flags_panic_and_extracts_backtrace() {
		let mut ring = RingLogBuffer::new(16, 10_000);
		ring.push(1, "[INFO] booting".to_owned());
		ring.push(2, "Guru Meditation Error: Core 0 panic'ed".to_owned());
		ring.push(3, "Backtrace: 0x4200abcd 0x40371234".to_owned());

		let (lines, cursor, dropped, panic_seen, closed) = ring.read_since(0, None);
		assert_eq!(cursor, 3);
		assert_eq!(dropped, 0);
		assert!(panic_seen);
		assert!(closed.is_none());
		let texts: Vec<String> = lines.iter().map(|l| l.text.as_str().to_owned()).collect();
		assert_eq!(
			extract_backtrace_addresses(&texts),
			vec!["0x4200abcd", "0x40371234"]
		);
	}

	#[test]
	fn monitor_manager_handles_empty_state_cleanly() {
		let mgr = MonitorManager::new();
		assert!(mgr.stop(None).is_empty());
		assert!(mgr.release_port_for_flash(None).is_empty());

		let rt = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
			.expect("build current_thread runtime");
		let res = rt.block_on(mgr.read(&MonitorReadOptions {
			port: None,
			since_cursor: 0,
			wait_ms: 0,
			stop_on: None,
			filter: None,
		}));
		assert!(res.is_err());
	}
}
