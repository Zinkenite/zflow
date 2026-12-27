use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;
use windows::{
    core::w,
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM},
        Graphics::Gdi::{
            CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC,
            GetMonitorInfoW, MonitorFromWindow, ReleaseDC, SelectObject, AC_SRC_ALPHA,
            AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
            HBITMAP, HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{
                GetDpiForWindow, SetThreadDpiAwarenessContext,
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
                GetForegroundWindow, GetMessageW, KillTimer, PostMessageW, PostQuitMessage,
                RegisterClassExW, SetTimer, SetWindowPos, ShowWindow, TranslateMessage,
                UpdateLayeredWindow, HWND_TOPMOST, MSG, SWP_NOACTIVATE, SWP_NOSIZE, SW_HIDE,
                SW_SHOWNOACTIVATE, ULW_ALPHA, WM_APP, WM_CLOSE, WM_DESTROY, WM_TIMER,
                WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
};

const CANVAS_WIDTH: f32 = 168.0;
const CANVAS_HEIGHT: f32 = 68.0;
const PILL_HEIGHT: f32 = 34.0;
const PILL_WIDTH_REC: f32 = 108.0;
const PILL_WIDTH_LOCKED: f32 = 132.0;
const PILL_WIDTH_BUSY: f32 = 90.0;
const PILL_REST_CY: f32 = 28.0;

const WM_OVERLAY_PHASE: u32 = WM_APP + 1;
const TIMER_ID: usize = 1;
const TIMER_INTERVAL_MS: u32 = 16;
const ENTER_DURATION_SECS: f32 = 0.22;
const EXIT_DURATION_SECS: f32 = 0.18;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OverlayPhase {
    Idle,
    Rec,
    Locked,
    Busy,
}

impl OverlayPhase {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "idle" => Some(Self::Idle),
            "rec" => Some(Self::Rec),
            "locked" => Some(Self::Locked),
            "busy" => Some(Self::Busy),
            _ => None,
        }
    }
}

