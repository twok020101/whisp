//! The dictation overlay window (run by `whisp overlay`, a child of whisp).
//!
//! A borderless, non-activating panel that floats above every app and every Space, ignores the
//! mouse and never takes focus, so text still goes to the app you are dictating into. It reads
//! `overlay::State` JSON lines from stdin and exits when stdin closes.

use std::io::BufRead;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSEventMask, NSFont,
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
const BARS_X: f64 = W - PAD - (LEVELS as f64) * (BAR_W + BAR_GAP);
const BAR_MAX_H: f64 = 22.0;
/// How fast the panel fades in and out (alpha per second).
const FADE: f64 = 6.0;

struct Ui {
    panel: Retained<NSPanel>,
    dot: Retained<NSView>,
    title: Retained<NSTextField>,
    info: Retained<NSTextField>,
    text: Retained<NSTextField>,
    bars: Vec<Retained<NSView>>,
    alpha: f64,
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

        for v in [&*dot as &NSView, &title, &info, &text] {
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
        Self { panel, dot, title, info, text, bars, alpha: 0.0 }
    }

    /// Bottom centre of the screen the user is on, above the Dock.
    fn place(&self, mtm: MainThreadMarker) {
        if let Some(screen) = NSScreen::mainScreen(mtm) {
            let f = screen.visibleFrame();
            let x = f.origin.x + (f.size.width - W) / 2.0;
            let y = f.origin.y + 72.0;
            self.panel.setFrame_display(rect(x, y, W, H), false);
        }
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
            _ if !s.text.trim().is_empty() => s.text.as_str(),
            Phase::Listening => "Speak now…",
            Phase::Meeting => "Captions appear here as people speak.",
            _ => "",
        };
        // Captions are two lines already (the last line said, then what is being said now).
        let text = if s.phase == Phase::Meeting { text.to_owned() } else { crate::overlay::tail(text, 130) };
        self.text.setStringValue(&NSString::from_str(&text));
        let text_color = if s.text.trim().is_empty() { NSColor::colorWithWhite_alpha(1.0, 0.45) } else { NSColor::whiteColor() };
        self.text.setTextColor(Some(&text_color));

        // The meter: newest on the right. While working (not listening) it breathes gently.
        let top = H - PAD - 16.0;
        let working = matches!(s.phase, Phase::Transcribing | Phase::Cleaning | Phase::Thinking | Phase::Acting | Phase::Speaking);
        let t = now.elapsed().as_secs_f64();
        let bar_color = if working { color.clone() } else { NSColor::systemPinkColor() };
        let listening = matches!(s.phase, Phase::Listening | Phase::Meeting | Phase::Asking);
        let show_bars = listening || working;
        for (i, bar) in self.bars.iter().enumerate() {
            bar.setHidden(!show_bars);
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
            app.sendEvent(&event);
        }
        if closed.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(());
        }
        if let Some(s) = latest.lock().ok().and_then(|mut l| l.take()) {
            state = s;
        }
        let now = Instant::now();
        let dt = now.duration_since(last).as_secs_f64().min(Duration::from_millis(100).as_secs_f64());
        last = now;
        let visible = state.phase != Phase::Hidden;
        if visible {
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
