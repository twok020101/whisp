//! The dictation overlay window (run by `whisp overlay`, a child of whisp).
//!
//! A borderless, non-activating panel that floats above every app and every Space and never takes
//! focus, so text still goes to the app you are dictating into. It reads `overlay::State` JSON
//! lines from stdin and exits when stdin closes.
//!
//! A call's captions can be dragged anywhere (the place is remembered), shrunk to a small pill
//! with – (a click on the pill brings them back) and closed with × for the rest of the call.
//! The dictation panel ignores the mouse and always sits at the bottom centre.

use std::io::BufRead;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSEvent, NSEventMask, NSEventType, NSFont,
    NSFontWeightMedium, NSFontWeightSemibold, NSLineBreakMode, NSPanel, NSScreen, NSStatusWindowLevel,
    NSTextAlignment, NSTextField, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindowCollectionBehavior, NSWindowSharingType, NSWindowStyleMask,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSSize, NSString};

use crate::overlay::{Phase, State, LEVELS};

const W: f64 = 620.0;
const H: f64 = 100.0;
const PAD: f64 = 20.0;
const BAR_W: f64 = 4.0;
const BAR_GAP: f64 = 3.0;
/// The – and × of the captions, at the top right.
const BUTTON_W: f64 = 18.0;
const BUTTONS_W: f64 = 2.0 * BUTTON_W + 8.0;
const BARS_X: f64 = W - PAD - BUTTONS_W - (LEVELS as f64) * (BAR_W + BAR_GAP);
/// The captions shrunk to a pill.
const PILL_W: f64 = 250.0;
const PILL_H: f64 = 40.0;
/// Moving the mouse less than this between press and release is a click, not a drag.
const DRAG_SLOP: f64 = 3.0;
const BAR_MAX_H: f64 = 22.0;
/// How fast the panel fades in and out (alpha per second).
const FADE: f64 = 6.0;

struct Ui {
    panel: Retained<NSPanel>,
    tint: Retained<NSView>,
    dot: Retained<NSView>,
    title: Retained<NSTextField>,
    info: Retained<NSTextField>,
    text: Retained<NSTextField>,
    bars: Vec<Retained<NSView>>,
    shrink: Retained<NSTextField>,
    close: Retained<NSTextField>,
    alpha: f64,
    /// Showing a call's captions (movable, with – and ×) rather than the dictation panel.
    captions: bool,
    /// Where the captions go and whether they are a pill, remembered between calls.
    spot: CaptionPlace,
    /// Closed with × until this call ends.
    closed: bool,
    /// Mouse position and panel origin when the button went down, and whether it has moved.
    drag: Option<(NSPoint, NSPoint, bool)>,
}

/// Saved in `overlay.json` next to whisp's other data.
#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct CaptionPlace {
    /// Bottom-left corner of the captions on screen, once dragged.
    x: Option<f64>,
    y: Option<f64>,
    pill: bool,
}

impl CaptionPlace {
    fn path() -> std::path::PathBuf {
        crate::config::data_dir().join("overlay.json")
    }

