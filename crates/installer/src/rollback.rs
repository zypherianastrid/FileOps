//! Transactional installation step runner with automatic reverse-order rollback.

type RollbackEntry = (&'static str, Box<dyn FnOnce()>);

/// Executes installation steps sequentially and rolls back all completed steps
/// in reverse order if any step fails.
pub struct InstallTransaction {
    rollbacks: Vec<RollbackEntry>,
}

impl Default for InstallTransaction {
    fn default() -> Self {
        Self::new()
    }
}

impl InstallTransaction {
    /// Creates an empty transaction.
    pub fn new() -> Self {
        Self {
            rollbacks: Vec::new(),
        }
    }

    /// Runs `action`; if it succeeds, records `rollback` to undo it on later failure.
    pub fn step<F, R>(
        &mut self,
        name: &'static str,
        action: F,
        rollback: R,
    ) -> Result<(), String>
    where
        F: FnOnce() -> Result<(), String>,
        R: FnOnce() + 'static,
    {
        match action() {
            Ok(()) => {
                self.rollbacks.push((name, Box::new(rollback)));
                Ok(())
            }
            Err(err) => {
                eprintln!("[installer] Step '{name}' failed: {err}. Rolling back...");
                self.rollback_all();
                Err(format!("Step '{name}' failed: {err}"))
            }
        }
    }

    /// Commits the transaction, discarding rollback handlers.
    pub fn commit(mut self) {
        self.rollbacks.clear();
    }

    fn rollback_all(&mut self) {
        while let Some((name, rb)) = self.rollbacks.pop() {
            eprintln!("[installer] Rolling back '{name}'...");
            rb();
        }
    }
}
