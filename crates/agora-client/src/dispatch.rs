//! A host may have many more devices to read for than writers to run.
use std::collections::VecDeque;

/// Bounded, in-memory work shared by devices. Each device takes its own
/// oldest item when ready. A device busy reading holds no writer.
///
/// Use a key that identifies the device in its profile. Keep the work
/// recoverable at the host until the client settles it. A place here
/// grants no permission to send. Monitor the age of queued work and
/// give each ready device a turn. Release the host's queue lock before
/// calling the client, and finish each assignment exactly once.
pub struct Dispatch<K, T> {
    capacity: usize,
    writers: usize,
    queue: VecDeque<(K, T)>,
    active: Vec<K>,
}

impl<K: Eq, T> Dispatch<K, T> {
    /// Up to `capacity` items waiting and `writers` being handled, at most
    /// one at a time per device. A zero limit disables admission.
    pub fn new(capacity: usize, writers: usize) -> Self {
        Self { capacity, writers, queue: VecDeque::new(), active: Vec::new() }
    }

    /// Waiting items only.
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// Writers may still be active when the queue is empty.
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn active(&self) -> usize {
        self.active.len()
    }

    /// Keep a refused item at the source, ahead of later work for that device.
    pub fn push(&mut self, device: K, item: T) -> Result<(), (K, T)> {
        if self.queue.len() == self.capacity || self.writers == 0 {
            return Err((device, item));
        }
        self.queue.push_back((device, item));
        Ok(())
    }

    /// Inspect the device's oldest waiting item before claiming a writer.
    pub fn front(&self, device: &K) -> Option<&T> {
        self.queue.iter().find(|(key, _)| key == device).map(|(_, item)| item)
    }

    /// Called by a ready device. It can pass a busy peer without moving
    /// that peer's items. No assignment is made until this call succeeds.
    pub fn take(&mut self, device: &K) -> Option<T> {
        if self.active.len() == self.writers || self.active.contains(device) {
            return None;
        }
        let index = self.queue.iter().position(|(key, _)| key == device)?;
        let (key, item) = self.queue.remove(index)?;
        self.active.push(key);
        Some(item)
    }

    fn release(&mut self, device: &K) -> Option<K> {
        let index = self.active.iter().position(|key| key == device)?;
        Some(self.active.swap_remove(index))
    }

    /// Return the writer. False if this device has no assignment.
    pub fn finish(&mut self, device: &K) -> bool {
        self.release(device).is_some()
    }

    /// If the client could not take the work, put that item back ahead of
    /// later work for this device and return the writer. Only do this before
    /// creating a durable request. If the queue filled meanwhile or there is
    /// no assignment, return the item and leave all assignments unchanged.
    /// On a full queue keep making progress with this assignment. Waiting
    /// for space could block all writers. Do not let a later item pass it.
    pub fn defer(&mut self, device: &K, item: T) -> Result<(), T> {
        if self.queue.len() == self.capacity {
            return Err(item);
        }
        let Some(key) = self.release(device) else { return Err(item) };
        let index = self.queue.iter().position(|(k, _)| k == device).unwrap_or(self.queue.len());
        self.queue.insert(index, (key, item));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_keeps_its_place_without_holding_a_writer() {
        let mut jobs = Dispatch::new(3, 1);
        jobs.push(1, "first").unwrap();
        jobs.push(1, "second").unwrap();
        jobs.push(2, "ready").unwrap();
        assert_eq!(jobs.front(&1), Some(&"first"));
        assert_eq!(jobs.active(), 0);
        assert_eq!(jobs.take(&2), Some("ready"));
        jobs.push(3, "later").unwrap();
        assert_eq!(jobs.take(&1), None);
        assert!(jobs.finish(&2));
        assert_eq!(jobs.take(&1), Some("first"));
        assert!(jobs.finish(&1));
        assert_eq!(jobs.take(&1), Some("second"));
        assert!(jobs.finish(&1));
        assert_eq!(jobs.take(&3), Some("later"));
        assert!(jobs.is_empty());
        assert_eq!(jobs.active(), 1);
    }

    #[test]
    fn independent_bounds_and_one_assignment_per_device() {
        let mut jobs = Dispatch::new(8, 16);
        for key in 0..16 {
            jobs.push(key, key).unwrap();
            assert_eq!(jobs.take(&key), Some(key));
        }
        for key in 0..8 {
            jobs.push(key, key + 16).unwrap();
        }
        assert_eq!(jobs.push(16, 24), Err((16, 24)));
        assert_eq!((jobs.active(), jobs.len()), (16, 8));
        assert!(jobs.finish(&15));
        assert!(!jobs.finish(&15));
        assert_eq!(jobs.take(&0), None);
        assert_eq!((jobs.active(), jobs.len()), (15, 8));
        assert!(jobs.finish(&0));
        assert_eq!(jobs.take(&0), Some(16));
        assert_eq!((jobs.active(), jobs.len()), (15, 7));
    }

    #[test]
    fn a_retry_stays_ahead_of_newer_work_even_when_the_queue_refills() {
        #[derive(Debug, PartialEq)]
        struct Item(u32);
        let mut jobs = Dispatch::new(2, 2);
        jobs.push(1, Item(10)).unwrap();
        jobs.push(2, Item(20)).unwrap();
        let first = jobs.take(&1).unwrap();
        jobs.push(1, Item(11)).unwrap();
        let first = jobs.defer(&1, first).unwrap_err();
        assert_eq!(first, Item(10));
        assert_eq!(jobs.take(&1), None);
        assert_eq!(jobs.active(), 1);
        assert_eq!(jobs.take(&2), Some(Item(20)));
        jobs.defer(&1, first).unwrap();
        assert_eq!((jobs.active(), jobs.len()), (1, 2));
        assert_eq!(jobs.take(&1), Some(Item(10)));
        assert!(jobs.finish(&1));
        assert_eq!(jobs.defer(&1, Item(12)), Err(Item(12)));
        assert_eq!(jobs.take(&1), Some(Item(11)));
        assert!(jobs.is_empty());
    }

    #[test]
    fn the_only_writer_can_retry_without_waiting_for_queue_space() {
        let mut jobs = Dispatch::new(1, 1);
        jobs.push(1, "first").unwrap();
        let item = jobs.take(&1).unwrap();
        jobs.push(1, "second").unwrap();
        let retry = jobs.defer(&1, item).unwrap_err();
        assert_eq!(jobs.take(&1), None);
        // Retry the item directly under the original assignment.
        assert_eq!(retry, "first");
        assert!(jobs.finish(&1));
        assert_eq!(jobs.take(&1), Some("second"));
        assert!(jobs.finish(&1));
    }

    #[test]
    fn disabled_dispatch_returns_the_item() {
        for (capacity, writers) in [(0, 1), (1, 0)] {
            let mut jobs = Dispatch::new(capacity, writers);
            assert_eq!(jobs.push(3, 7), Err((3, 7)));
            assert_eq!(jobs.take(&3), None);
            assert_eq!(jobs.active(), 0);
        }
    }
}
