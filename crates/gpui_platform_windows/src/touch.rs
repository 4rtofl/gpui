// Changed by 4rtofl from gpui 0.3.0 (Apache-2.0): see FORK.md.
use std::collections::HashMap;

use gpui::{Pixels, PlatformInput, Point, TouchEvent, TouchId, TouchPhase};
use smallvec::SmallVec;
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, WPARAM},
    Graphics::Gdi::ScreenToClient,
    UI::{
        Input::Pointer::{GetPointerInfo, GetPointerInfoHistory, POINTER_INFO},
        WindowsAndMessaging::{
            POINTER_MESSAGE_FLAG_CANCELED, PT_TOUCH, WM_POINTERCAPTURECHANGED, WM_POINTERDOWN,
            WM_POINTERENTER, WM_POINTERLEAVE, WM_POINTERUP, WM_POINTERUPDATE,
        },
    },
};

use crate::util::{HiLoWord, logical_point};
use crate::window::WindowsWindowInner;

/// Maps Win32 `WM_POINTER*` touchscreen contacts onto GPUI's `TouchEvent` stream.
///
/// Windows recycles 16-bit pointer IDs once a contact ends, whereas GPUI expects
/// each contact to have a distinct [`TouchId`]. Tracking active contacts here also
/// retains the last known logical position for messages like
/// `WM_POINTERCAPTURECHANGED` that carry no coordinates.
#[derive(Default)]
pub(crate) struct TouchTracker {
    next_id: u64,
    active: HashMap<u16, ActiveTouch>,
}

#[derive(Clone, Copy)]
struct ActiveTouch {
    id: TouchId,
    last_position: Point<Pixels>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TouchMessageKind {
    Down,
    Update,
    Up,
    Cancel,
}

#[derive(Clone, Copy, Debug)]
struct TouchSample {
    position: Point<Pixels>,
    predicted_position: Option<Point<Pixels>>,
}

impl TouchTracker {
    fn is_tracked(&self, pointer_id: u16) -> bool {
        self.active.contains_key(&pointer_id)
    }

    fn cancel_stale(&mut self, pointer_id: u16) -> Option<TouchEvent> {
        let stale = self.active.remove(&pointer_id)?;
        Some(TouchEvent {
            id: stale.id,
            phase: TouchPhase::Cancelled,
            position: stale.last_position,
            predicted_position: None,
            force: None,
        })
    }

    fn begin(&mut self, pointer_id: u16, position: Point<Pixels>) -> SmallVec<[TouchEvent; 2]> {
        let mut events = SmallVec::new();
        // If Windows reused a pointer ID whose terminal message was missed, close
        // the stale contact first so GPUI's recognizer does not keep it alive.
        if let Some(cancelled) = self.cancel_stale(pointer_id) {
            events.push(cancelled);
        }
        self.next_id += 1;
        let id = TouchId(self.next_id);
        self.active.insert(
            pointer_id,
            ActiveTouch {
                id,
                last_position: position,
            },
        );
        events.push(TouchEvent {
            id,
            phase: TouchPhase::Started,
            position,
            predicted_position: None,
            force: None,
        });
        events
    }

    fn update(
        &mut self,
        pointer_id: u16,
        position: Point<Pixels>,
        predicted_position: Option<Point<Pixels>>,
    ) -> Option<TouchEvent> {
        let contact = self.active.get_mut(&pointer_id)?;
        contact.last_position = position;
        Some(TouchEvent {
            id: contact.id,
            phase: TouchPhase::Moved,
            position,
            predicted_position,
            force: None,
        })
    }

