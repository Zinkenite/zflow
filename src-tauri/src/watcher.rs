use crate::audio::{AudioController, CapturedAudio};
use crate::input::ZFLOW_EXTRA_INFO;
use crate::overlay::{OverlayHandle, OverlayPhase};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::thread::JoinHandle;
use std::time::Instant;
use tauri::ipc::Channel;
use windows::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE},
        WindowsAndMessaging::{
            CallNextHookEx, DispatchMessageW, GetMessageW, KillTimer, PostThreadMessageW,
            SetTimer, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, HHOOK,
            KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, WH_KEYBOARD_LL, WM_APP, WM_KEYDOWN, WM_KEYUP,
            WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
        },
    },
};

const HANDS_FREE_TAP_MAX_MS: u64 = 300;
const HANDS_FREE_MAX_DURATION_MS: u64 = 600_000; // 10 minutes
const MIN_TRANSCRIBE_SECS: f64 = 0.4;
const MAX_PENDING_CLIPS: usize = 4;
const WM_SYNC_TIMER: u32 = WM_APP + 2;
const STATE_TIMER_ID: usize = 1;
const LOCK_TIMER_MS: u32 = 1000;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WatcherEvent {
    Ready,
    HookFail,
    Exit,
    Warn { message: String },
    RecordErr { message: String },
    Down { manual: bool },
    ManualRejected,
    Locked,
    Short,
    Cancelled,
    Stopped,
    Saved { clip_id: u64, secs: f64 },
    Level { level: u8 },
}

fn store_clip_bounded(clips: &mut HashMap<u64, CapturedAudio>, id: u64, clip: CapturedAudio) {
    while clips.len() >= MAX_PENDING_CLIPS {
        if let Some(&oldest_id) = clips.keys().min() {
            clips.remove(&oldest_id);
        } else {
            break;
        }
    }
    clips.insert(id, clip);
}