    fn load() -> Self {
        std::fs::read_to_string(Self::path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    fn save(&self) {
        if let Ok(text) = serde_json::to_string(self) {
            let path = Self::path();
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(path, text);
        }
    }
}

fn inside(p: NSPoint, r: NSRect) -> bool {
    p.x >= r.origin.x && p.x <= r.origin.x + r.size.width && p.y >= r.origin.y && p.y <= r.origin.y + r.size.height
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn label(mtm: MainThreadMarker, frame: NSRect, size: f64, weight: f64, wrap: bool) -> Retained<NSTextField> {
    let empty = NSString::from_str("");
    let l = if wrap { NSTextField::wrappingLabelWithString(&empty, mtm) } else { NSTextField::labelWithString(&empty, mtm) };
    l.setFrame(frame);
    l.setFont(Some(&NSFont::systemFontOfSize_weight(size, weight)));
    l.setTextColor(Some(&NSColor::whiteColor()));
    l.setDrawsBackground(false);
    l.setBezeled(false);
    l.setEditable(false);
    l.setSelectable(false);
    l
}

fn colored_view(mtm: MainThreadMarker, frame: NSRect, color: &NSColor, radius: f64) -> Retained<NSView> {
    let v = NSView::initWithFrame(mtm.alloc(), frame);
    v.setWantsLayer(true);
    if let Some(layer) = v.layer() {
        layer.setBackgroundColor(Some(&color.CGColor()));
        layer.setCornerRadius(radius);
    }
    v
}

fn set_color(v: &NSView, color: &NSColor) {
    if let Some(layer) = v.layer() {
        layer.setBackgroundColor(Some(&color.CGColor()));
    }
}

impl Ui {
    fn new(mtm: MainThreadMarker) -> Self {
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            rect(0.0, 0.0, W, H),
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        panel.setFloatingPanel(true);
        panel.setBecomesKeyOnlyIfNeeded(true);
        panel.setLevel(NSStatusWindowLevel);
        panel.setIgnoresMouseEvents(true);
        panel.setMovable(false); // moved by hand below, only while showing captions
        panel.setOpaque(false);
        panel.setHasShadow(true);
        panel.setHidesOnDeactivate(false);
        // Keep the panel (captions, dictated words) out of screen shares where macOS allows.
        panel.setSharingType(NSWindowSharingType::None);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        // SAFETY: the panel is owned by this struct for the life of the process.
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setAlphaValue(0.0);

        let glass = NSVisualEffectView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, W, H));
        glass.setMaterial(NSVisualEffectMaterial::HUDWindow);
        glass.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        glass.setState(NSVisualEffectState::Active);
        glass.setWantsLayer(true);
        if let Some(layer) = glass.layer() {
            layer.setCornerRadius(20.0);
            layer.setMasksToBounds(true);
        }
        // A slightly darker tint so white text reads on any wallpaper.
        let tint = colored_view(mtm, rect(0.0, 0.0, W, H), &NSColor::colorWithWhite_alpha(0.0, 0.35), 20.0);
        glass.addSubview(&tint);
        glass.setAutoresizesSubviews(false);

        let top = H - PAD - 16.0;
        let dot = colored_view(mtm, rect(PAD, top + 3.0, 10.0, 10.0), &NSColor::systemRedColor(), 5.0);
        // SAFETY: AppKit's font weight constants are plain doubles.
        let (semibold, medium) = unsafe { (NSFontWeightSemibold, NSFontWeightMedium) };
        let title = label(mtm, rect(PAD + 18.0, top - 1.0, 170.0, 18.0), 13.0, semibold, false);
        let info = label(mtm, rect(PAD + 190.0, top - 1.0, BARS_X - PAD - 200.0, 18.0), 12.0, medium, false);
        info.setAlignment(NSTextAlignment::Right);
        info.setTextColor(Some(&NSColor::colorWithWhite_alpha(1.0, 0.65)));
        let text = label(mtm, rect(PAD, 12.0, W - 2.0 * PAD, top - 18.0), 16.0, medium, true);
        text.setMaximumNumberOfLines(2);
        text.setLineBreakMode(NSLineBreakMode::ByWordWrapping);

        let button = |sign: &str| {
            let b = label(mtm, rect(0.0, 0.0, BUTTON_W, 20.0), 16.0, medium, false);
            b.setStringValue(&NSString::from_str(sign));
            b.setAlignment(NSTextAlignment::Center);
            b.setTextColor(Some(&NSColor::colorWithWhite_alpha(1.0, 0.7)));
            b
        };
        let (shrink, close) = (button("–"), button("×"));
        for v in [&*dot as &NSView, &title, &info, &text, &shrink, &close] {
            glass.addSubview(v);
        }
        let bars = (0..LEVELS)
            .map(|i| {
                let x = BARS_X + i as f64 * (BAR_W + BAR_GAP);
                let b = colored_view(mtm, rect(x, top + 8.0 - 1.5, BAR_W, 3.0), &NSColor::systemPinkColor(), BAR_W / 2.0);
                glass.addSubview(&b);
                b
            })
            .collect();
        panel.setContentView(Some(&glass));
        Self {
            panel,
            tint,
            dot,
            title,
            info,
            text,
            bars,
            shrink,
            close,
            alpha: 0.0,
            captions: false,
            spot: CaptionPlace::load(),
            closed: false,
            drag: None,
        }
    }

    fn pill(&self) -> bool {
        self.captions && self.spot.pill
    }

    fn size(&self) -> (f64, f64) {
        if self.pill() { (PILL_W, PILL_H) } else { (W, H) }
    }

    /// The – and × in panel coordinates.
    fn button_rects(&self) -> (NSRect, NSRect) {
        let top = H - PAD - 16.0;
        let x = W - PAD - BUTTONS_W;
        (rect(x, top - 2.0, BUTTON_W, 20.0), rect(x + BUTTON_W + 8.0, top - 2.0, BUTTON_W, 20.0))
    }

    /// Lays the views out for the full panel or the pill.
    fn layout(&self) {
        let (w, h) = self.size();
        self.tint.setFrame(rect(0.0, 0.0, w, h));
        if self.pill() {
            let y = (h - 18.0) / 2.0;
            self.dot.setFrame(rect(14.0, y + 4.0, 10.0, 10.0));
            self.title.setFrame(rect(32.0, y, w - 32.0 - 64.0, 18.0));
            self.info.setFrame(rect(w - 14.0 - 48.0, y, 48.0, 18.0));
        } else {
            let top = H - PAD - 16.0;
            self.dot.setFrame(rect(PAD, top + 3.0, 10.0, 10.0));
            self.title.setFrame(rect(PAD + 18.0, top - 1.0, 170.0, 18.0));
            self.info.setFrame(rect(PAD + 190.0, top - 1.0, BARS_X - PAD - 200.0, 18.0));
        }
        let (shrink, close) = self.button_rects();
        self.shrink.setFrame(shrink);
        self.close.setFrame(close);
        let buttons = self.captions && !self.pill();
        self.shrink.setHidden(!buttons);
        self.close.setHidden(!buttons);
        self.text.setHidden(self.pill());
    }

    /// Bottom centre of the screen the user is on, above the Dock; the captions where they were
    /// dragged, if that is still on a screen.
    fn place(&self, mtm: MainThreadMarker) {
        let (w, h) = self.size();
        if self.captions {
            if let (Some(x), Some(y)) = (self.spot.x, self.spot.y) {
                let on_screen = NSScreen::screens(mtm).iter().any(|s| inside(NSPoint::new(x + 20.0, y + 10.0), s.frame()));
                if on_screen {
                    self.panel.setFrame_display(rect(x, y, w, h), true);
                    return;
                }
            }
        }
        if let Some(screen) = NSScreen::mainScreen(mtm) {
            let f = screen.visibleFrame();
            let x = f.origin.x + (f.size.width - w) / 2.0;
            let y = f.origin.y + 72.0;
            self.panel.setFrame_display(rect(x, y, w, h), true);
        }
    }

    /// Switches between the dictation panel and a call's captions.
    fn set_captions(&mut self, on: bool, mtm: MainThreadMarker) {
        if self.captions == on {
            return;
        }
        self.captions = on;
        self.drag = None;
        self.panel.setIgnoresMouseEvents(!on);
        self.layout();
        self.place(mtm);
    }

    /// Drags, – and × on the captions. Returns true when the event was the captions'.
    fn mouse(&mut self, event: &NSEvent, mtm: MainThreadMarker) -> bool {
        if !self.captions || event.windowNumber() != self.panel.windowNumber() {
            return false;
        }
        match event.r#type() {
            NSEventType::LeftMouseDown => {
                self.drag = Some((NSEvent::mouseLocation(), self.panel.frame().origin, false));
            }
            NSEventType::LeftMouseDragged => {
                if let Some((start, origin, moved)) = self.drag.as_mut() {
                    let now = NSEvent::mouseLocation();
                    let (dx, dy) = (now.x - start.x, now.y - start.y);
                    if *moved || dx.abs() > DRAG_SLOP || dy.abs() > DRAG_SLOP {
                        *moved = true;
                        self.panel.setFrameOrigin(NSPoint::new(origin.x + dx, origin.y + dy));
                    }
                }
            }
            NSEventType::LeftMouseUp => {
                let Some((_, _, moved)) = self.drag.take() else { return true };
                if moved {
                    let o = self.panel.frame().origin;
                    (self.spot.x, self.spot.y) = (Some(o.x), Some(o.y));
                    self.spot.save();
                } else if self.pill() {
                    self.spot.pill = false;
                    self.resize(mtm);
                } else {
                    let at = event.locationInWindow();
                    let (shrink, close) = self.button_rects();
                    if inside(at, shrink) {
                        self.spot.pill = true;
                        self.resize(mtm);
                    } else if inside(at, close) {
                        self.closed = true;
                    }
                }
            }
            _ => return false,
        }
        true
    }

