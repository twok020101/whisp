//! Looks at the people in a call's window through Accessibility, several times a second: the whole
//! window now and then to find the tiles, and between that only the tiles. `crate::callview` knows
//! what is a person; this file only fetches elements. Nothing is stored or sent.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use accessibility_sys::{
    kAXValueTypeCGSize, AXUIElementCopyMultipleAttributeValues, AXUIElementCreateApplication, AXUIElementSetAttributeValue, AXUIElementSetMessagingTimeout,
    AXValueGetTypeID, AXValueGetValue, AXValueRef,
};
use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFEqual, CFGetTypeID, CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::string::CFString;
use core_foundation::url::CFURL;
use core_graphics::geometry::CGSize;

use super::ax::{element_list, retained};
use super::probe::{as_text, copy_attr, elements, enable_tree, pids_named, Element};
use crate::calls;
use crate::callview::{self, App, Node, Reading, Sight, Tile, Tree};

/// How often the whole window is looked through for people who came or went.
const SCAN_EVERY: Duration = Duration::from_secs(10);
/// The same while nobody is found.
const SCAN_AGAIN: Duration = Duration::from_secs(3);
const MAX_NODES: usize = 6_000;
/// Some of Zoom's toolbars name themselves as their own child, so a walk must end by itself.
const MAX_DEPTH: usize = 45;
const WINDOW_BUDGET: Duration = Duration::from_millis(2_000);
/// A tile is read no further than this.
const TILE_NODES: usize = 150;
const TILE_DEPTH: usize = 14;
/// Tiles read each time: apps show those who speak first.
const MAX_TILES: usize = 30;
const ANSWER_S: f32 = 0.5;
const TEXT_CHARS: usize = 300;
const ATTRS: [&str; 9] = ["AXRole", "AXTitle", "AXDescription", "AXValue", "AXDOMIdentifier", "AXIdentifier", "AXDOMClassList", "AXChildren", "AXSubrole"];

struct Held {
    tile: Tile,
    element: Element,
    /// In a window macOS lists now. One on another desktop may not keep up.
    shown: bool,
}

/// The people in one call's window.
pub struct CallTiles {
    app: App,
    me: String,
    reader: Reader,
    held: Vec<Held>,
    /// Where they were found. macOS lists only the windows of the desktop you are on, and a
    /// browser only the tab in front, but what was found before can still be read.
    parts: Vec<Element>,
    /// The windows people were found in, where the order of the tiles counts: how deep the tiles
    /// are, and whether macOS lists the window now.
    ordered: Vec<(Element, usize, bool)>,
    next_scan: Instant,
    sight: Sight,
    /// Browsers asked to describe their pages, to be told when that is no longer needed.
    asked: Vec<i32>,
}

impl CallTiles {
    pub fn new(app: App, me: &str) -> Self {
        Self { app, me: me.to_owned(), reader: Reader::new(), held: Vec::new(), parts: Vec::new(), ordered: Vec::new(), next_scan: Instant::now(), sight: Sight::Nobody, asked: Vec::new() }
    }

    /// Everyone in the call and what their tile looks like now.
    pub fn read(&mut self) -> Reading {
        if !super::accessibility_trusted(false) {
            self.held.clear();
            self.ordered.clear();
            return Reading::nothing(Sight::NotAllowed);
        }
        if Instant::now() >= self.next_scan {
            self.scan();
        }
        let people = if self.app == App::Zoom { self.look_in_order() } else { self.look() };
        if people.len() < self.held.len().min(MAX_TILES) {
            // A tile went, or is someone else's now.
            self.next_scan = self.next_scan.min(Instant::now() + SCAN_AGAIN / 2);
        }
        let sight = if people.is_empty() { self.sight } else { Sight::People };
        Reading { sight, people }
    }

    fn look(&self) -> Vec<(Tile, std::collections::BTreeSet<String>)> {
        let (mut people, areas): (Vec<_>, Vec<_>) = self
            .held
            .iter()
            .take(MAX_TILES)
            .filter_map(|h| {
                let Grabbed { tree, .. } = self.reader.grab(&h.element, TILE_NODES, TILE_DEPTH, Instant::now() + Duration::from_millis(500))?;
                let mut tile = callview::again(self.app, &tree, &h.tile)?;
                // An old "muted" would cost your words.
                tile.person.muted &= h.shown || !tile.person.me;
                let marks = callview::marks(&tree, &tile.person.name);
                Some(((tile, marks), area(&h.element)))
            })
            .unzip();
        callview::mark_biggest(&mut people, &areas);
        people
    }

