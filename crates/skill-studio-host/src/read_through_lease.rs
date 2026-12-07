//! Leases for a schema 2 read (docs/spec-agent-surface.md, rule 7 and
//! "Answer shape"): a read waits for a running change as long as the
//! scope's read wait (2 s by default), then reads anyway and answers
//! `partial: true` with [`BUSY_READ_NOTE`], instead of failing with
//! `scope_busy`. An agent that reads while it or the desktop writes gets an
//! answer it can act on, with a warning that it may show the change half
//! done.
//!
//! Shared leases open the lock files that exist and create none, so a read
//! on a home Skill Studio never wrote to leaves it as it was. Writes keep
//! the inner provider's exclusive leases unchanged.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::lease::FileLease;

use skill_studio_core::ports::{LeaseHandle, LeaseKey, LeaseMode, LeaseProvider};
use skill_studio_core::{CoreError, ErrorCode};

/// The note a read answers with after it read past a held lease.
pub const BUSY_READ_NOTE: &str =
    "A change was running while this was read, so the answer may show it half done. Read again to see the result.";

/// Wraps a provider: a shared lease that is still busy after the wait is
/// granted without a lock, and [`ReadThroughLeases::met_busy`] turns true.
pub struct ReadThroughLeases {
    inner: Arc<dyn LeaseProvider>,
    shared: FileLease,
    met_busy: AtomicBool,
}

impl ReadThroughLeases {
    /// Wraps `inner` for writes; reads take shared leases on the lock files
    /// under `lease_root`.
    pub fn new(inner: Arc<dyn LeaseProvider>, lease_root: PathBuf) -> Self {
        Self {
            inner,
            shared: FileLease::read_only(lease_root),
            met_busy: AtomicBool::new(false),
        }
    }

    /// True once a read went past a held lease.
    pub fn met_busy(&self) -> bool {
        self.met_busy.load(Ordering::Acquire)
    }
}

struct Unlocked {
    keys: Vec<LeaseKey>,
}

impl LeaseHandle for Unlocked {
    fn keys(&self) -> &[LeaseKey] {
        &self.keys
    }

    fn mode(&self) -> LeaseMode {
        LeaseMode::Shared
    }
}

impl LeaseProvider for ReadThroughLeases {
    fn acquire(
        &self,
        keys: &[LeaseKey],
        mode: LeaseMode,
        wait: Duration,
    ) -> Result<Box<dyn LeaseHandle>, CoreError> {
        if mode != LeaseMode::Shared {
            return self.inner.acquire(keys, mode, wait);
        }
        // One wait per read: after the first busy root, later roots do not
        // wait again.
        let wait = if self.met_busy() {
            Duration::ZERO
        } else {
            wait
        };
        match self.shared.acquire(keys, mode, wait) {
            Err(error) if error.code == ErrorCode::ScopeBusy => {
                self.met_busy.store(true, Ordering::Release);
                Ok(Box::new(Unlocked {
                    keys: keys.to_vec(),
                }))
            }
            other => other,
        }
    }
}

/// Leases for a dry run (#952): every lease, exclusive included, is a
/// shared lease on the lock files that exist. A dry run waits for a running
/// change as a write does, blocks no other reader, and creates no lock file.
pub struct DryRunLeases {
    shared: FileLease,
}

impl DryRunLeases {
    /// Shares the lock files under `lease_root`.
    pub fn new(lease_root: PathBuf) -> Self {
        Self {
            shared: FileLease::read_only(lease_root),
        }
    }
}

struct DryRunHandle {
    inner: Box<dyn LeaseHandle>,
    mode: LeaseMode,
}

impl LeaseHandle for DryRunHandle {
    fn keys(&self) -> &[LeaseKey] {
        self.inner.keys()
    }

    fn mode(&self) -> LeaseMode {
        self.mode
    }
}

impl LeaseProvider for DryRunLeases {
    fn acquire(
        &self,
        keys: &[LeaseKey],
        mode: LeaseMode,
        wait: Duration,
    ) -> Result<Box<dyn LeaseHandle>, CoreError> {
        let inner = self.shared.acquire(keys, LeaseMode::Shared, wait)?;
        Ok(Box::new(DryRunHandle { inner, mode }))
    }
}