fn is_modifier_vk(vk: u8) -> bool {
    matches!(vk, 0xA0..=0xA5 | 0x5B | 0x5C | 0x10..=0x12)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMode {
    Idle,
    Hold {
        started_ms: u64,
    },
    Locked {
        started_ms: u64,
        stop_on_release: bool,
    },
    Manual {
        started_ms: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    StartCapture { manual: bool },
    StopCapture,
    CancelCapture,
    Locked,
    ManualRejected,
}

#[derive(Debug, Clone)]
pub struct DictationStateMachine {
    keys: Vec<u8>,
    hands_free: bool,
    down: HashSet<u8>,
    swallowed: HashSet<u8>,
    pub mode: CaptureMode,
    pub busy: bool,
    prev_active: bool,
}

impl DictationStateMachine {
    pub fn new(keys: Vec<u8>, hands_free: bool) -> Self {
        Self {
            keys,
            hands_free,
            down: HashSet::new(),
            swallowed: HashSet::new(),
            mode: CaptureMode::Idle,
            busy: false,
            prev_active: false,
        }
    }

    pub fn timer_interval_ms(&self) -> u32 {
        match self.mode {
            CaptureMode::Locked {
                stop_on_release: false,
                ..
            } => LOCK_TIMER_MS,
            _ => 0,
        }
    }

    #[cfg(test)]
    pub fn is_locked(&self) -> bool {
        matches!(self.mode, CaptureMode::Locked { .. })
    }

    pub fn tracked_keys(&self) -> &[u8] {
        &self.keys
    }

    pub fn has_down_keys(&self) -> bool {
        !self.down.is_empty()
    }

    fn all_keys_down(&self) -> bool {
        !self.keys.is_empty() && self.keys.iter().all(|k| self.down.contains(k))
    }

    pub fn reconcile_released(&mut self, released: &[u8]) -> Vec<Action> {
        for &vk in released {
            self.down.remove(&vk);
            self.swallowed.remove(&vk);
        }
        self.prev_active = self.all_keys_down();
        if !self.prev_active && matches!(self.mode, CaptureMode::Hold { .. }) {
            self.mode = CaptureMode::Idle;
            return vec![Action::CancelCapture];
        }
        Vec::new()
    }

    pub fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
    }

    pub fn manual_start(&mut self, now_ms: u64) -> Vec<Action> {
        if self.busy || self.mode != CaptureMode::Idle {
            return vec![Action::ManualRejected];
        }
        self.mode = CaptureMode::Manual { started_ms: now_ms };
        vec![Action::StartCapture { manual: true }]
    }

    pub fn manual_stop(&mut self) -> Vec<Action> {
        if matches!(self.mode, CaptureMode::Manual { .. } | CaptureMode::Locked { .. }) {
            self.mode = CaptureMode::Idle;
            vec![Action::StopCapture]
        } else {
            Vec::new()
        }
    }

    pub fn manual_cancel(&mut self) -> Vec<Action> {
        if self.mode != CaptureMode::Idle {
            self.mode = CaptureMode::Idle;
            vec![Action::CancelCapture]
        } else {
            Vec::new()
        }
    }

    pub fn tick(&mut self, now_ms: u64) -> Vec<Action> {
        if let CaptureMode::Locked {
            started_ms,
            stop_on_release: false,
        } = self.mode
        {
            if now_ms.saturating_sub(started_ms) >= HANDS_FREE_MAX_DURATION_MS {
                self.mode = CaptureMode::Idle;
                return vec![Action::StopCapture];
            }
        }
        Vec::new()
    }

    pub fn key_down(&mut self, vk: u8, now_ms: u64) -> (bool, Vec<Action>) {
        if vk == VK_ESCAPE.0 as u8 && self.mode != CaptureMode::Idle {
            self.mode = CaptureMode::Idle;
            return (true, vec![Action::CancelCapture]);
        }

        if !self.keys.contains(&vk) {
            return (false, Vec::new());
        }

        self.down.insert(vk);
        let swallow = if !is_modifier_vk(vk) && self.keys.iter().all(|&k| k == vk || self.down.contains(&k))
        {
            self.swallowed.insert(vk);
            true
        } else {
            false
        };

        let active = self.all_keys_down();
        let rising = active && !self.prev_active;
        self.prev_active = active;

        if !rising || self.busy || matches!(self.mode, CaptureMode::Manual { .. }) {
            return (swallow, Vec::new());
        }

        match self.mode {
            CaptureMode::Locked { started_ms, .. } => {
                self.mode = CaptureMode::Locked {
                    started_ms,
                    stop_on_release: true,
                };
                (swallow, Vec::new())
            }
            CaptureMode::Idle => {
                self.mode = CaptureMode::Hold { started_ms: now_ms };
                (swallow, vec![Action::StartCapture { manual: false }])
            }
            CaptureMode::Hold { .. } | CaptureMode::Manual { .. } => (swallow, Vec::new()),
        }
    }

    pub fn key_up(&mut self, vk: u8, now_ms: u64) -> (bool, Vec<Action>) {
        if !self.keys.contains(&vk) {
            return (false, Vec::new());
        }
        self.down.remove(&vk);
        let swallow = self.swallowed.remove(&vk);

        let active = self.all_keys_down();
        let falling = !active && self.prev_active;
        self.prev_active = active;

        if !falling || matches!(self.mode, CaptureMode::Manual { .. }) {
            return (swallow, Vec::new());
        }

        match self.mode {
            CaptureMode::Locked {
                stop_on_release: true,
                ..
            } => {
                self.mode = CaptureMode::Idle;
                (swallow, vec![Action::StopCapture])
            }
            CaptureMode::Hold { started_ms } => {
                let held = now_ms.saturating_sub(started_ms);
                if self.hands_free && held < HANDS_FREE_TAP_MAX_MS {
                    self.mode = CaptureMode::Locked {
                        started_ms,
                        stop_on_release: false,
                    };
                    return (swallow, vec![Action::Locked]);
                }
                self.mode = CaptureMode::Idle;
                (swallow, vec![Action::StopCapture])
            }
            CaptureMode::Locked {
                stop_on_release: false,
                ..
            }
            | CaptureMode::Idle
            | CaptureMode::Manual { .. } => (swallow, Vec::new()),
        }
    }
}

struct HookContext {
    machine: Mutex<DictationStateMachine>,
    audio: AudioController,
    overlay: Arc<Mutex<Option<OverlayHandle>>>,
    mic: String,
    events: Channel<WatcherEvent>,
    clips: Arc<Mutex<HashMap<u64, CapturedAudio>>>,
    next_clip_id: Arc<AtomicU64>,
    action_tx: Mutex<Option<std::sync::mpsc::Sender<Vec<Action>>>>,
    epoch: Instant,
    thread_id: u32,
}

impl HookContext {
    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    fn dispatch_actions(&self, actions: Vec<Action>) {
        if !actions.is_empty() {
            if let Ok(guard) = self.action_tx.lock() {
                if let Some(tx) = guard.as_ref() {
                    let _ = tx.send(actions);
                }
            }
        }
    }

    fn sync_timer(&self, interval_ms: u32) {
        if self.thread_id != 0 {
            let _ = unsafe {
                PostThreadMessageW(
                    self.thread_id,
                    WM_SYNC_TIMER,
                    WPARAM(interval_ms as usize),
                    LPARAM(0),
                )
            };
        }
    }

    fn sync_timer_if_changed(&self, prev_interval_ms: u32) {
        let next_interval_ms = self
            .machine
            .lock()
            .map(|m| m.timer_interval_ms())
            .unwrap_or(0);
        if next_interval_ms != prev_interval_ms {
            self.sync_timer(next_interval_ms);
        }
    }

    fn execute_actions(&self, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::StartCapture { manual } => {
                    let is_busy = self
                        .machine
                        .lock()
                        .map(|mut m| {
                            if m.busy {
                                m.mode = CaptureMode::Idle;
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if is_busy {
                        if manual {
                            let _ = self.events.send(WatcherEvent::ManualRejected);
                        }
                        continue;
                    }
                    if let Ok(guard) = self.overlay.lock() {
                        if let Some(overlay) = guard.as_ref() {
                            overlay.set_phase(OverlayPhase::Rec);
                        }
                    }
                    let level_events = self.events.clone();
                    let level_overlay = Arc::clone(&self.overlay);
                    let on_level = Arc::new(move |level: u8| {
                        if let Ok(guard) = level_overlay.lock() {
                            if let Some(overlay) = guard.as_ref() {
                                overlay.push_level(level);
                            }
                        }
                        let _ = level_events.send(WatcherEvent::Level { level });
                    });
                    let err_events = self.events.clone();
                    let on_error = Arc::new(move |message: String| {
                        let _ = err_events.send(WatcherEvent::RecordErr { message });
                    });
                    match self.audio.start_capture(self.mic.clone(), on_level, on_error) {
                        Ok(warning) => {
                            if let Some(message) = warning {
                                let _ = self.events.send(WatcherEvent::Warn { message });
                            }
                            let _ = self.events.send(WatcherEvent::Down { manual });
                        }
                        Err(message) => {
                            if let Ok(mut m) = self.machine.lock() {
                                m.mode = CaptureMode::Idle;
                            }
                            if let Ok(guard) = self.overlay.lock() {
                                if let Some(overlay) = guard.as_ref() {
                                    overlay.set_phase(OverlayPhase::Idle);
                                }
                            }
                            let _ = self.events.send(WatcherEvent::RecordErr { message });
                        }
                    }
                }
                Action::Locked => {
                    if let Ok(guard) = self.overlay.lock() {
                        if let Some(overlay) = guard.as_ref() {
                            overlay.set_phase(OverlayPhase::Locked);
                        }
                    }
                    let _ = self.events.send(WatcherEvent::Locked);
                }
                Action::CancelCapture => {
                    self.audio.cancel_capture();
                    if let Ok(guard) = self.overlay.lock() {
                        if let Some(overlay) = guard.as_ref() {
                            overlay.set_phase(OverlayPhase::Idle);
                        }
                    }
                    let _ = self.events.send(WatcherEvent::Cancelled);
                }
                Action::StopCapture => {
                    if let Ok(mut m) = self.machine.lock() {
                        m.set_busy(true);
                    }
                    match self.audio.stop_capture() {
                        Ok(clip) => {
                            if clip.duration_secs < MIN_TRANSCRIBE_SECS {
                                if let Ok(mut m) = self.machine.lock() {
                                    m.set_busy(false);
                                }
                                if let Ok(guard) = self.overlay.lock() {
                                    if let Some(overlay) = guard.as_ref() {
                                        overlay.set_phase(OverlayPhase::Idle);
                                    }
                                }
                                let _ = self.events.send(WatcherEvent::Short);
                            } else {
                                if let Ok(guard) = self.overlay.lock() {
                                    if let Some(overlay) = guard.as_ref() {
                                        overlay.set_phase(OverlayPhase::Busy);
                                    }
                                }
                                let _ = self.events.send(WatcherEvent::Stopped);
                                let clip_id = self.next_clip_id.fetch_add(1, Ordering::Relaxed);
                                let secs = clip.duration_secs;
                                if let Ok(mut map) = self.clips.lock() {
                                    store_clip_bounded(&mut map, clip_id, clip);
                                }
                                let _ = self.events.send(WatcherEvent::Saved { clip_id, secs });
                            }
                        }
                        Err(message) => {
                            if let Ok(mut m) = self.machine.lock() {
                                m.set_busy(false);
                            }
                            if let Ok(guard) = self.overlay.lock() {
                                if let Some(overlay) = guard.as_ref() {
                                    overlay.set_phase(OverlayPhase::Idle);
                                }
                            }
                            let _ = self.events.send(WatcherEvent::RecordErr { message });
                        }
                    }
                }
                Action::ManualRejected => {
                    let _ = self.events.send(WatcherEvent::ManualRejected);
                }
            }
        }
    }
}

thread_local! {
    static HOOK_CTX: std::cell::RefCell<Option<Arc<HookContext>>> = const { std::cell::RefCell::new(None) };
    static HOOK_HANDLE: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

unsafe extern "system" fn keyboard_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 {
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let injected_by_us =
            (info.flags.0 & LLKHF_INJECTED.0) != 0 && info.dwExtraInfo == ZFLOW_EXTRA_INFO;
        if !injected_by_us {
            let msg = wparam.0 as u32;
            let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            if is_down || is_up {
                let vk = info.vkCode as u8;
                let mut swallow = false;
                HOOK_CTX.with(|cell| {
                    let borrow = cell.borrow();
                    let Some(ctx) = borrow.as_ref().map(Arc::clone) else {
                        return;
                    };
                    drop(borrow);
                    let now_ms = ctx.now_ms();
                    let (prev_timer, actions) = {
                        let Ok(mut machine) = ctx.machine.lock() else {
                            return;
                        };
                        let prev = machine.timer_interval_ms();
                        // Reconcile any stuck tracked keys after UAC/lock-screen transitions.
                        let mut acts = Vec::new();
                        if is_down && machine.has_down_keys() {
                            let released: Vec<u8> = machine
                                .tracked_keys()
                                .iter()
                                .copied()
                                .filter(|&k| {
                                    k != vk && (GetAsyncKeyState(i32::from(k)) as u16 & 0x8000) == 0
                                })
                                .collect();
                            if !released.is_empty() {
                                acts.extend(machine.reconcile_released(&released));
                            }
                        }
                        let (should_swallow, key_acts) = if is_down {
                            machine.key_down(vk, now_ms)
                        } else {
                            machine.key_up(vk, now_ms)
                        };
                        acts.extend(key_acts);
                        swallow = should_swallow;
                        (prev, acts)
                    };
                    ctx.dispatch_actions(actions);
                    ctx.sync_timer_if_changed(prev_timer);
                });
                if swallow {
                    return LRESULT(1);
                }
            }
        }
    }
    let handle = HOOK_HANDLE.with(|c| c.get());
    CallNextHookEx(
        (handle != 0).then_some(HHOOK(handle as *mut core::ffi::c_void)),
        code,
        wparam,
        lparam,
    )
}

pub struct WatcherHandle {
    ctx: Arc<HookContext>,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl WatcherHandle {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        keys: Vec<u8>,
        mic: String,
        hands_free: bool,
        audio: AudioController,
        overlay: Arc<Mutex<Option<OverlayHandle>>>,
        events: Channel<WatcherEvent>,
        clips: Arc<Mutex<HashMap<u64, CapturedAudio>>>,
        next_clip_id: Arc<AtomicU64>,
    ) -> Result<Self, String> {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(u32, Arc<HookContext>), String>>();
        let thread = std::thread::Builder::new()
            .name("zflow-watcher".into())
            .spawn(move || unsafe {
                let tid = GetCurrentThreadId();
                let (action_tx, action_rx) = std::sync::mpsc::channel::<Vec<Action>>();
                let ctx = Arc::new(HookContext {
                    machine: Mutex::new(DictationStateMachine::new(keys, hands_free)),
                    audio,
                    overlay,
                    mic,
                    events,
                    clips,
                    next_clip_id,
                    action_tx: Mutex::new(Some(action_tx)),
                    epoch: Instant::now(),
                    thread_id: tid,
                });
                let worker_ctx = Arc::clone(&ctx);
                let action_worker = std::thread::Builder::new()
                    .name("zflow-actions".into())
                    .spawn(move || {
                        while let Ok(actions) = action_rx.recv() {
                            worker_ctx.execute_actions(actions);
                        }
                    })
                    .ok();
                HOOK_CTX.with(|cell| {
                    *cell.borrow_mut() = Some(Arc::clone(&ctx));
                });

                let module = GetModuleHandleW(None)
                    .map(|m| windows::Win32::Foundation::HINSTANCE(m.0))
                    .ok();
                let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), module, 0)
                {
                    Ok(h) => h,
                    Err(err) => {
                        let _ = ctx.events.send(WatcherEvent::HookFail);
                        let _ = ready_tx.send(Err(format!("Could not install keyboard hook: {err}")));
                        HOOK_CTX.with(|cell| *cell.borrow_mut() = None);
                        return;
                    }
                };
                HOOK_HANDLE.with(|c| c.set(hook.0 as isize));

                let _ = ctx.events.send(WatcherEvent::Ready);
                let _ = ready_tx.send(Ok((tid, Arc::clone(&ctx))));

                let mut msg = MSG::default();
                let mut active_timer: usize = 0;
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    if msg.message == WM_SYNC_TIMER {
                        let interval = msg.wParam.0 as u32;
                        if active_timer != 0 {
                            let _ = KillTimer(None, active_timer);
                            active_timer = 0;
                        }
                        if interval > 0 {
                            active_timer = SetTimer(None, STATE_TIMER_ID, interval, None);
                        }
                        continue;
                    }
                    if msg.message == WM_TIMER && active_timer != 0 && msg.wParam.0 == active_timer {
                        let (prev_timer, actions) = ctx
                            .machine
                            .lock()
                            .map(|mut m| {
                                let prev = m.timer_interval_ms();
                                let acts = m.tick(ctx.now_ms());
                                (prev, acts)
                            })
                            .unwrap_or((0, Vec::new()));
                        ctx.dispatch_actions(actions);
                        ctx.sync_timer_if_changed(prev_timer);
                        continue;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                if active_timer != 0 {
                    let _ = KillTimer(None, active_timer);
                }
                let _ = UnhookWindowsHookEx(hook);
                HOOK_HANDLE.with(|c| c.set(0));
                if let Ok(mut tx) = ctx.action_tx.lock() {
                    *tx = None;
                }
                if let Some(worker) = action_worker {
                    let _ = worker.join();
                }
                ctx.audio.cancel_capture();
                let _ = ctx.events.send(WatcherEvent::Exit);
                HOOK_CTX.with(|cell| {
                    *cell.borrow_mut() = None;
                });
            })
            .map_err(|e| format!("Could not spawn keyboard listener thread: {e}"))?;

        let (thread_id, ctx) = ready_rx
            .recv()
            .map_err(|_| "Keyboard listener exited during startup".to_owned())??;

        Ok(Self {
            ctx,
            thread_id,
            thread: Some(thread),
        })
    }

    pub fn control(&self, action: &str) -> Result<(), String> {
        let now_ms = self.ctx.now_ms();
        let (prev_timer, actions) = {
            let mut machine = self
                .ctx
                .machine
                .lock()
                .map_err(|_| "Watcher state poisoned".to_owned())?;
            let prev = machine.timer_interval_ms();
            let acts = match action {
                "start" => machine.manual_start(now_ms),
                "stop" => machine.manual_stop(),
                "cancel" => machine.manual_cancel(),
                _ => return Err("Invalid recording action".into()),
            };
            (prev, acts)
        };
        self.ctx.dispatch_actions(actions);
        self.ctx.sync_timer_if_changed(prev_timer);
        Ok(())
    }

    pub fn set_busy(&self, busy: bool) {
        if let Ok(mut machine) = self.ctx.machine.lock() {
            machine.set_busy(busy);
        }
    }
}

impl Drop for WatcherHandle {
    fn drop(&mut self) {
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_and_release_starts_and_stops_capture() {
        let mut sm = DictationStateMachine::new(vec![0xA2, 0xA4], false);
        let (s1, a1) = sm.key_down(0xA2, 0);
        assert!(!s1);
        assert!(a1.is_empty());

        let (s2, a2) = sm.key_down(0xA4, 20);
        assert!(!s2);
        assert_eq!(a2, vec![Action::StartCapture { manual: false }]);

        let (_, a3) = sm.key_up(0xA4, 800);
        assert_eq!(a3, vec![Action::StopCapture]);
        assert_eq!(sm.mode, CaptureMode::Idle);
    }

    #[test]
    fn swallows_non_modifier_trigger_key_only_when_combo_complete() {
        let mut sm = DictationStateMachine::new(vec![0xA2, 0xDB], false); // Ctrl + [
        let (s1, _) = sm.key_down(0xDB, 0);
        assert!(!s1);
        let _ = sm.key_up(0xDB, 10);

        let _ = sm.key_down(0xA2, 20);
        let (s2, a2) = sm.key_down(0xDB, 30);
        assert!(s2);
        assert_eq!(a2, vec![Action::StartCapture { manual: false }]);
        let (s3, a3) = sm.key_up(0xDB, 600);
        assert!(s3);
        assert_eq!(a3, vec![Action::StopCapture]);
    }

    #[test]
    fn quick_tap_locks_hands_free_and_hold_stops_on_release() {
        let mut sm = DictationStateMachine::new(vec![0x78], true); // F9
        let (_, a1) = sm.key_down(0x78, 0);
        assert_eq!(a1, vec![Action::StartCapture { manual: false }]);

        // Quick tap released (< 300 ms): locks immediately.
        let (_, a2) = sm.key_up(0x78, 120);
        assert_eq!(a2, vec![Action::Locked]);
        assert!(sm.is_locked());
        assert_eq!(sm.timer_interval_ms(), LOCK_TIMER_MS);

        // Second tap stops the locked session on release.
        let (_, a3) = sm.key_down(0x78, 5000);
        assert!(a3.is_empty());
        let (_, a4) = sm.key_up(0x78, 5080);
        assert_eq!(a4, vec![Action::StopCapture]);
        assert_eq!(sm.mode, CaptureMode::Idle);
        assert_eq!(sm.timer_interval_ms(), 0);

        // Holding (>= 300 ms) does not lock and stops immediately on release.
        let (_, a5) = sm.key_down(0x78, 6000);
        assert_eq!(a5, vec![Action::StartCapture { manual: false }]);
        let (_, a6) = sm.key_up(0x78, 6500);
        assert_eq!(a6, vec![Action::StopCapture]);
        assert_eq!(sm.mode, CaptureMode::Idle);
    }

    #[test]
    fn escape_cancels_locked_session() {
        let mut sm = DictationStateMachine::new(vec![0x78], true);
        let _ = sm.key_down(0x78, 0);
        let _ = sm.key_up(0x78, 80);
        assert!(sm.is_locked());

        let (swallow, acts) = sm.key_down(VK_ESCAPE.0 as u8, 150);
        assert!(swallow);
        assert_eq!(acts, vec![Action::CancelCapture]);
        assert_eq!(sm.mode, CaptureMode::Idle);
    }

    #[test]
    fn ignores_talk_key_while_busy_without_sticking_keys() {
        let mut sm = DictationStateMachine::new(vec![0x78], true);
        sm.set_busy(true);
        let (_, a1) = sm.key_down(0x78, 100);
        assert!(a1.is_empty());
        assert_eq!(sm.mode, CaptureMode::Idle);
        let (_, a2) = sm.key_up(0x78, 200);
        assert!(a2.is_empty());
        assert_eq!(sm.mode, CaptureMode::Idle);

        sm.set_busy(false);
        let (_, a3) = sm.key_down(0x78, 500);
        assert_eq!(a3, vec![Action::StartCapture { manual: false }]);
    }

    #[test]
    fn global_escape_cancels_hold_locked_and_manual_sessions() {
        let mut sm = DictationStateMachine::new(vec![0x78], true);
        let _ = sm.key_down(0x78, 0);
        let (sw, act) = sm.key_down(VK_ESCAPE.0 as u8, 200);
        assert!(sw);
        assert_eq!(act, vec![Action::CancelCapture]);
        assert_eq!(sm.mode, CaptureMode::Idle);

        let m_start = sm.manual_start(1000);
        assert_eq!(m_start, vec![Action::StartCapture { manual: true }]);
        let (sw2, act2) = sm.key_down(VK_ESCAPE.0 as u8, 1200);
        assert!(sw2);
        assert_eq!(act2, vec![Action::CancelCapture]);
        assert_eq!(sm.mode, CaptureMode::Idle);

        // Escape passes through normally when idle.
        let (sw3, act3) = sm.key_down(VK_ESCAPE.0 as u8, 2000);
        assert!(!sw3);
        assert!(act3.is_empty());
    }

    #[test]
    fn locked_session_auto_stops_after_ten_minutes() {
        let mut sm = DictationStateMachine::new(vec![0x78], true);
        sm.key_down(0x78, 0);
        sm.key_up(0x78, 80);
        assert!(sm.is_locked());

        assert!(sm.tick(599_999).is_empty());
        assert_eq!(sm.tick(600_000), vec![Action::StopCapture]);
        assert_eq!(sm.mode, CaptureMode::Idle);
    }

    #[test]
    fn reconcile_released_unblocks_stuck_modifiers_after_uac() {
        let mut sm = DictationStateMachine::new(vec![0xA2, 0xA4], false);
        sm.key_down(0xA2, 0);
        let acts = sm.reconcile_released(&[0xA2]);
        assert!(acts.is_empty());
        assert!(!sm.has_down_keys());

        let (_, a) = sm.key_down(0xA4, 500);
        assert!(a.is_empty());

        // Stuck modifier during Hold cancels the stale Hold.
        sm.key_down(0xA2, 600);
        assert!(matches!(sm.mode, CaptureMode::Hold { .. }));
        let cancel_acts = sm.reconcile_released(&[0xA2]);
        assert_eq!(cancel_acts, vec![Action::CancelCapture]);
        assert_eq!(sm.mode, CaptureMode::Idle);
    }

    #[test]
    fn store_clip_bounded_evicts_oldest_clips() {
        let mut clips = HashMap::new();
        for id in 1..=(MAX_PENDING_CLIPS as u64 + 3) {
            store_clip_bounded(
                &mut clips,
                id,
                CapturedAudio {
                    samples: vec![id as i16],
                    duration_secs: 1.0,
                },
            );
        }
        assert_eq!(clips.len(), MAX_PENDING_CLIPS);
        assert!(!clips.contains_key(&1));
        assert!(!clips.contains_key(&2));
        assert!(!clips.contains_key(&3));
        assert!(clips.contains_key(&(MAX_PENDING_CLIPS as u64 + 3)));
    }
}