fn target_width(phase: OverlayPhase) -> f32 {
    match phase {
        OverlayPhase::Locked => PILL_WIDTH_LOCKED,
        OverlayPhase::Busy => PILL_WIDTH_BUSY,
        OverlayPhase::Idle | OverlayPhase::Rec => PILL_WIDTH_REC,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AnimDir {
    Hidden,
    Entering,
    Exiting,
}

#[derive(Clone, Copy, Debug)]
pub struct PillFrame {
    pub pill_width: f32,
    pub scale: f32,
    pub offset_y: f32,
    pub alpha: f32,
    pub lock_amount: f32,
    pub lock_flash: f32,
    pub busy_amount: f32,
    pub bars: [f32; 9],
    pub elapsed_secs: f32,
}

struct OverlayState {
    phase: OverlayPhase,
    visible_phase: OverlayPhase,
    is_shown: bool,
    anim_dir: AnimDir,
    anim_t: f32,
    anim_from: (f32, f32, f32),
    cur_scale: f32,
    cur_offset_y: f32,
    cur_alpha: f32,
    pill_width: f32,
    lock_amount: f32,
    lock_flash: f32,
    busy_amount: f32,
    bars: [f32; 9],
    level_history: [f32; 5],
    elapsed_secs: f32,
    last_frame: Option<Instant>,
    hwnd: isize,
    scale: f32,
    width: i32,
    height: i32,
}

impl Default for OverlayState {
    fn default() -> Self {
        Self {
            phase: OverlayPhase::Idle,
            visible_phase: OverlayPhase::Idle,
            is_shown: false,
            anim_dir: AnimDir::Hidden,
            anim_t: 0.0,
            anim_from: (0.78, 12.0, 0.0),
            cur_scale: 0.78,
            cur_offset_y: 12.0,
            cur_alpha: 0.0,
            pill_width: PILL_WIDTH_REC,
            lock_amount: 0.0,
            lock_flash: 0.0,
            busy_amount: 0.0,
            bars: [0.0; 9],
            level_history: [0.0; 5],
            elapsed_secs: 0.0,
            last_frame: None,
            hwnd: 0,
            scale: 1.0,
            width: CANVAS_WIDTH as i32,
            height: CANVAS_HEIGHT as i32,
        }
    }
}

impl OverlayState {
    fn frame(&self) -> PillFrame {
        PillFrame {
            pill_width: self.pill_width,
            scale: self.cur_scale,
            offset_y: self.cur_offset_y,
            alpha: self.cur_alpha,
            lock_amount: self.lock_amount,
            lock_flash: self.lock_flash,
            busy_amount: self.busy_amount,
            bars: self.bars,
            elapsed_secs: self.elapsed_secs,
        }
    }

    fn apply_phase(&mut self) -> bool {
        let target = self.phase;
        if target == OverlayPhase::Idle {
            if self.is_shown && self.anim_dir != AnimDir::Exiting {
                self.anim_from = (self.cur_scale, self.cur_offset_y, self.cur_alpha);
                self.anim_t = 0.0;
                self.anim_dir = AnimDir::Exiting;
                self.last_frame = Some(Instant::now());
            }
            return false;
        }

        let prev_visible = self.visible_phase;
        self.visible_phase = target;

        if !self.is_shown {
            self.pill_width = target_width(target);
            self.lock_amount = if target == OverlayPhase::Locked {
                1.0
            } else {
                0.0
            };
            self.lock_flash = if target == OverlayPhase::Locked {
                1.0
            } else {
                0.0
            };
            self.busy_amount = if target == OverlayPhase::Busy {
                1.0
            } else {
                0.0
            };
            self.bars = [0.0; 9];
            self.level_history = [0.0; 5];
            self.cur_scale = 0.78;
            self.cur_offset_y = 12.0;
            self.cur_alpha = 0.0;
            self.anim_from = (0.78, 12.0, 0.0);
            self.anim_t = 0.0;
            self.anim_dir = AnimDir::Entering;
            self.elapsed_secs = 0.0;
            self.last_frame = Some(Instant::now());
            self.is_shown = true;
            return true;
        }

        if prev_visible != OverlayPhase::Locked && target == OverlayPhase::Locked {
            self.lock_flash = 1.0;
        }
        if self.anim_dir == AnimDir::Exiting {
            self.anim_from = (self.cur_scale, self.cur_offset_y, self.cur_alpha);
            self.anim_t = 0.0;
            self.anim_dir = AnimDir::Entering;
            self.last_frame = Some(Instant::now());
        }
        false
    }

    fn step(&mut self, dt: f32) -> bool {
        let dt = dt.clamp(0.0, 0.05);
        self.elapsed_secs += dt;

        let mut should_hide = false;
        match self.anim_dir {
            AnimDir::Entering => {
                self.anim_t = (self.anim_t + dt / ENTER_DURATION_SECS).min(1.0);
                let t = self.anim_t;
                let (from_s, from_y, from_a) = self.anim_from;
                self.cur_scale = from_s + (1.0 - from_s) * ease_out_back(t);
                self.cur_offset_y = from_y * (1.0 - ease_out_cubic(t));
                self.cur_alpha =
                    from_a + (1.0 - from_a) * ease_out_cubic((t / 0.65).clamp(0.0, 1.0));
                if t >= 1.0 {
                    self.cur_scale = 1.0;
                    self.cur_offset_y = 0.0;
                    self.cur_alpha = 1.0;
                }
            }
            AnimDir::Exiting => {
                self.anim_t = (self.anim_t + dt / EXIT_DURATION_SECS).min(1.0);
                let t = self.anim_t;
                let (from_s, from_y, from_a) = self.anim_from;
                self.cur_scale = from_s + (0.82 - from_s) * ease_in_out_cubic(t);
                self.cur_offset_y = from_y + (10.0 - from_y) * ease_in_cubic(t);
                self.cur_alpha = from_a * (1.0 - ease_in_quad(t));
                if t >= 1.0 {
                    self.cur_alpha = 0.0;
                    self.anim_dir = AnimDir::Hidden;
                    self.is_shown = false;
                    self.last_frame = None;
                    should_hide = true;
                }
            }
            AnimDir::Hidden => {
                return true;
            }
        }

        let k = 1.0 - (-14.0 * dt).exp();
        let tw = target_width(self.visible_phase);
        self.pill_width += (tw - self.pill_width) * k;
        let lock_target = if self.visible_phase == OverlayPhase::Locked {
            1.0
        } else {
            0.0
        };
        self.lock_amount += (lock_target - self.lock_amount) * k;
        let busy_target = if self.visible_phase == OverlayPhase::Busy {
            1.0
        } else {
            0.0
        };
        self.busy_amount += (busy_target - self.busy_amount) * k;
        self.lock_flash = (self.lock_flash - dt * 2.8).max(0.0);

        let listening = matches!(self.visible_phase, OverlayPhase::Rec | OverlayPhase::Locked);
        for (i, bar) in self.bars.iter_mut().enumerate() {
            let target = if listening {
                let dist = (i as isize - 4).unsigned_abs();
                let sample = self.level_history[dist];
                let boosted = (sample.powf(0.72) * 1.28).clamp(0.0, 1.0);
                let taper = 1.0 - (dist as f32 / 4.0) * 0.28;
                let idle_floor = 0.03;
                (idle_floor + boosted * taper * 0.97).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let rate = if target > *bar { 65.0 } else { 26.0 };
            *bar += (target - *bar) * (1.0 - (-rate * dt).exp());
        }

        should_hide
    }
}

pub struct OverlayHandle {
    state: Arc<Mutex<OverlayState>>,
    thread: Option<JoinHandle<()>>,
}

impl OverlayHandle {
    pub fn start() -> Result<Self, String> {
        let state = Arc::new(Mutex::new(OverlayState::default()));
        let thread_state = Arc::clone(&state);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let thread = std::thread::Builder::new()
            .name("zflow-overlay".into())
            .spawn(move || run_overlay_thread(thread_state, ready_tx))
            .map_err(|e| format!("Could not spawn overlay thread: {e}"))?;
        ready_rx
            .recv()
            .map_err(|_| "Overlay thread exited during startup".to_owned())??;
        Ok(Self {
            state,
            thread: Some(thread),
        })
    }

    pub fn set_phase(&self, phase: OverlayPhase) {
        let hwnd = if let Ok(mut st) = self.state.lock() {
            if st.phase == phase {
                return;
            }
            st.phase = phase;
            if !matches!(phase, OverlayPhase::Rec | OverlayPhase::Locked) {
                st.level_history = [0.0; 5];
            }
            st.hwnd
        } else {
            return;
        };
        if hwnd != 0 {
            let _ = unsafe {
                PostMessageW(
                    Some(HWND(hwnd as *mut core::ffi::c_void)),
                    WM_OVERLAY_PHASE,
                    WPARAM(0),
                    LPARAM(0),
                )
            };
        }
    }

    pub fn push_level(&self, level: u8) {
        if let Ok(mut st) = self.state.lock() {
            let norm = (f32::from(level) / 255.0).clamp(0.0, 1.0);
            st.level_history.rotate_right(1);
            st.level_history[0] = norm;
        }
    }
}

impl Drop for OverlayHandle {
    fn drop(&mut self) {
        let hwnd = self.state.lock().map(|st| st.hwnd).unwrap_or(0);
        if hwnd != 0 {
            let _ = unsafe {
                PostMessageW(
                    Some(HWND(hwnd as *mut core::ffi::c_void)),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                )
            };
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Persistent off-screen GDI DIBSection reused across frames on the overlay thread
/// (only recreated when monitor DPI/dimensions change).
struct LayerSurface {
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl LayerSurface {
    fn create(screen_dc: HDC, width: i32, height: i32) -> Option<Self> {
        unsafe {
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(bitmap) =
                CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(mem_dc);
                return None;
            };
            if bits.is_null() {
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                let _ = DeleteDC(mem_dc);
                return None;
            }
            let old_bitmap = SelectObject(mem_dc, HGDIOBJ(bitmap.0));
            Some(Self {
                mem_dc,
                bitmap,
                old_bitmap,
                bits: bits.cast::<u8>(),
                width,
                height,
            })
        }
    }

    fn pixels_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.width * self.height * 4) as usize) }
    }
}

impl Drop for LayerSurface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem_dc, self.old_bitmap);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.mem_dc);
        }
    }
}

