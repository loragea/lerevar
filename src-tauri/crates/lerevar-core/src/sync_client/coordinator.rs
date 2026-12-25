use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub struct SyncCoordinator {
    active: Mutex<Option<ActiveSync>>,
}

struct ActiveSync {
    pub instance_id: String,
    pub cancel: Arc<AtomicBool>,
}

impl SyncCoordinator {
    pub fn new() -> Self {
        Self {
            active: Mutex::new(None),
        }
    }

    pub fn begin(&self, instance_id: &str) -> Result<Arc<AtomicBool>, String> {
        let mut guard = self
            .active
            .lock()
            .map_err(|_| "Sync coordinator lock poisoned".to_string())?;

        if let Some(active) = guard.as_ref() {
            if active.instance_id != instance_id {
                return Err(format!(
                    "Another instance is already syncing ({})",
                    active.instance_id
                ));
            }
            active.cancel.store(true, Ordering::Relaxed);
        }

        let cancel = Arc::new(AtomicBool::new(false));
        *guard = Some(ActiveSync {
            instance_id: instance_id.to_string(),
            cancel: cancel.clone(),
        });
        Ok(cancel)
    }

    /// Ends what [`Self::begin`] gave `cancel` for. A sync that another one of the same
    /// instance has replaced leaves that one alone, so that it can still be cancelled.
    pub fn finish(&self, cancel: &Arc<AtomicBool>) {
        if let Ok(mut guard) = self.active.lock() {
            if guard
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(&active.cancel, cancel))
            {
                *guard = None;
            }
        }
    }

    pub fn cancel(&self, instance_id: &str) -> bool {
        let guard = match self.active.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        if let Some(active) = guard.as_ref() {
            if active.instance_id == instance_id {
                active.cancel.store(true, Ordering::Relaxed);
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sync_that_took_the_place_of_another_can_be_cancelled() {
        let coordinator = SyncCoordinator::new();
        let first = coordinator.begin("a").unwrap();
        let second = coordinator.begin("a").unwrap();
        assert!(first.load(Ordering::Relaxed));
        coordinator.finish(&first);

        assert!(coordinator.cancel("a"));
        assert!(second.load(Ordering::Relaxed));
        coordinator.finish(&second);
        assert!(!coordinator.cancel("a"));
    }
}