    /// Between pill and full size, keeping the bottom-left corner where it is.
    fn resize(&mut self, _mtm: MainThreadMarker) {
        let o = self.panel.frame().origin;
        let (w, h) = self.size();
        self.layout();
        self.panel.setFrame_display(rect(o.x, o.y, w, h), true);
        self.spot.save();
    }

    fn apply(&self, s: &State, now: Instant) {
        let meeting_title = crate::overlay::tail(&s.title, 22);
        let (title, color) = match s.phase {
            Phase::Hidden => return,
            Phase::Listening => (if s.hands_free { "Listening · hands-free" } else { "Listening" }, NSColor::systemRedColor()),
            Phase::Transcribing => ("Transcribing…", NSColor::systemBlueColor()),
            Phase::Cleaning => ("Tidying up…", NSColor::systemPurpleColor()),
            Phase::Done => ("Pasted", NSColor::systemGreenColor()),
            Phase::Copied => ("Copied · press ⌘V", NSColor::systemYellowColor()),
            Phase::Failed => ("Nothing pasted", NSColor::systemGrayColor()),
            Phase::Meeting => (if meeting_title.is_empty() { "Recording call" } else { meeting_title.as_str() }, NSColor::systemRedColor()),
            Phase::Thinking => ("Thinking…", NSColor::systemBlueColor()),
            Phase::Acting => ("Working…", NSColor::systemIndigoColor()),
            Phase::Speaking => ("whisp", NSColor::systemTealColor()),
            Phase::Asking => ("Yes or no?", NSColor::systemOrangeColor()),
            Phase::Stopped => ("Stopped", NSColor::systemGrayColor()),
        };
        set_color(&self.dot, &color);
        self.title.setStringValue(&NSString::from_str(title));
        let mins = (s.seconds as u32) / 60;
        let secs = (s.seconds as u32) % 60;
        let info = match (s.phase, s.auto_stop_in) {
            (Phase::Listening, Some(left)) => format!("done in {left:.1}s · {mins}:{secs:02}"),
            (Phase::Listening, None) | (Phase::Meeting, _) => format!("{mins}:{secs:02}"),
            _ => String::new(),
        };
        self.info.setStringValue(&NSString::from_str(&info));
        if s.auto_stop_in.is_some() {
            self.info.setTextColor(Some(&NSColor::systemOrangeColor()));
        } else {
            self.info.setTextColor(Some(&NSColor::colorWithWhite_alpha(1.0, 0.65)));
        }
        let text = match s.phase {
            Phase::Listening if !s.hint.is_empty() => s.hint.as_str(),
            _ if !s.text.trim().is_empty() => s.text.as_str(),
            Phase::Listening => "Speak now…",
            Phase::Meeting => "Captions appear here as people speak.",
            _ => "",
        };
        // Captions are two lines already (the last line said, then what is being said now).
        let text = if s.phase == Phase::Meeting { text.to_owned() } else { crate::overlay::tail(text, 130) };
        self.text.setStringValue(&NSString::from_str(&text));
        let text_color = if s.text.trim().is_empty() && s.hint.is_empty() { NSColor::colorWithWhite_alpha(1.0, 0.45) } else { NSColor::whiteColor() };
        self.text.setTextColor(Some(&text_color));

        // The meter: newest on the right. While working (not listening) it breathes gently.
        let top = H - PAD - 16.0;
        let working = matches!(s.phase, Phase::Transcribing | Phase::Cleaning | Phase::Thinking | Phase::Acting | Phase::Speaking);
        let t = now.elapsed().as_secs_f64();
        let bar_color = if working { color.clone() } else { NSColor::systemPinkColor() };
        let listening = matches!(s.phase, Phase::Listening | Phase::Meeting | Phase::Asking);
        let show_bars = listening || working;
        for (i, bar) in self.bars.iter().enumerate() {
            bar.setHidden(!show_bars || self.pill());
            let level = if listening {
                let from_end = LEVELS - 1 - i;
                s.levels.len().checked_sub(1 + from_end).and_then(|j| s.levels.get(j)).copied().unwrap_or(0.0) as f64
            } else if working {
                0.25 + 0.2 * ((i as f64) * 0.5 - t * 6.0).sin()
            } else {
                0.0
            };
            let h = (3.0 + level * (BAR_MAX_H - 3.0)).clamp(3.0, BAR_MAX_H);
            let x = BARS_X + i as f64 * (BAR_W + BAR_GAP);
            bar.setFrame(rect(x, top + 8.0 - h / 2.0, BAR_W, h));
            set_color(bar, &bar_color);
        }
        // The dot pulses with the voice while listening.
        let pulse = if listening { 0.55 + 0.45 * s.levels.last().copied().unwrap_or(0.0) as f64 } else { 1.0 };
        self.dot.setAlphaValue(pulse);
    }