    fn finish(
        &mut self,
        pointer_id: u16,
        phase: TouchPhase,
        position: Option<Point<Pixels>>,
    ) -> Option<TouchEvent> {
        let contact = self.active.remove(&pointer_id)?;
        Some(TouchEvent {
            id: contact.id,
            phase,
            position: position.unwrap_or(contact.last_position),
            predicted_position: None,
            force: None,
        })
    }
}

/// Translates an oldest-first batch of samples from one pointer message into GPUI
/// touch events. Only the newest `Moved` sample keeps a predicted position.
fn build_touch_events(
    tracker: &mut TouchTracker,
    pointer_id: u16,
    kind: TouchMessageKind,
    samples: &[TouchSample],
) -> SmallVec<[TouchEvent; 4]> {
    let mut events = SmallVec::new();
    match kind {
        TouchMessageKind::Cancel => {
            if let Some(event) = tracker.finish(pointer_id, TouchPhase::Cancelled, None) {
                events.push(event);
            }
        }
        TouchMessageKind::Down => {
            let Some((first, rest)) = samples.split_first() else {
                return events;
            };
            events.extend(tracker.begin(pointer_id, first.position));
            for (index, sample) in rest.iter().enumerate() {
                let predicted = if index + 1 == rest.len() {
                    sample.predicted_position
                } else {
                    None
                };
                if let Some(event) = tracker.update(pointer_id, sample.position, predicted) {
                    events.push(event);
                }
            }
        }
        TouchMessageKind::Update => {
            for (index, sample) in samples.iter().enumerate() {
                let predicted = if index + 1 == samples.len() {
                    sample.predicted_position
                } else {
                    None
                };
                if let Some(event) = tracker.update(pointer_id, sample.position, predicted) {
                    events.push(event);
                }
            }
        }
        TouchMessageKind::Up => {
            if let Some((last, preceding)) = samples.split_last() {
                for sample in preceding {
                    if let Some(event) = tracker.update(pointer_id, sample.position, None) {
                        events.push(event);
                    }
                }
                if let Some(event) =
                    tracker.finish(pointer_id, TouchPhase::Ended, Some(last.position))
                {
                    events.push(event);
                }
            } else if let Some(event) = tracker.finish(pointer_id, TouchPhase::Ended, None) {
                events.push(event);
            }
        }
    }
    events
}

fn collect_pointer_history(pointer_id: u32, latest: &POINTER_INFO) -> SmallVec<[POINTER_INFO; 8]> {
    if latest.historyCount <= 1 {
        return SmallVec::from_slice(&[*latest]);
    }
    let mut count = latest.historyCount;
    let mut history: SmallVec<[POINTER_INFO; 8]> =
        smallvec::smallvec![POINTER_INFO::default(); count as usize];
    // SAFETY: `history` is initialized with `count` entries. On a smaller buffer,
    // `GetPointerInfoHistory` writes up to the provided capacity and sets `count`
    // to the total available count, so `truncate` (never `set_len`) keeps the
    // slice within initialized bounds.
    let result =
        unsafe { GetPointerInfoHistory(pointer_id, &mut count, Some(history.as_mut_ptr())) };
    if result.is_ok() && count > 0 {
        history.truncate(count as usize);
        // Win32 returns coalesced history newest-first; GPUI consumes oldest-first.
        history.reverse();
        history
    } else {
        SmallVec::from_slice(&[*latest])
    }
}

fn screen_to_logical(hwnd: HWND, mut screen_pt: POINT, scale_factor: f32) -> Option<Point<Pixels>> {
    // SAFETY: `hwnd` is the window receiving the pointer message and `screen_pt` is a writable local.
    unsafe { ScreenToClient(hwnd, &mut screen_pt) }
        .as_bool()
        .then(|| logical_point(screen_pt.x as f32, screen_pt.y as f32, scale_factor))
}

impl WindowsWindowInner {
    fn dispatch_touch_event(&self, event: TouchEvent) {
        if let Some(mut func) = self.state.callbacks.input.take() {
            func(PlatformInput::Touch(event));
            self.state.callbacks.input.set(Some(func));
        }
    }