    /// Zoom's tiles, read from the window down to them: which one is last says who speaks.
    fn look_in_order(&self) -> Vec<(Tile, std::collections::BTreeSet<String>)> {
        let mut all = Vec::new();
        for (window, depth, shown) in &self.ordered {
            let Some(Grabbed { tree, elements, whole }) = self.reader.grab(window, MAX_NODES, *depth, Instant::now() + Duration::from_millis(700)) else { continue };
            let (mut people, areas): (Vec<_>, Vec<_>) = callview::tiles(self.app, &tree, &self.me)
                .into_iter()
                .map(|mut tile| {
                    tile.person.muted &= *shown || !tile.person.me;
                    let marks = callview::marks(&tree.part(tile.node), &tile.person.name);
                    let area = area(&elements[tile.node]);
                    ((tile, marks), area)
                })
                .unzip();
            callview::mark_biggest(&mut people, &areas);
            if whole {
                callview::mark_last(self.app, &mut people);
            }
            all.extend(people);
        }
        all
    }

    fn scan(&mut self) {
        let from = Instant::now();
        self.sight = Sight::Shut;
        let mut parts = self.open_parts();
        let shown = parts.len();
        for before in std::mem::take(&mut self.parts) {
            let listed = parts.iter().any(|p| same(p, &before));
            // A tab may show another page by now.
            if !listed && (self.app.site().is_none() || is_page_of(&before, self.app)) {
                parts.push(before);
            }
        }
        self.held.clear();
        self.ordered.clear();
        for (i, part) in parts.into_iter().enumerate() {
            let Some(Grabbed { tree, elements, .. }) = self.reader.grab(&part, MAX_NODES, MAX_DEPTH, Instant::now() + WINDOW_BUDGET) else { continue };
            if self.sight == Sight::Shut {
                self.sight = Sight::Nobody;
            }
            let tiles = callview::tiles(self.app, &tree, &self.me);
            if tiles.is_empty() {
                continue;
            }
            let depth = tiles.iter().map(|t| tree.depth(t.node)).max().unwrap_or(0);
            self.ordered.push((retained(&part), depth, i < shown));
            let mut elements: Vec<Option<Element>> = elements.into_iter().map(Some).collect();
            self.held.extend(tiles.into_iter().filter_map(|tile| Some(Held { element: elements[tile.node].take()?, tile, shown: i < shown })));
            self.parts.push(part);
        }
        // A window that takes long to read is read less often.
        let every = if self.held.is_empty() { SCAN_AGAIN } else { SCAN_EVERY };
        self.next_scan = Instant::now() + every.max(from.elapsed() * 12);
    }

    /// The app's windows now, or the call's page in each browser window that shows it.
    fn open_parts(&mut self) -> Vec<Element> {
        let mut parts = Vec::new();
        let site = self.app.site();
        let pids = match site {
            Some(_) => pids_named(&calls::browser_processes().collect::<Vec<_>>()),
            None => pids_named(self.app.processes()),
        };
        for pid in pids {
            let app = Element(unsafe { AXUIElementCreateApplication(pid) });
            unsafe { AXUIElementSetMessagingTimeout(app.0, ANSWER_S) };
            let mut windows = elements(app.0, "AXWindows");
            if let Some(site) = site {
                if !windows.is_empty() {
                    self.sight = Sight::Nobody; // the browser can be read, the call isn't in front
                }
                windows.retain(|w| copy_attr(w.0, "AXTitle").as_ref().and_then(as_text).is_some_and(|t| calls::shows_call(&t, site)));
                if windows.is_empty() {
                    continue;
                }
            }
            // Pages are described only when asked for, as VoiceOver does (which may be running).
            // Zoom's window is no page.
            let described = || copy_attr(app.0, "AXEnhancedUserInterface").as_ref().and_then(as_text).as_deref() == Some("true");
            if self.app != App::Zoom && !self.asked.contains(&pid) && !described() {
                self.asked.push(pid);
                enable_tree(app.0);
            }
            for window in windows {
                // Of a browser only the call's page: nothing of its tabs or other pages.
                parts.extend(match site {
                    Some(_) => page_of(&window, self.app),
                    None => Some(window),
                });
            }
        }
        parts
    }
}

impl Drop for CallTiles {
    fn drop(&mut self) {
        // A browser described its pages only for this call. Teams is read outside calls too.
        if self.app == App::Teams {
            return;
        }
        for pid in &self.asked {
            let app = Element(unsafe { AXUIElementCreateApplication(*pid) });
            for attr in ["AXManualAccessibility", "AXEnhancedUserInterface"] {
                let key = CFString::new(attr);
                unsafe {
                    AXUIElementSetMessagingTimeout(app.0, ANSWER_S);
                    AXUIElementSetAttributeValue(app.0, key.as_concrete_TypeRef(), CFBoolean::false_value().as_CFTypeRef());
                }
            }
        }
    }
}

/// Reads elements several attributes at a time: one request each, where asking for every attribute
/// by itself took four or more.
pub(super) struct Reader {
    attrs: CFArray<CFString>,
}

/// Part of a window.
pub(super) struct Grabbed {
    pub tree: Tree,
    /// The elements, in the tree's order.
    pub elements: Vec<Element>,
    /// It was read to the end.
    pub whole: bool,
}