    /// Writes what the panel shows to a PNG (for checking the layout without screen recording;
    /// the frosted background renders flat).
    fn snapshot(&self, path: &std::path::Path) {
        let Some(view) = self.panel.contentView() else { return };
        let bounds = view.bounds();
        let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(bounds) else { return };
        view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
        let props = objc2_foundation::NSDictionary::new();
        // SAFETY: an empty properties dictionary is valid for PNG.
        if let Some(data) = unsafe { rep.representationUsingType_properties(objc2_app_kit::NSBitmapImageFileType::PNG, &props) } {
            let _ = std::fs::write(path, data.to_vec());
        }
    }

    /// Moves the panel's opacity towards shown or hidden.
    fn fade(&mut self, visible: bool, dt: f64, mtm: MainThreadMarker) {
        let target = if visible { 1.0 } else { 0.0 };
        if (self.alpha - target).abs() < f64::EPSILON {
            return;
        }
        if visible && self.alpha == 0.0 {
            self.place(mtm);
            self.panel.orderFrontRegardless();
        }
        let step = FADE * dt;
        self.alpha = if visible { (self.alpha + step).min(1.0) } else { (self.alpha - step).max(0.0) };
        self.panel.setAlphaValue(self.alpha);
        if self.alpha == 0.0 {
            self.panel.orderOut(None);
        }
    }
}