    pub(crate) fn handle_pointer_msg(
        &self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<isize> {
        let pointer_id = wparam.loword();
        let mut info = POINTER_INFO::default();
        // SAFETY: `info` is a writable local for the duration of this call.
        let has_info = unsafe { GetPointerInfo(u32::from(pointer_id), &mut info) }.is_ok();

        if has_info && info.pointerType != PT_TOUCH {
            // If Windows reused a pointer ID whose touch termination was missed
            // for a non-touch device (pen, mouse, touchpad), cancel the stale
            // touch and let default handling process the new device's message.
            let stale = self
                .state
                .touch_tracker
                .borrow_mut()
                .cancel_stale(pointer_id);
            if let Some(event) = stale {
                self.dispatch_touch_event(event);
            }
            return None;
        }

        if !has_info && !self.state.touch_tracker.borrow().is_tracked(pointer_id) {
            return None;
        }

        if msg == WM_POINTERENTER {
            return Some(0);
        }

        let canceled = (u32::from(wparam.hiword()) & POINTER_MESSAGE_FLAG_CANCELED) != 0;
        let kind = if canceled {
            TouchMessageKind::Cancel
        } else {
            match msg {
                WM_POINTERDOWN => TouchMessageKind::Down,
                WM_POINTERUPDATE => TouchMessageKind::Update,
                WM_POINTERUP => TouchMessageKind::Up,
                WM_POINTERCAPTURECHANGED | WM_POINTERLEAVE => TouchMessageKind::Cancel,
                _ => return Some(0),
            }
        };

        let scale_factor = self.state.scale_factor.get();
        let samples: SmallVec<[TouchSample; 8]> = if kind == TouchMessageKind::Cancel {
            SmallVec::new()
        } else if has_info {
            let history = collect_pointer_history(u32::from(pointer_id), &info);
            history
                .iter()
                .filter_map(|entry| {
                    let position = screen_to_logical(hwnd, entry.ptPixelLocationRaw, scale_factor)?;
                    let predicted_position = if entry.ptPixelLocation != entry.ptPixelLocationRaw {
                        screen_to_logical(hwnd, entry.ptPixelLocation, scale_factor)
                    } else {
                        None
                    };
                    Some(TouchSample {
                        position,
                        predicted_position,
                    })
                })
                .collect()
        } else {
            let screen_pt = POINT {
                x: lparam.signed_loword().into(),
                y: lparam.signed_hiword().into(),
            };
            screen_to_logical(hwnd, screen_pt, scale_factor)
                .map(|position| TouchSample {
                    position,
                    predicted_position: None,
                })
                .into_iter()
                .collect()
        };

        let events = {
            let mut tracker = self.state.touch_tracker.borrow_mut();
            build_touch_events(&mut tracker, pointer_id, kind, &samples)
        };

        for event in events {
            self.dispatch_touch_event(event);
        }

        // Consume handled touch pointer messages so `DefWindowProcW` does not promote
        // them into duplicate compatibility mouse input.
        Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px};

    fn sample(x: f32, y: f32) -> TouchSample {
        TouchSample {
            position: point(px(x), px(y)),
            predicted_position: None,
        }
    }

    #[test]
    fn contact_lifecycle_and_reused_pointer_ids() {
        let mut tracker = TouchTracker::default();

        let down = build_touch_events(
            &mut tracker,
            10,
            TouchMessageKind::Down,
            &[sample(10., 20.)],
        );
        assert_eq!(down.len(), 1);
        assert_eq!(down[0].phase, TouchPhase::Started);
        assert_eq!(down[0].position, point(px(10.), px(20.)));
        let first_id = down[0].id;

        let moved = build_touch_events(
            &mut tracker,
            10,
            TouchMessageKind::Update,
            &[sample(12., 40.)],
        );
        assert_eq!(moved.len(), 1);
        assert_eq!((moved[0].id, moved[0].phase), (first_id, TouchPhase::Moved));

        let up = build_touch_events(&mut tracker, 10, TouchMessageKind::Up, &[sample(12., 50.)]);
        assert_eq!(up.len(), 1);
        assert_eq!((up[0].id, up[0].phase), (first_id, TouchPhase::Ended));

        assert!(
            build_touch_events(
                &mut tracker,
                10,
                TouchMessageKind::Update,
                &[sample(12., 60.)]
            )
            .is_empty()
        );
        assert!(build_touch_events(&mut tracker, 10, TouchMessageKind::Cancel, &[]).is_empty());

        let next = build_touch_events(&mut tracker, 10, TouchMessageKind::Down, &[sample(1., 2.)]);
        assert_eq!(next.len(), 1);
        assert_ne!(next[0].id, first_id);
        assert_eq!(next[0].phase, TouchPhase::Started);
    }

    #[test]
    fn coalesced_history_replays_oldest_first_and_predicts_only_latest() {
        let mut tracker = TouchTracker::default();

        let down = build_touch_events(
            &mut tracker,
            3,
            TouchMessageKind::Down,
            &[sample(100., 200.)],
        );
        let id = down[0].id;

        let updates = build_touch_events(
            &mut tracker,
            3,
            TouchMessageKind::Update,
            &[
                TouchSample {
                    position: point(px(100.), px(190.)),
                    predicted_position: Some(point(px(100.), px(185.))),
                },
                TouchSample {
                    position: point(px(100.), px(175.)),
                    predicted_position: Some(point(px(100.), px(168.))),
                },
            ],
        );
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0].id, id);
        assert_eq!(updates[0].position, point(px(100.), px(190.)));
        assert_eq!(updates[0].predicted_position, None);