impl Reader {
    pub fn new() -> Self {
        Self { attrs: CFArray::from_CFTypes(&ATTRS.map(CFString::new)) }
    }

    /// An element and what is inside it, as a plain tree. `None` when it doesn't answer.
    pub fn grab(&self, from: &Element, max_nodes: usize, max_depth: usize, until: Instant) -> Option<Grabbed> {
        let mut tree = Tree::default();
        let mut all: Vec<Element> = Vec::new();
        let mut whole = true;
        let mut next: std::collections::VecDeque<(Element, Option<usize>, usize)> = [(retained(from), None, 0)].into();
        while let Some((el, parent, depth)) = next.pop_front() {
            if all.len() >= max_nodes || Instant::now() > until {
                whole = false;
                break;
            }
            let Some((node, kids)) = self.fetch(&el) else {
                if parent.is_none() {
                    return None;
                }
                continue;
            };
            let id = tree.add(parent, node);
            all.push(el);
            if depth < max_depth {
                next.extend(kids.into_iter().map(|k| (k, Some(id), depth + 1)));
            }
        }
        Some(Grabbed { tree, elements: all, whole })
    }

    /// Everything whisp wants to know about one element, in one request.
    fn fetch(&self, el: &Element) -> Option<(Node, Vec<Element>)> {
        let mut raw: CFArrayRef = std::ptr::null();
        let err = unsafe {
            AXUIElementSetMessagingTimeout(el.0, ANSWER_S);
            AXUIElementCopyMultipleAttributeValues(el.0, self.attrs.as_concrete_TypeRef(), 0, &mut raw)
        };
        if err != 0 || raw.is_null() {
            return None;
        }
        let values: CFArray<*const c_void> = unsafe { CFArray::wrap_under_create_rule(raw) };
        let get = |i: usize| -> Option<CFType> {
            let ptr = *values.get(i as isize)?;
            (!ptr.is_null()).then(|| unsafe { CFType::wrap_under_get_rule(ptr) })
        };
        let text = |i: usize| -> String { get(i).as_ref().and_then(as_text).map(|t| t.chars().take(TEXT_CHARS).collect()).unwrap_or_default() };
        let id = Some(text(4)).filter(|t| !t.is_empty()).unwrap_or_else(|| text(5));
        let node = Node { role: text(0), subrole: text(8), title: text(1), description: text(2), value: text(3), id, classes: text_list(get(6)), ..Node::default() };
        Some((node, element_list(get(7))))
    }
}

/// The call's page inside a browser window.
fn page_of(window: &Element, app: App) -> Option<Element> {
    let mut next: std::collections::VecDeque<(Element, usize)> = [(retained(window), 0)].into();
    let mut looked = 0;
    while let Some((el, depth)) = next.pop_front() {
        looked += 1;
        if looked > 600 {
            return None;
        }
        if copy_attr(el.0, "AXRole").as_ref().and_then(as_text).as_deref() == Some("AXWebArea") {
            if is_page_of(&el, app) {
                return Some(el);
            }
            continue;
        }
        if depth < 20 {
            next.extend(elements(el.0, "AXChildren").into_iter().map(|k| (k, depth + 1)));
        }
    }
    None
}

/// This page is the call site's.
fn is_page_of(page: &Element, app: App) -> bool {
    let url = copy_attr(page.0, "AXURL").and_then(|u| u.downcast::<CFURL>()).map(|u| u.get_string().to_string()).unwrap_or_default();
    url.split('/').nth(2).is_some_and(|host| app.hosts().contains(&host))
}

/// How large an element is on the screen, 0 when it doesn't say.
fn area(el: &Element) -> f32 {
    let Some(value) = copy_attr(el.0, "AXSize") else { return 0.0 };
    let mut size = CGSize::new(0.0, 0.0);
    let read = unsafe {
        CFGetTypeID(value.as_CFTypeRef()) == AXValueGetTypeID()
            && AXValueGetValue(value.as_CFTypeRef() as AXValueRef, kAXValueTypeCGSize, std::ptr::from_mut(&mut size).cast())
    };
    if read { (size.width * size.height) as f32 } else { 0.0 }
}

/// Two references to one element.
fn same(a: &Element, b: &Element) -> bool {
    unsafe { CFEqual(a.0 as CFTypeRef, b.0 as CFTypeRef) != 0 }
}

fn text_list(value: Option<CFType>) -> Vec<String> {
    let Some(value) = value.filter(CFType::instance_of::<CFArray>) else { return Vec::new() };
    let array: CFArray<*const c_void> = unsafe { CFArray::wrap_under_get_rule(value.as_CFTypeRef() as CFArrayRef) };
    array.iter().filter(|p| !p.is_null()).filter_map(|p| as_text(&unsafe { CFType::wrap_under_get_rule(*p) })).collect()
}