pub fn run_overlay() -> Result<()> {
    let mtm = MainThreadMarker::new().ok_or_else(|| anyhow!("the overlay must run on the main thread"))?;
    let app = NSApplication::sharedApplication(mtm);
    // No Dock icon, no menu bar, never the active app.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();

    let latest: Arc<Mutex<Option<State>>> = Arc::new(Mutex::new(None));
    let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let (latest, closed) = (latest.clone(), closed.clone());
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if let Ok(s) = serde_json::from_str::<State>(&line) {
                    if let Ok(mut l) = latest.lock() {
                        *l = Some(s);
                    }
                }
            }
            closed.store(true, std::sync::atomic::Ordering::Relaxed);
        });
    }

    let mut ui = Ui::new(mtm);
    ui.layout();
    // Development aid: WHISP_OVERLAY_SNAPSHOTS=<folder> writes <phase>.png for each phase shown.
    let snapshots = std::env::var_os("WHISP_OVERLAY_SNAPSHOTS").map(std::path::PathBuf::from);
    let mut snapped_at: Option<(Phase, Instant)> = None;
    let mut state = State::default();
    let started = Instant::now();
    let mut last = Instant::now();
    loop {
        // Hand AppKit its events for up to one frame, then redraw.
        let until = NSDate::dateWithTimeIntervalSinceNow(1.0 / 60.0);
        // SAFETY: NSDefaultRunLoopMode is an immutable AppKit constant.
        let mode = unsafe { NSDefaultRunLoopMode };
        while let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, Some(&until), mode, true) {
            if !ui.mouse(&event, mtm) {
                app.sendEvent(&event);
            }
        }
        if closed.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(());
        }
        if let Some(s) = latest.lock().ok().and_then(|mut l| l.take()) {
            state = s;
            // Nothing to show: the call (if any) is over, so closed captions come back next time.
            if state.phase == Phase::Hidden {
                ui.closed = false;
            }
        }
        let now = Instant::now();
        let dt = now.duration_since(last).as_secs_f64().min(Duration::from_millis(100).as_secs_f64());
        last = now;
        let captions = state.phase == Phase::Meeting;
        let visible = state.phase != Phase::Hidden && !(captions && ui.closed);
        if visible {
            ui.set_captions(captions, mtm);
            ui.apply(&state, started);
            if let Some(dir) = &snapshots {
                match snapped_at {
                    Some((p, t)) if p == state.phase => {
                        if t.elapsed() > Duration::from_millis(250) {
                            ui.snapshot(&dir.join(format!("{:?}.png", state.phase).to_lowercase()));
                            snapped_at = Some((p, now + Duration::from_secs(3600)));
                        }
                    }
                    _ => snapped_at = Some((state.phase, now)),
                }
            }
        }
        ui.fade(visible, dt, mtm);
    }
}
