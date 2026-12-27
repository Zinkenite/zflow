use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::{
    Foundation::{GlobalFree, HANDLE, HGLOBAL},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
            GetClipboardSequenceNumber, OpenClipboard, SetClipboardData,
        },
        Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE},
    },
    UI::{
        Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
            KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_RETURN,
        },
        WindowsAndMessaging::GetForegroundWindow,
    },
};

pub const ZFLOW_EXTRA_INFO: usize = 0x5A464C57; // "ZFLW"
const CF_UNICODETEXT_ID: u32 = 13;
const MAX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;
const CLIPBOARD_RETRIES: usize = 10;
const CLIPBOARD_RETRY_DELAY: Duration = Duration::from_millis(25);

static SENTINEL_COUNTER: AtomicU64 = AtomicU64::new(1);

fn next_sentinel() -> String {
    let seq = SENTINEL_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut x = seq
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ nanos
        ^ ((std::process::id() as u64) << 32);
    // SplitMix64 finalizer for well-distributed sentinel bits without pulling in `rand`.
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    format!("__ZFLOW_SEL_{x:016x}__")
}

pub fn encode_utf16_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn decode_utf16_nul(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Returns empty string when clipboard still holds the sentinel or no text; preserves indentation otherwise.
pub fn interpret_selection(raw: Option<String>, sentinel: &str) -> String {
    match raw {
        Some(text) if text != sentinel => text,
        _ => String::new(),
    }
}

fn is_memory_backed_format(format: u32) -> bool {
    // Skip GDI/handle/metafile clipboard formats that cannot be safely cloned via GlobalLock.
    !matches!(
        format,
        2    // CF_BITMAP
        | 3  // CF_METAFILEPICT
        | 9  // CF_PALETTE
        | 14 // CF_ENHMETAFILE
        | 0x0080 // CF_OWNERDISPLAY
        | 0x0082 // CF_DSPBITMAP
        | 0x0083 // CF_DSPMETAFILEPICT
        | 0x008E // CF_DSPENHMETAFILE
        | 0x0300..=0x03FF // CF_GDIOBJFIRST..LAST
    )
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open() -> Result<Self, String> {
        for attempt in 0..CLIPBOARD_RETRIES {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(Self);
            }
            if attempt + 1 < CLIPBOARD_RETRIES {
                std::thread::sleep(CLIPBOARD_RETRY_DELAY);
            }
        }
        Err("Could not open the Windows clipboard".into())
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

/// Frees an allocated `HGLOBAL` unless ownership has been transferred to Windows via `SetClipboardData`.
struct HGlobalGuard(Option<HGLOBAL>);

impl HGlobalGuard {
    fn alloc(len: usize) -> Result<Self, String> {
        let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, len) }
            .map_err(|e| format!("Could not allocate clipboard buffer: {e}"))?;
        Ok(Self(Some(hmem)))
    }

    fn handle(&self) -> HGLOBAL {
        self.0.expect("HGlobalGuard already disarmed")
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for HGlobalGuard {
    fn drop(&mut self) {
        if let Some(hmem) = self.0.take() {
            let _ = unsafe { GlobalFree(Some(hmem)) };
        }
    }
}

fn write_clipboard_format(format: u32, bytes: &[u8]) -> Result<(), String> {
    let mut guard = HGlobalGuard::alloc(bytes.len())?;
    let hmem = guard.handle();
    let ptr = unsafe { GlobalLock(hmem) };
    if ptr.is_null() {
        return Err("Could not lock clipboard buffer".into());
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
    }
    let _ = unsafe { GlobalUnlock(hmem) };
    unsafe { SetClipboardData(format, Some(HANDLE(hmem.0))) }
        .map_err(|e| format!("Could not write clipboard data: {e}"))?;
    guard.disarm();
    Ok(())
}

#[derive(Clone, Default)]
struct ClipboardSnapshot {
    entries: Vec<(u32, Vec<u8>)>,
}

impl ClipboardSnapshot {
    fn capture() -> Self {
        let Ok(_guard) = ClipboardGuard::open() else {
            return Self::default();
        };
        let mut entries = Vec::new();
        let mut total_bytes = 0usize;
        let mut format = 0u32;
        loop {
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 {
                break;
            }
            if !is_memory_backed_format(format) {
                continue;
            }
            let Ok(handle) = (unsafe { GetClipboardData(format) }) else {
                continue;
            };
            let hglobal = HGLOBAL(handle.0);
            let size = unsafe { GlobalSize(hglobal) };
            if size == 0 || total_bytes.saturating_add(size) > MAX_SNAPSHOT_BYTES {
                continue;
            }
            let ptr = unsafe { GlobalLock(hglobal) };
            if !ptr.is_null() {
                let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec() };
                let _ = unsafe { GlobalUnlock(hglobal) };
                total_bytes += bytes.len();
                entries.push((format, bytes));
            }
        }
        Self { entries }
    }

    fn restore_if_unchanged(&self, expected_seq: u32) {
        if unsafe { GetClipboardSequenceNumber() } != expected_seq {
            return;
        }
        let Ok(_guard) = ClipboardGuard::open() else {
            return;
        };
        if unsafe { GetClipboardSequenceNumber() } != expected_seq {
            return;
        }
        if unsafe { EmptyClipboard() }.is_err() {
            return;
        }
        for (format, bytes) in &self.entries {
            if bytes.is_empty() {
                continue;
            }
            let _ = write_clipboard_format(*format, bytes);
        }
    }
}

struct SelectionRestoreGuard {
    snapshot: ClipboardSnapshot,
    expected_seq: u32,
    active: bool,
}

impl Drop for SelectionRestoreGuard {
    fn drop(&mut self) {
        if self.active {
            self.snapshot.restore_if_unchanged(self.expected_seq);
        }
    }
}

fn set_clipboard_text(text: &str) -> Result<u32, String> {
    let wide = encode_utf16_nul(text);
    let bytes = unsafe {
        std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2)
    };
    {
        let _guard = ClipboardGuard::open()?;
        unsafe { EmptyClipboard() }.map_err(|e| format!("Could not clear clipboard: {e}"))?;
        write_clipboard_format(CF_UNICODETEXT_ID, bytes)?;
    }
    Ok(unsafe { GetClipboardSequenceNumber() })
}

