//! Reading the calendar for meetings about to start.
//!
//! On macOS this is EventKit, the store the Calendar app shows: every account added under
//! Internet Accounts (iCloud, Google, Exchange) is in it. Events are read and never written.
//! Elsewhere there is no calendar to read yet and every call says so.

use workmate_core::meeting::Event;

/// Whether the calendar may be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Granted,
    /// The user has not been asked yet: [`request`] asks.
    NotAsked,
    /// The user said no, or a policy forbids it. Only System Settings changes that.
    Denied,
    /// Not on this system, or not from this build: macOS only lets an app that says why it
    /// wants the calendar (the bundled Workmate) ask for it.
    Unavailable,
}

pub fn access() -> Access {
    imp::access()
}

/// Asks the user for the calendar. Returns at once; [`access`] changes when they answer.
pub fn request() {
    imp::request()
}

/// Meetings between the two times (milliseconds since 1970): events with a link to join or
/// other people invited, leaving out all-day events, cancelled ones and ones the user declined.
/// Empty unless access is [`Access::Granted`].
pub fn events(from_ms: i64, to_ms: i64) -> Vec<Event> {
    imp::events(from_ms, to_ms)
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::*;

    pub fn access() -> Access {
        Access::Unavailable
    }

    pub fn request() {}

    pub fn events(_: i64, _: i64) -> Vec<Event> {
        Vec::new()
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::Bool;
    use objc2::{msg_send, sel};
    use objc2_event_kit::{EKAuthorizationStatus, EKEntityType, EKEvent, EKEventStatus, EKEventStore, EKParticipantStatus};
    use objc2_foundation::{NSArray, NSBundle, NSDate, NSError, NSObjectProtocol, NSString};

    use super::*;

    /// macOS ends a program that touches the calendar without having said why in its
    /// Info.plist. A bare binary run from a terminal has not; the bundled app has.
    fn declared() -> bool {
        let bundle = NSBundle::mainBundle();
        ["NSCalendarsFullAccessUsageDescription", "NSCalendarsUsageDescription"].iter().any(|key| bundle.objectForInfoDictionaryKey(&NSString::from_str(key)).is_some())
    }

    pub fn access() -> Access {
        if !declared() {
            return Access::Unavailable;
        }
        // SAFETY: a class method that takes a plain enum.
        let status = unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Event) };
        if status == EKAuthorizationStatus::FullAccess {
            Access::Granted
        } else if status == EKAuthorizationStatus::NotDetermined {
            Access::NotAsked
        } else {
            Access::Denied
        }
    }

    pub fn request() {
        if access() != Access::NotAsked {
            return;
        }
        // SAFETY: the store is kept alive by the block until the user has answered, and the
        // block by EventKit until it has been called.
        unsafe {
            let store = EKEventStore::new();
            let keep = store.clone();
            let answered = RcBlock::new(move |_granted: Bool, _error: *mut NSError| {
                let _ = &keep;
            });
            if store.respondsToSelector(sel!(requestFullAccessToEventsWithCompletion:)) {
                store.requestFullAccessToEventsWithCompletion(RcBlock::as_ptr(&answered));
            } else {
                // Before macOS 14 there was one kind of access.
                let _: () = msg_send![&store, requestAccessToEntityType: EKEntityType::Event, completion: RcBlock::as_ptr(&answered)];
            }
        }
    }

    pub fn events(from_ms: i64, to_ms: i64) -> Vec<Event> {
        if access() != Access::Granted {
            return Vec::new();
        }
        let date = |ms: i64| NSDate::dateWithTimeIntervalSince1970(ms as f64 / 1000.0);
        let mut meetings = Vec::new();
        // SAFETY: the predicate comes from the store it is given to, as EventKit requires, and
        // everything read from an event is read while the store that owns it is alive.
        unsafe {
            let store = EKEventStore::new();
            let predicate = store.predicateForEventsWithStartDate_endDate_calendars(&date(from_ms), &date(to_ms), None);
            // The header allows nil here, which the typed binding does not.
            let found: Option<Retained<NSArray<EKEvent>>> = msg_send![&store, eventsMatchingPredicate: &*predicate];
            for event in found.iter().flat_map(|found| found.iter()) {
                if event.isAllDay() || event.status() == EKEventStatus::Canceled {
                    continue;
                }
                let attendees = event.attendees();
                let declined = attendees.iter().flat_map(|all| all.iter()).any(|a| a.isCurrentUser() && a.participantStatus() == EKParticipantStatus::Declined);
                if declined {
                    continue;
                }
                let text = [event.URL().and_then(|url| url.absoluteString()), event.location(), event.notes()].into_iter().flatten().map(|s| s.to_string()).collect::<Vec<_>>().join("\n");
                let url = workmate_core::meeting::join_url(&text);
                if url.is_none() && !event.hasAttendees() {
                    continue;
                }
                let ms = |date: Retained<NSDate>| (date.timeIntervalSince1970() * 1000.0) as i64;
                let id = event.eventIdentifier().map(|id| id.to_string()).unwrap_or_default();
                let title = event.title().to_string();
                meetings.push(Event { id, title: if title.trim().is_empty() { "Meeting".into() } else { title }, start_ms: ms(event.startDate()), end_ms: ms(event.endDate()), url });
            }
        }
        meetings.sort_by_key(|e| e.start_ms);
        meetings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A test binary has no Info.plist, so it must hold back, not be ended by macOS.
    #[test]
    fn the_calendar_is_left_alone_without_a_stated_reason() {
        if cfg!(target_os = "macos") {
            assert_eq!(access(), Access::Unavailable);
        }
        request();
        assert!(events(0, i64::MAX / 2).is_empty());
    }
}
