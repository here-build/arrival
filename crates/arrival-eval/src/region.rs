//! `RegionScope` membrane discipline for reverse-crossed / host-yielding invocations.
//!
//! Tracks open/closed state, in-flight reverse re-entry count (`pending`), `out_of_time`
//! exemption, and run disposal so closed-region escapes and incomplete returns fail with
//! typed [`ArrivalError`] variants.

use arrival_core::ArrivalError;

/// Compact handle identifying a [`RegionScope`] inside a [`RegionTable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RegionId(pub u32);

/// Per-invocation membrane lifetime token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegionScope {
    pub id: RegionId,
    /// `false` once the exporting host invocation has returned.
    pub open: bool,
    /// Reverse re-entry calls started and not yet settled.
    pub pending: u32,
    /// Permits callback invocation after the region closes (still bounded by `run_disposed`).
    pub out_of_time: bool,
    /// `true` once the enclosing run context has been disposed.
    pub run_disposed: bool,
}

impl RegionScope {
    pub const fn new(id: RegionId, out_of_time: bool) -> Self {
        Self {
            id,
            open: true,
            pending: 0,
            out_of_time,
            run_disposed: false,
        }
    }
}

/// Table owning all [`RegionScope`]s for an evaluator instance.
#[derive(Debug, Default, Clone)]
pub struct RegionTable {
    scopes: Vec<RegionScope>,
}

impl RegionTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Open a fresh region scope for a host call or reverse-membrane crossing.
    pub fn enter_region(&mut self, out_of_time: bool) -> RegionId {
        let id = RegionId(u32::try_from(self.scopes.len()).expect("RegionTable overflow"));
        self.scopes.push(RegionScope::new(id, out_of_time));
        id
    }

    /// Close a region when its exporting host call returns.
    ///
    /// # Errors
    /// Returns [`ArrivalError::RegionIncompleteError`] if `pending > 0 && !out_of_time`.
    pub fn close_region(&mut self, id: RegionId) -> Result<(), ArrivalError> {
        let scope = self.scope_mut(id).ok_or_else(|| {
            ArrivalError::door_with_code("E-UNKNOWN-REGION", format!("unknown region id {}", id.0))
        })?;
        scope.open = false;
        if scope.pending > 0 && !scope.out_of_time {
            let pending = scope.pending;
            return Err(ArrivalError::RegionIncompleteError {
                message: format!(
                    "region {} closed with {pending} unsettled reverse re-entry call(s)",
                    id.0
                ),
                span: None,
                hint: Some(
                    "await all exported callbacks before the host invocation returns, or mark the callable slot out_of_time: true"
                        .to_string(),
                ),
            });
        }
        Ok(())
    }

    /// Validate whether a reverse callback bound to `id` may re-enter the evaluator.
    ///
    /// # Errors
    /// - [`ArrivalError::RunDisposedError`] if `run_disposed` is `true`.
    /// - [`ArrivalError::RegionEscapeError`] if `!open && !out_of_time`.
    pub fn check_reentry(&self, id: RegionId) -> Result<(), ArrivalError> {
        let scope = self.scope(id).ok_or_else(|| {
            ArrivalError::door_with_code("E-UNKNOWN-REGION", format!("unknown region id {}", id.0))
        })?;
        if scope.run_disposed {
            return Err(ArrivalError::RunDisposedError {
                message: format!(
                    "cannot re-enter callback for region {}: enclosing run has been disposed",
                    id.0
                ),
                span: None,
                hint: Some(
                    "do not retain or invoke reverse-crossed callbacks past the lifetime of their RunContext"
                        .to_string(),
                ),
            });
        }
        if !scope.open && !scope.out_of_time {
            return Err(ArrivalError::RegionEscapeError {
                message: format!(
                    "callback escaped closed region {} (invoked after host call returned)",
                    id.0
                ),
                span: None,
                hint: Some(
                    "invoke callbacks before the host call returns, or declare out_of_time: true on the callable slot"
                        .to_string(),
                ),
            });
        }
        Ok(())
    }

    /// Validate re-entry and increment `pending`.
    pub fn begin_reentry(&mut self, id: RegionId) -> Result<(), ArrivalError> {
        self.check_reentry(id)?;
        let scope = self.scope_mut(id).ok_or_else(|| {
            ArrivalError::door_with_code("E-UNKNOWN-REGION", format!("unknown region id {}", id.0))
        })?;
        scope.pending = scope.pending.checked_add(1).ok_or_else(|| {
            ArrivalError::budget_exceeded(format!("region {} pending counter overflow", id.0))
        })?;
        Ok(())
    }

    /// Mark one in-flight reverse re-entry call as settled.
    pub fn end_reentry(&mut self, id: RegionId) {
        if let Some(scope) = self.scope_mut(id) {
            scope.pending = scope.pending.saturating_sub(1);
        }
    }

    /// Mark a single region's enclosing run as disposed.
    pub fn mark_run_disposed(&mut self, id: RegionId) {
        if let Some(scope) = self.scope_mut(id) {
            scope.run_disposed = true;
            scope.open = false;
        }
    }

    /// Dispose every region owned by this table (run teardown).
    pub fn dispose_all(&mut self) {
        for scope in &mut self.scopes {
            scope.run_disposed = true;
            scope.open = false;
        }
    }

    pub fn scope(&self, id: RegionId) -> Option<&RegionScope> {
        self.scopes.get(id.0 as usize)
    }

    pub fn scope_mut(&mut self, id: RegionId) -> Option<&mut RegionScope> {
        self.scopes.get_mut(id.0 as usize)
    }

    pub fn len(&self) -> usize {
        self.scopes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.scopes.is_empty()
    }
}
