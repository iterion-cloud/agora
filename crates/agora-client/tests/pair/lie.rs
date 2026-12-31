//! What a relay may say that is not so: once, or twice for a refusal.
use crate::common::{self, Grown};
use agora_contract::{
    ids::Number,
    relay::{Kind, Page, Slot},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lie {
    /// The request never reached the relay, which answers this.
    Acknowledged,
    /// Under a number that the host has already passed.
    Misplaced,
    Stale,
    TooLarge,
    Closed,
    /// The relay took the request, and answers this.
    TakenFarAway,
    TakenTooLarge,
    TakenClosed,
    TakenStale,
    /// On a page.
    Payload,
    Device,
    Sort,
    Time,
    Later,
    Last,
    Emptied,
    Phantom,
    /// The first entry of the page is left out, and the others take its place.
    Omitted,
    Swapped,
    /// The last one comes again under the next number.
    Doubled,
}
use Lie::*;
pub const LIES: [Lie; 20] = [
    Misplaced,
    Omitted,
    Swapped,
    Doubled,
    Phantom,
    TakenTooLarge,
    Acknowledged,
    Stale,
    TakenFarAway,
    Payload,
    TakenClosed,
    Last,
    Device,
    TooLarge,
    Emptied,
    Closed,
    TakenStale,
    Sort,
    Time,
    Later,
];
impl Lie {
    pub fn is_on_a_page(self) -> bool {
        !matches!(self, Acknowledged | Misplaced | Stale | TooLarge | Closed)
            && !self.is_after_the_fact()
    }
    pub fn is_after_the_fact(self) -> bool {
        matches!(self, TakenFarAway | TakenTooLarge | TakenClosed | TakenStale)
    }
    /// The answer to a request to write, when the log ends at `last` before it.
    pub fn answer(self, last: u64) -> (u16, String) {
        let refusal = |code, more: &str| format!(r#"{{"error_code":"{code}","error":""{more}}}"#);
        match self {
            Misplaced => (200, r#"{"number":1,"time":1}"#.to_owned()),
            Acknowledged => (200, format!(r#"{{"number":{},"time":1}}"#, last + 1)),
            TakenFarAway => (200, format!(r#"{{"number":{},"time":1}}"#, last + 3)),
            TooLarge | TakenTooLarge => {
                (413, refusal("entry_too_large", r#","setting":"entry_bytes""#))
            }
            Closed | TakenClosed => (409, refusal("log_closed", "")),
            _ => (409, refusal("stale_note", &format!(r#","last_change":{}"#, last + 1))),
        }
    }
    pub fn twist(self, g: &Grown, page: &mut Page) {
        if matches!(self, Omitted | Swapped) {
            let from = page.entries[0].number().get();
            if self == Swapped {
                page.entries.reverse();
            } else {
                page.entries.remove(0);
                page.last = number(page.last.get() - 1);
            }
            for (slot, n) in page.entries.iter_mut().zip(from..) {
                let Slot::Entry(entry) = slot else { unreachable!() };
                entry.number = common::at(n);
            }
            return;
        }
        let slot = page.entries.last_mut().unwrap();
        let Slot::Entry(entry) = slot else { unreachable!() };
        match self {
            Payload => entry.payload = vec![1].try_into().unwrap(),
            Device => {
                let (admin, member) = (&g.admin.id, &g.member.id);
                entry.device = if entry.device == *admin { member } else { admin }.clone();
            }
            Sort if entry.kind == Kind::Note => entry.kind = Kind::Change,
            Sort => entry.kind = Kind::Note,
            Time => entry.time = 1u8.into(),
            Later => entry.time = number(entry.time.get() + 90 * 24 * 3600),
            Last => page.last = number(page.last.get() + 2),
            Emptied => *slot = Slot::Emptied(entry.number),
            _ => {
                let mut more = entry.clone();
                more.number = common::at(entry.number.get() + 1);
                if self == Phantom {
                    more.request = common::request();
                    more.payload = vec![1].try_into().unwrap();
                }
                page.last = more.number.into();
                page.entries.push(Slot::Entry(more));
            }
        }
    }
}
fn number(n: u64) -> Number {
    n.try_into().unwrap()
}