// Per-window state and persistent DIB surface stored inside thread-locals on the overlay Win32 thread.
thread_local! {
    static THREAD_STATE: std::cell::RefCell<Option<Arc<Mutex<OverlayState>>>> = const { std::cell::RefCell::new(None) };
    static THREAD_SURFACE: std::cell::RefCell<Option<LayerSurface>> = const { std::cell::RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut OverlayState) -> R) -> Option<R> {
    THREAD_STATE.with(|cell| {
        let borrow = cell.borrow();
        let arc = borrow.as_ref()?;
        let mut guard = arc.lock().ok()?;
        Some(f(&mut guard))
    })
}

fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0) - 1.0;
    let c1 = 1.45;
    let c3 = c1 + 1.0;
    1.0 + c3 * t.powi(3) + c1 * t.powi(2)
}

fn ease_in_cubic(t: f32) -> f32 {
    t.clamp(0.0, 1.0).powi(3)
}

fn ease_in_quad(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t
}

fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t.powi(3)
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

#[inline]
fn capsule_sdf(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, radius: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt() - radius
}

#[inline]
fn rounded_box_sdf(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

#[inline]
fn smoothstep_alpha(dist: f32) -> f32 {
    (0.5 - dist).clamp(0.0, 1.0)
}

/// Blends a straight-alpha RGB color over a premultiplied BGRA pixel in-place.
#[inline]
fn blend_pixel_bgra(dst: &mut [u8], r: f32, g: f32, b: f32, a: f32) {
    if a <= 0.0 {
        return;
    }
    let inv = 1.0 - a;
    let db = f32::from(dst[0]) / 255.0;
    let dg = f32::from(dst[1]) / 255.0;
    let dr = f32::from(dst[2]) / 255.0;
    let da = f32::from(dst[3]) / 255.0;

    let out_a = (a + da * inv).clamp(0.0, 1.0);
    let out_b = (b * a + db * inv).clamp(0.0, out_a);
    let out_g = (g * a + dg * inv).clamp(0.0, out_a);
    let out_r = (r * a + dr * inv).clamp(0.0, out_a);

    dst[0] = (out_b * 255.0).round() as u8;
    dst[1] = (out_g * 255.0).round() as u8;
    dst[2] = (out_r * 255.0).round() as u8;
    dst[3] = (out_a * 255.0).round() as u8;
}

#[derive(Clone, Copy)]
struct BarGeom {
    cx: f32,
    half_len: f32,
    alpha_mul: f32,
    r: f32,
    g: f32,
    b: f32,
}

#[derive(Clone, Copy)]
struct DotGeom {
    cx: f32,
    cy: f32,
    radius: f32,
    alpha_mul: f32,
}

/// Renders the floating dictation pill directly into premultiplied BGRA bytes (`width * height * 4`),
/// with all per-bar and per-dot geometry hoisted out of the pixel loops.
pub fn render_pill_bgra_into(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    dpi_scale: f32,
    frame: &PillFrame,
) {
    pixels.fill(0);
    if width == 0 || height == 0 || frame.alpha <= 0.001 {
        return;
    }

    let dpi = dpi_scale.max(0.5);
    let s_anim = frame.scale.max(0.1);
    let px_scale = dpi * s_anim;
    let half_w = frame.pill_width * 0.5;
    let half_h = PILL_HEIGHT * 0.5;
    let pill_r = half_h - 0.5;
    let ax = (half_w - pill_r - 0.5).max(0.0);
    let center_x = CANVAS_WIDTH * 0.5;
    let center_y = PILL_REST_CY + frame.offset_y;

    let bg = (0x26 as f32 / 255.0, 0x28 as f32 / 255.0, 0x34 as f32 / 255.0);
    let border_base = (0x4a as f32 / 255.0, 0x4d as f32 / 255.0, 0x66 as f32 / 255.0);
    let purple = (0xbd as f32 / 255.0, 0x93 as f32 / 255.0, 0xf9 as f32 / 255.0);
    let pink = (0xff as f32 / 255.0, 0x79 as f32 / 255.0, 0xc6 as f32 / 255.0);

    let lock_tint = (frame.lock_amount * 0.55 + frame.lock_flash * 0.45).clamp(0.0, 1.0);
    let border_r = border_base.0 + (purple.0 - border_base.0) * lock_tint;
    let border_g = border_base.1 + (purple.1 - border_base.1) * lock_tint;
    let border_b = border_base.2 + (purple.2 - border_base.2) * lock_tint;

    let rec_alpha = (1.0 - frame.busy_amount).clamp(0.0, 1.0) * frame.alpha;
    let busy_alpha = frame.busy_amount.clamp(0.0, 1.0) * frame.alpha;
    let lock_alpha = frame.lock_amount.clamp(0.0, 1.0) * rec_alpha;
    let lock_scale = 0.85 + 0.15 * frame.lock_amount.clamp(0.0, 1.0);
    let lock_cx = -half_w + 22.0;
    let bars_shift_x = 11.0 * frame.lock_amount.clamp(0.0, 1.0);
    let busy_t = frame.elapsed_secs * 5.2;

    // Precompute bar geometry & colors once per frame instead of per pixel.
    let mut bar_geoms = [BarGeom {
        cx: 0.0,
        half_len: 0.0,
        alpha_mul: 0.0,
        r: purple.0,
        g: purple.1,
        b: purple.2,
    }; 9];
    if rec_alpha > 0.01 {
        for (i, (&lvl, out)) in frame.bars.iter().zip(bar_geoms.iter_mut()).enumerate() {
            let dist_center = ((i as f32) - 4.0).abs() / 4.0;
            let clamped = lvl.clamp(0.0, 1.0);
            let pink_t = ((clamped - 0.22) / 0.78).clamp(0.0, 1.0).powf(1.15);
            *out = BarGeom {
                cx: bars_shift_x + ((i as f32) - 4.0) * 7.5,
                half_len: 1.4 + clamped * (8.4 - 1.8 * dist_center),
                alpha_mul: (0.62 + 0.38 * clamped) * rec_alpha,
                r: purple.0 + (pink.0 - purple.0) * pink_t,
                g: purple.1 + (pink.1 - purple.1) * pink_t,
                b: purple.2 + (pink.2 - purple.2) * pink_t,
            };
        }
    }

    // Precompute busy dot positions once per frame instead of per pixel.
    let mut dot_geoms = [DotGeom {
        cx: 0.0,
        cy: 0.0,
        radius: 0.0,
        alpha_mul: 0.0,
    }; 3];
    if busy_alpha > 0.01 {
        for (i, out) in dot_geoms.iter_mut().enumerate() {
            let phase_shift = busy_t - (i as f32) * 1.05;
            let wave = 0.5 + 0.5 * phase_shift.sin();
            *out = DotGeom {
                cx: ((i as f32) - 1.0) * 14.0,
                cy: -2.2 * wave,
                radius: 2.6 + 1.1 * wave,
                alpha_mul: (0.45 + 0.55 * wave) * busy_alpha,
            };
        }
    }

    let bound_x = half_w + 16.0;
    let bound_y = half_h + 18.0;

    let x_min = ((center_x - bound_x * s_anim) * dpi).floor().max(0.0) as u32;
    let x_max = ((center_x + bound_x * s_anim) * dpi)
        .ceil()
        .clamp(0.0, width as f32) as u32;
    let y_min = ((center_y - bound_y * s_anim) * dpi).floor().max(0.0) as u32;
    let y_max = ((center_y + bound_y * s_anim) * dpi)
        .ceil()
        .clamp(0.0, height as f32) as u32;

    let rim_band = 1.2 * px_scale;
    let inv_rim_band = 1.0 / rim_band;

    for y in y_min..y_max {
        let py = (y as f32 + 0.5) / dpi;
        let uy = (py - center_y) / s_anim;
        let row_base = (y * width) as usize;

        for x in x_min..x_max {
            let px = (x as f32 + 0.5) / dpi;
            let ux = (px - center_x) / s_anim;
            let idx = (row_base + x as usize) * 4;
            let dst = &mut pixels[idx..idx + 4];

            // Grounded soft ambient drop shadow.
            let d_shadow = capsule_sdf(ux, uy - 3.0, -ax, 0.0, ax, 0.0, pill_r);
            if d_shadow < 14.0 {
                let sd = d_shadow.max(0.0);
                let norm = sd * (1.0 / 5.2);
                let shadow_a = 0.36 * (-(norm * norm)).exp() * frame.alpha;
                if shadow_a > 0.002 {
                    blend_pixel_bgra(dst, 0.0, 0.0, 0.0, shadow_a);
                }
            }

            let d_pill = capsule_sdf(ux, uy, -ax, 0.0, ax, 0.0, pill_r) * px_scale;
            let pill_mask = smoothstep_alpha(d_pill);
            if pill_mask <= 0.0 {
                continue;
            }
            let outer_a = pill_mask * frame.alpha;
            blend_pixel_bgra(dst, bg.0, bg.1, bg.2, outer_a * 0.97);

            // Subtle 1px top inner edge rim for elevation depth.
            let inner_dist = d_pill + px_scale;
            if uy < 0.0 && inner_dist < 0.0 && inner_dist > -rim_band {
                let top_fade = (-uy / half_h).clamp(0.0, 1.0);
                let band_fade = 1.0 - (-inner_dist * inv_rim_band).clamp(0.0, 1.0);
                blend_pixel_bgra(dst, 1.0, 1.0, 1.0, outer_a * 0.07 * top_fade * band_fade);
            }

            let border_a = outer_a * (1.0 - smoothstep_alpha(inner_dist));
            if border_a > 0.0 {
                blend_pixel_bgra(dst, border_r, border_g, border_b, border_a * 0.95);
            }

            // Padlock icon (solid Dracula purple).
            if lock_alpha > 0.01 {
                let lx = (ux - lock_cx) / lock_scale;
                let ly = uy / lock_scale;
                if lx.abs() <= 6.0 && ly.abs() <= 7.0 {
                    let d_body = rounded_box_sdf(lx, ly - 2.2, 4.2, 3.2, 1.3);
                    let d_shackle = if ly <= -2.5 {
                        ((lx * lx + (ly + 2.5) * (ly + 2.5)).sqrt() - 2.5).abs() - 0.78
                    } else {
                        capsule_sdf(lx.abs(), ly, 2.5, -2.5, 2.5, -0.4, 0.78)
                    };
                    let d_lock = d_body.min(d_shackle) * lock_scale * px_scale;
                    let icon_a = smoothstep_alpha(d_lock) * lock_alpha * pill_mask;
                    if icon_a > 0.0 {
                        blend_pixel_bgra(dst, purple.0, purple.1, purple.2, icon_a);
                    }
                }
            }

            // Recording waveform bars (Dracula purple -> pink gradient by intensity).
            if rec_alpha > 0.01 {
                for bar in &bar_geoms {
                    if (ux - bar.cx).abs() > 3.0 {
                        continue;
                    }
                    let d_bar =
                        capsule_sdf(ux, uy, bar.cx, -bar.half_len, bar.cx, bar.half_len, 1.65)
                            * px_scale;
                    let bar_a = smoothstep_alpha(d_bar) * bar.alpha_mul * pill_mask;
                    if bar_a > 0.0 {
                        blend_pixel_bgra(dst, bar.r, bar.g, bar.b, bar_a);
                    }
                }
            }

            // Processing dots (solid Dracula purple, no gradient).
            if busy_alpha > 0.01 {
                for dot in &dot_geoms {
                    if (ux - dot.cx).abs() > 5.0 {
                        continue;
                    }
                    let dx = ux - dot.cx;
                    let dy = uy - dot.cy;
                    let d_dot = ((dx * dx + dy * dy).sqrt() - dot.radius) * px_scale;
                    let dot_a = smoothstep_alpha(d_dot) * dot.alpha_mul * pill_mask;
                    if dot_a > 0.0 {
                        blend_pixel_bgra(dst, purple.0, purple.1, purple.2, dot_a);
                    }
                }
            }
        }
    }
}

/// Renders the floating dictation pill into premultiplied RGBA bytes (`width * height * 4`).
#[cfg(test)]
pub fn render_pill_rgba(width: u32, height: u32, dpi_scale: f32, frame: &PillFrame) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    render_pill_bgra_into(&mut pixels, width, height, dpi_scale, frame);
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    pixels
}

