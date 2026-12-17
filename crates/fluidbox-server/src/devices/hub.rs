//! The in-memory rendezvous between a dispatched operation and a device's
//! long-poll. Replica-local by design in M0 — see the module doc.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::Utc;
use fluidbox_core::device::{DeviceOperation, DeviceResult};
use tokio::sync::{oneshot, Notify};
use uuid::Uuid;

/// How an operation settled, as seen by the dispatcher waiting on it.
#[derive(Debug)]
pub(super) enum Delivery {
    /// The device answered.
    Answered(DeviceResult),
    /// Resolved while still PENDING (never leased): positive proof of no-send.
    NeverSent(&'static str),
    /// Dropped while IN FLIGHT (leased, unanswered): outcome unknown.
    Abandoned(&'static str),
}

struct Pending {
    op: DeviceOperation,
    tx: oneshot::Sender<Delivery>,
}

/// One device's queue. Keyed by connection id in [`DeviceHub`].
#[derive(Default)]
struct Slot {
    pending: VecDeque<Pending>,
    inflight: HashMap<Uuid, oneshot::Sender<Delivery>>,
    /// Wakes a parked poller. Identity (`Arc::ptr_eq`) also tells a woken
    /// poller whether its slot was torn down by [`DeviceHub::disconnect`].
    notify: Arc<Notify>,
    parked: usize,
}

impl Slot {
    fn idle(&self) -> bool {
        self.pending.is_empty() && self.inflight.is_empty() && self.parked == 0
    }
}

/// The in-memory device rendezvous (one per replica — see the module doc).
/// `std::sync::Mutex`, never held across an await.
pub struct DeviceHub {
    /// `FLUIDBOX_DEVICES=1` at boot. Off ⇒ the device plane answers 404,
    /// enrollment is refused, and dispatch to a device is `NeverSent`.
    pub enabled: bool,
    slots: Mutex<HashMap<Uuid, Slot>>,
}

impl DeviceHub {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            slots: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Slot>> {
        // A panic while holding this lock leaves plain queues, never a torn
        // invariant worth refusing all device traffic over.
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Drop the slot when nothing is queued, in flight or parked, so the map is
    /// bounded by live work, not by every device that ever polled.
    fn gc(map: &mut HashMap<Uuid, Slot>, device_id: Uuid) {
        if map.get(&device_id).is_some_and(Slot::idle) {
            map.remove(&device_id);
        }
    }

    /// Enqueue `op` for its device (FIFO) and wake one parked poller.
    pub(super) fn submit(&self, op: DeviceOperation) -> oneshot::Receiver<Delivery> {
        let (tx, rx) = oneshot::channel();
        let mut map = self.lock();
        let slot = map.entry(op.device_id).or_default();
        slot.pending.push_back(Pending { op, tx });
        slot.notify.notify_one();
        rx
    }

    /// Take the oldest live pending op (moving it in flight), or — when there is
    /// none and `park` is set — register as a parked poller. Ops already past
    /// `expires_at` are skipped and resolved as never-sent.
    fn take_or_park(
        &self,
        device_id: Uuid,
        park: bool,
    ) -> Result<DeviceOperation, Option<Arc<Notify>>> {
        let mut map = self.lock();
        let slot = map.entry(device_id).or_default();
        let now = Utc::now();
        while let Some(p) = slot.pending.pop_front() {
            if p.op.expires_at <= now {
                let _ = p.tx.send(Delivery::NeverSent(
                    "the operation expired before the device polled for it",
                ));
                continue;
            }
            let op = p.op;
            slot.inflight.insert(op.operation_id, p.tx);
            if !slot.pending.is_empty() {
                // Chain the wake: a stored permit covers only one op.
                slot.notify.notify_one();
            }
            return Ok(op);
        }
        if park {
            slot.parked += 1;
            return Err(Some(slot.notify.clone()));
        }
        Self::gc(&mut map, device_id);
        Err(None)
    }

    /// Long-poll for this device's next operation, parking up to `hold`. `None`
    /// on timeout or when the device is disconnected while parked.
    pub async fn lease(&self, device_id: Uuid, hold: Duration) -> Option<DeviceOperation> {
        let deadline = tokio::time::Instant::now() + hold;
        loop {
            let park = tokio::time::Instant::now() < deadline;
            let notify = match self.take_or_park(device_id, park) {
                Ok(op) => return Some(op),
                Err(None) => return None,
                Err(Some(n)) => n,
            };
            let mut parked = Parked {
                hub: self,
                device_id,
                notify: notify.clone(),
                active: true,
            };
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            // Re-check after registering, so a submit or disconnect between the
            // unlock above and the registration is never missed.
            let ready = match self.lock().get(&device_id) {
                Some(s) if Arc::ptr_eq(&s.notify, &notify) => !s.pending.is_empty(),
                _ => true,
            };
            if !ready {
                let _ = tokio::time::timeout_at(deadline, notified).await;
            }
            if !parked.unpark() {
                return None; // disconnected while parked
            }
        }
    }

    /// Remove `op_id` iff it is still PENDING (never leased). `true` is the
    /// atomic positive proof that the device never received it.
    pub fn withdraw(&self, device_id: Uuid, op_id: Uuid) -> bool {
        let mut map = self.lock();
        let Some(slot) = map.get_mut(&device_id) else {
            return false;
        };
        let before = slot.pending.len();
        slot.pending.retain(|p| p.op.operation_id != op_id);
        let removed = slot.pending.len() != before;
        Self::gc(&mut map, device_id);
        removed
    }

    /// Deliver a device's result. `true` iff `op_id` is in flight for THIS
    /// device and the dispatcher was still waiting; anything else (another
    /// device's op, an unknown or late op) changes nothing.
    pub fn complete(&self, device_id: Uuid, op_id: Uuid, result: DeviceResult) -> bool {
        let mut map = self.lock();
        let Some(tx) = map
            .get_mut(&device_id)
            .and_then(|s| s.inflight.remove(&op_id))
        else {
            return false;
        };
        Self::gc(&mut map, device_id);
        tx.send(Delivery::Answered(result)).is_ok()
    }

    /// Drop an in-flight op the dispatcher gave up on (a later result is late).
    pub fn abandon(&self, device_id: Uuid, op_id: Uuid) {
        let mut map = self.lock();
        if let Some(slot) = map.get_mut(&device_id) {
            slot.inflight.remove(&op_id);
        }
        Self::gc(&mut map, device_id);
    }

    /// Tear a device down (revocation): pending ops resolve never-sent, in-flight
    /// ops abandoned, parked pollers wake and return empty, the slot is removed.
    pub fn disconnect(&self, device_id: Uuid) {
        let Some(slot) = self.lock().remove(&device_id) else {
            return;
        };
        for p in slot.pending {
            let _ = p.tx.send(Delivery::NeverSent(
                "the device was revoked before it received the operation",
            ));
        }
        for (_, tx) in slot.inflight {
            let _ = tx.send(Delivery::Abandoned(
                "the device was revoked after it received the operation",
            ));
        }
        slot.notify.notify_waiters();
    }

    /// Remove `op_id` wherever it sits (a dispatcher future dropped mid-wait).
    pub(super) fn forget(&self, device_id: Uuid, op_id: Uuid) {
        let mut map = self.lock();
        if let Some(slot) = map.get_mut(&device_id) {
            slot.pending.retain(|p| p.op.operation_id != op_id);
            slot.inflight.remove(&op_id);
        }
        Self::gc(&mut map, device_id);
    }

    #[cfg(test)]
    pub(super) fn slot_count(&self) -> usize {
        self.lock().len()
    }
}

/// A parked poller's registration; un-parks on drop too (a client that hangs
/// up mid-poll drops the handler future).
struct Parked<'a> {
    hub: &'a DeviceHub,
    device_id: Uuid,
    notify: Arc<Notify>,
    active: bool,
}

impl Parked<'_> {
    /// Un-park (once); `false` if the slot was torn down meanwhile.
    fn unpark(&mut self) -> bool {
        if !std::mem::replace(&mut self.active, false) {
            return false;
        }
        let mut map = self.hub.lock();
        let live = match map.get_mut(&self.device_id) {
            Some(s) if Arc::ptr_eq(&s.notify, &self.notify) => {
                s.parked -= 1;
                true
            }
            _ => false,
        };
        DeviceHub::gc(&mut map, self.device_id);
        live
    }
}

impl Drop for Parked<'_> {
    fn drop(&mut self) {
        self.unpark();
    }
}