fn get_clipboard_text() -> Option<String> {
    let _guard = ClipboardGuard::open().ok()?;
    let handle = unsafe { GetClipboardData(CF_UNICODETEXT_ID) }.ok()?;
    let hglobal = HGLOBAL(handle.0);
    let byte_len = unsafe { GlobalSize(hglobal) };
    if byte_len < 2 {
        return None;
    }
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return None;
    }
    let u16_len = byte_len / 2;
    let slice = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), u16_len) };
    let text = decode_utf16_nul(slice);
    let _ = unsafe { GlobalUnlock(hglobal) };
    Some(text)
}

pub fn read_clipboard() -> String {
    get_clipboard_text().unwrap_or_default()
}

fn key_input(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: ZFLOW_EXTRA_INFO,
            },
        },
    }
}

fn send_checked_inputs(target: usize, inputs: &[INPUT]) -> Result<(), String> {
    let current = unsafe { GetForegroundWindow() }.0 as usize;
    if target == 0 || current != target {
        return Err("The focused window changed before ZFlow could paste.".into());
    }
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        return Err("Windows blocked the keyboard input.".into());
    }
    Ok(())
}

pub fn paste_text(text: &str, enter: bool, restore_clipboard: bool) -> Result<(), String> {
    let target = unsafe { GetForegroundWindow() }.0 as usize;
    let snapshot = restore_clipboard.then(ClipboardSnapshot::capture);
    let seq_after_set = set_clipboard_text(text)?;

    let paste_keys = [
        key_input(VK_CONTROL, false),
        key_input(VIRTUAL_KEY(0x56), false), // V
        key_input(VIRTUAL_KEY(0x56), true),
        key_input(VK_CONTROL, true),
    ];
    send_checked_inputs(target, &paste_keys)?;

    if enter {
        std::thread::sleep(Duration::from_millis(80));
        let enter_keys = [key_input(VK_RETURN, false), key_input(VK_RETURN, true)];
        send_checked_inputs(target, &enter_keys)?;
    }

    if let Some(snapshot) = snapshot {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(250));
            snapshot.restore_if_unchanged(seq_after_set);
        });
    }
    Ok(())
}

pub fn read_selection() -> Result<String, String> {
    let target = unsafe { GetForegroundWindow() }.0 as usize;
    let snapshot = ClipboardSnapshot::capture();
    let sentinel = next_sentinel();
    let seq_after_set = set_clipboard_text(&sentinel)?;
    let mut restore = SelectionRestoreGuard {
        snapshot,
        expected_seq: seq_after_set,
        active: true,
    };

    let copy_keys = [
        key_input(VK_CONTROL, false),
        key_input(VIRTUAL_KEY(0x43), false), // C
        key_input(VIRTUAL_KEY(0x43), true),
        key_input(VK_CONTROL, true),
    ];
    if target == 0 || (unsafe { GetForegroundWindow() }.0 as usize) != target {
        return Ok(String::new());
    }
    let _ = unsafe { SendInput(&copy_keys, std::mem::size_of::<INPUT>() as i32) };

    let deadline = Instant::now() + Duration::from_millis(350);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(15));
        if unsafe { GetClipboardSequenceNumber() } != seq_after_set {
            let text = get_clipboard_text();
            let current_seq = unsafe { GetClipboardSequenceNumber() };
            let selected = interpret_selection(text, &sentinel);
            restore.snapshot.restore_if_unchanged(current_seq);
            restore.active = false;
            return Ok(selected);
        }
    }
    Ok(String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_round_trip_preserves_emoji_crlf_and_indentation() {
        let sample = "    fn demo() {\r\n        // Café 👋\r\n    }";
        let encoded = encode_utf16_nul(sample);
        assert_eq!(*encoded.last().unwrap(), 0);
        assert_eq!(decode_utf16_nul(&encoded), sample);
    }

    #[test]
    fn interpret_selection_preserves_whitespace_and_filters_sentinel() {
        let sentinel = "__ZFLOW_SEL_deadbeef__";
        assert_eq!(interpret_selection(None, sentinel), "");
        assert_eq!(interpret_selection(Some(sentinel.to_owned()), sentinel), "");
        assert_eq!(
            interpret_selection(Some("    let x = 1;\n".to_owned()), sentinel),
            "    let x = 1;\n"
        );
    }

    #[test]
    fn generates_unique_sentinels() {
        let a = next_sentinel();
        let b = next_sentinel();
        assert_ne!(a, b);
        assert!(a.starts_with("__ZFLOW_SEL_"));
        assert!(a.ends_with("__"));
    }
}