fn present_frame(hwnd: HWND, state: &OverlayState) {
    let w = state.width.max(1);
    let h = state.height.max(1);
    let frame = state.frame();

    unsafe {
        let screen_dc = GetDC(None);
        THREAD_SURFACE.with(|cell| {
            let mut slot = cell.borrow_mut();
            let needs_recreate = match slot.as_ref() {
                Some(s) => s.width != w || s.height != h,
                None => true,
            };
            if needs_recreate {
                *slot = LayerSurface::create(screen_dc, w, h);
            }
            if let Some(surface) = slot.as_mut() {
                let dst = surface.pixels_mut();
                render_pill_bgra_into(dst, w as u32, h as u32, state.scale, &frame);

                let size = SIZE { cx: w, cy: h };
                let src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let _ = UpdateLayeredWindow(
                    hwnd,
                    Some(screen_dc),
                    None,
                    Some(&size),
                    Some(surface.mem_dc),
                    Some(&src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
            }
        });
        ReleaseDC(None, screen_dc);
    }
}

fn place_on_foreground_monitor(hwnd: HWND, state: &mut OverlayState) {
    unsafe {
        let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if GetMonitorInfoW(monitor, &mut info).as_bool() {
            info.rcWork
        } else {
            windows::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        };
        // Move hidden window onto target monitor first so GetDpiForWindow reports its DPI.
        let probe_x = work.left + (work.right - work.left) / 2;
        let probe_y = work.bottom - (CANVAS_HEIGHT as i32);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            probe_x,
            probe_y,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOSIZE,
        );
        let dpi = GetDpiForWindow(hwnd);
        let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
        let width = (CANVAS_WIDTH * scale).round() as i32;
        let height = (CANVAS_HEIGHT * scale).round() as i32;
        let x = work.left + ((work.right - work.left) - width) / 2;
        // Bottom margin of 1px leaves the pill resting 24px above the taskbar work area.
        let y = work.bottom - height - scale.round() as i32;

        state.scale = scale;
        state.width = width;
        state.height = height;

        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, width, height, SWP_NOACTIVATE);
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_OVERLAY_PHASE => {
            with_state(|st| {
                let needs_initial_show = st.apply_phase();
                if needs_initial_show {
                    place_on_foreground_monitor(hwnd, st);
                    present_frame(hwnd, st);
                    SetTimer(Some(hwnd), TIMER_ID, TIMER_INTERVAL_MS, None);
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
            });
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_ID => {
            with_state(|st| {
                if !st.is_shown {
                    let _ = KillTimer(Some(hwnd), TIMER_ID);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    return;
                }
                let now = Instant::now();
                let dt = st
                    .last_frame
                    .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
                    .unwrap_or(TIMER_INTERVAL_MS as f32 / 1000.0);
                st.last_frame = Some(now);
                let should_hide = st.step(dt);
                present_frame(hwnd, st);
                if should_hide {
                    let _ = KillTimer(Some(hwnd), TIMER_ID);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = KillTimer(Some(hwnd), TIMER_ID);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            THREAD_SURFACE.with(|cell| *cell.borrow_mut() = None);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn run_overlay_thread(
    state: Arc<Mutex<OverlayState>>,
    ready: std::sync::mpsc::Sender<Result<(), String>>,
) {
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hinstance = GetModuleHandleW(None)
            .map(|m| windows::Win32::Foundation::HINSTANCE(m.0))
            .unwrap_or_default();
        let class_name = w!("ZFlowOverlayWindow");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance,
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let ex_style = WS_EX_LAYERED
            | WS_EX_TOPMOST
            | WS_EX_TOOLWINDOW
            | WS_EX_NOACTIVATE
            | WS_EX_TRANSPARENT;
        let hwnd = match CreateWindowExW(
            ex_style,
            class_name,
            w!("ZFlow Overlay"),
            WS_POPUP,
            0,
            0,
            CANVAS_WIDTH as i32,
            CANVAS_HEIGHT as i32,
            None,
            None,
            Some(hinstance),
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(err) => {
                let _ = ready.send(Err(format!("Could not create overlay window: {err}")));
                return;
            }
        };

        THREAD_STATE.with(|cell| {
            *cell.borrow_mut() = Some(Arc::clone(&state));
        });
        if let Ok(mut st) = state.lock() {
            st.hwnd = hwnd.0 as isize;
        }
        let _ = ready.send(Ok(()));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if let Ok(mut st) = state.lock() {
            st.hwnd = 0;
        }
        THREAD_SURFACE.with(|cell| *cell.borrow_mut() = None);
        THREAD_STATE.with(|cell| *cell.borrow_mut() = None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_frame(
        pill_width: f32,
        scale: f32,
        alpha: f32,
        lock_amount: f32,
        busy_amount: f32,
    ) -> PillFrame {
        PillFrame {
            pill_width,
            scale,
            offset_y: 0.0,
            alpha,
            lock_amount,
            lock_flash: 0.0,
            busy_amount,
            bars: [0.2, 0.4, 0.6, 0.85, 1.0, 0.75, 0.5, 0.3, 0.15],
            elapsed_secs: 0.35,
        }
    }

    #[test]
    fn renders_premultiplied_rgba_with_distinct_phases_and_dpi_scaling() {
        let hidden = sample_frame(PILL_WIDTH_REC, 1.0, 0.0, 0.0, 0.0);
        let idle = render_pill_rgba(CANVAS_WIDTH as u32, CANVAS_HEIGHT as u32, 1.0, &hidden);
        assert!(idle.iter().all(|&b| b == 0));

        let rec = render_pill_rgba(
            CANVAS_WIDTH as u32,
            CANVAS_HEIGHT as u32,
            1.0,
            &sample_frame(PILL_WIDTH_REC, 1.0, 1.0, 0.0, 0.0),
        );
        let locked = render_pill_rgba(
            CANVAS_WIDTH as u32,
            CANVAS_HEIGHT as u32,
            1.0,
            &sample_frame(PILL_WIDTH_LOCKED, 1.0, 1.0, 1.0, 0.0),
        );
        let busy = render_pill_rgba(
            CANVAS_WIDTH as u32,
            CANVAS_HEIGHT as u32,
            1.0,
            &sample_frame(PILL_WIDTH_BUSY, 1.0, 1.0, 0.0, 1.0),
        );
        let mid_anim = render_pill_rgba(
            CANVAS_WIDTH as u32,
            CANVAS_HEIGHT as u32,
            1.0,
            &sample_frame(118.0, 0.91, 0.62, 0.4, 0.2),
        );

        assert_eq!(rec.len(), (CANVAS_WIDTH as usize) * (CANVAS_HEIGHT as usize) * 4);
        assert_ne!(rec, locked);
        assert_ne!(rec, busy);
        assert_ne!(locked, busy);
        assert!(rec.iter().any(|&b| b > 0));
        assert!(locked.iter().any(|&b| b > 0));
        assert!(busy.iter().any(|&b| b > 0));

        for px in rec
            .as_chunks::<4>()
            .0
            .iter()
            .chain(locked.as_chunks::<4>().0.iter())
            .chain(busy.as_chunks::<4>().0.iter())
            .chain(mid_anim.as_chunks::<4>().0.iter())
        {
            assert!(px[0] <= px[3], "r={} > a={}", px[0], px[3]);
            assert!(px[1] <= px[3], "g={} > a={}", px[1], px[3]);
            assert!(px[2] <= px[3], "b={} > a={}", px[2], px[3]);
        }

        let hidpi = render_pill_rgba(
            (CANVAS_WIDTH * 2.0) as u32,
            (CANVAS_HEIGHT * 2.0) as u32,
            2.0,
            &sample_frame(PILL_WIDTH_LOCKED, 1.0, 1.0, 1.0, 0.0),
        );
        assert_eq!(
            hidpi.len(),
            ((CANVAS_WIDTH * 2.0) as usize) * ((CANVAS_HEIGHT * 2.0) as usize) * 4
        );
        assert!(hidpi.iter().any(|&b| b > 0));
    }

    #[test]
    fn busy_phase_has_no_pink_gradient() {
        for elapsed in [0.0, 0.2, 0.5, 0.9, 1.3] {
            let mut frame = sample_frame(PILL_WIDTH_BUSY, 1.0, 1.0, 0.0, 1.0);
            frame.elapsed_secs = elapsed;
            let rgba = render_pill_rgba(CANVAS_WIDTH as u32, CANVAS_HEIGHT as u32, 1.0, &frame);
            for px in rgba.as_chunks::<4>().0.iter() {
                // Every non-transparent pixel in Busy (bg, border, rim, solid #bd93f9 dots) has b >= r.
                if px[3] > 20 {
                    assert!(
                        px[2] >= px[0],
                        "unexpected pink-tinted pixel rgba={px:?} at elapsed={elapsed}"
                    );
                }
            }
        }
    }

    #[test]
    fn entrance_exit_and_mid_exit_interruption_are_continuous() {
        let mut st = OverlayState {
            phase: OverlayPhase::Rec,
            ..Default::default()
        };
        assert!(st.apply_phase());
        assert!(st.is_shown);
        assert_eq!(st.anim_dir, AnimDir::Entering);

        for _ in 0..20 {
            assert!(!st.step(0.016));
        }
        assert!((st.cur_scale - 1.0).abs() < 1e-4);
        assert!(st.cur_offset_y.abs() < 1e-4);
        assert!((st.cur_alpha - 1.0).abs() < 1e-4);

        // Lock morph updates without hiding or restarting entrance.
        st.phase = OverlayPhase::Locked;
        assert!(!st.apply_phase());
        assert_eq!(st.lock_flash, 1.0);
        assert!(!st.step(0.016));
        assert!(st.lock_amount > 0.0);
        assert!(st.pill_width > PILL_WIDTH_REC);

        // Start exit and interrupt halfway through.
        st.phase = OverlayPhase::Idle;
        assert!(!st.apply_phase());
        assert_eq!(st.anim_dir, AnimDir::Exiting);
        assert!(!st.step(0.05));
        assert!(!st.step(0.05));
        let mid_alpha = st.cur_alpha;
        assert!(mid_alpha > 0.05 && mid_alpha < 0.98);

        st.phase = OverlayPhase::Rec;
        assert!(!st.apply_phase());
        assert_eq!(st.anim_dir, AnimDir::Entering);
        assert!((st.cur_alpha - mid_alpha).abs() < 1e-5);
        assert!(st.is_shown);

        // Finish full exit.
        st.phase = OverlayPhase::Idle;
        assert!(!st.apply_phase());
        let mut hid = false;
        for _ in 0..20 {
            if st.step(0.016) {
                hid = true;
                break;
            }
        }
        assert!(hid);
        assert!(!st.is_shown);
        assert_eq!(st.anim_dir, AnimDir::Hidden);
        assert_eq!(st.cur_alpha, 0.0);
    }
}