        assert_eq!(updates[1].id, id);
        assert_eq!(updates[1].position, point(px(100.), px(175.)));
        assert_eq!(
            updates[1].predicted_position,
            Some(point(px(100.), px(168.)))
        );

        let up = build_touch_events(
            &mut tracker,
            3,
            TouchMessageKind::Up,
            &[sample(100., 160.), sample(100., 150.)],
        );
        assert_eq!(up.len(), 2);
        assert_eq!(
            (up[0].phase, up[0].position),
            (TouchPhase::Moved, point(px(100.), px(160.)))
        );
        assert_eq!(
            (up[1].phase, up[1].position),
            (TouchPhase::Ended, point(px(100.), px(150.)))
        );
    }

    #[test]
    fn cancel_uses_last_position_without_affecting_other_contacts() {
        let mut tracker = TouchTracker::default();
        let first =
            build_touch_events(&mut tracker, 1, TouchMessageKind::Down, &[sample(20., 30.)]);
        let second =
            build_touch_events(&mut tracker, 2, TouchMessageKind::Down, &[sample(80., 90.)]);
        build_touch_events(
            &mut tracker,
            1,
            TouchMessageKind::Update,
            &[sample(25., 60.)],
        );

        let cancelled = build_touch_events(&mut tracker, 1, TouchMessageKind::Cancel, &[]);
        assert_eq!(cancelled.len(), 1);
        assert_eq!(cancelled[0].id, first[0].id);
        assert_eq!(cancelled[0].phase, TouchPhase::Cancelled);
        assert_eq!(cancelled[0].position, point(px(25.), px(60.)));

        let ended = build_touch_events(&mut tracker, 2, TouchMessageKind::Up, &[]);
        assert_eq!(ended.len(), 1);
        assert_eq!(ended[0].id, second[0].id);
        assert_eq!(ended[0].phase, TouchPhase::Ended);
        assert_eq!(ended[0].position, point(px(80.), px(90.)));
    }

    #[test]
    fn duplicate_down_and_non_touch_reuse_cancel_stale_contact() {
        let mut tracker = TouchTracker::default();
        let first =
            build_touch_events(&mut tracker, 4, TouchMessageKind::Down, &[sample(10., 10.)]);
        let second =
            build_touch_events(&mut tracker, 4, TouchMessageKind::Down, &[sample(50., 60.)]);
        assert_eq!(second.len(), 2);
        assert_eq!(
            (second[0].id, second[0].phase, second[0].position),
            (first[0].id, TouchPhase::Cancelled, point(px(10.), px(10.)))
        );
        assert_ne!(second[1].id, first[0].id);
        assert_eq!(
            (second[1].phase, second[1].position),
            (TouchPhase::Started, point(px(50.), px(60.)))
        );

        let stale = tracker.cancel_stale(4).unwrap();
        assert_eq!(
            (stale.id, stale.phase, stale.position),
            (second[1].id, TouchPhase::Cancelled, point(px(50.), px(60.)))
        );
        assert!(tracker.cancel_stale(4).is_none());
    }
}
