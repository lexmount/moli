use moli_core::page::RuntimeConsoleMessageSnapshot;

/// The Worker log keeps every record for non-Inspector consumers. Once a
/// frontend has enabled the native agent, only embedder records need projection.
#[derive(Debug, Default)]
pub(super) struct WorkerConsoleHistory {
    entries: Vec<RuntimeConsoleMessageSnapshot>,
    host_entries: Vec<usize>,
}

impl WorkerConsoleHistory {
    pub(super) fn push(
        &mut self,
        message: RuntimeConsoleMessageSnapshot,
        reported_by_inspector: bool,
    ) {
        if !reported_by_inspector {
            self.host_entries.push(self.entries.len());
        }
        self.entries.push(message);
    }

    pub(super) fn entries(&self) -> &[RuntimeConsoleMessageSnapshot] {
        &self.entries
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn rebind_context(&mut self, previous_id: i64, new_id: i64) {
        for entry in &mut self.entries {
            if entry.execution_context_id == previous_id {
                entry.execution_context_id = new_id;
            }
        }
    }

    pub(super) fn project_pending(
        &self,
        pending: &[RuntimeConsoleMessageSnapshot],
        inspector_enabled: bool,
    ) -> Vec<RuntimeConsoleMessageSnapshot> {
        if !inspector_enabled {
            return pending.to_vec();
        }
        let start = self.entries.len() - pending.len();
        let start = self.host_entries.partition_point(|&index| index < start);
        self.host_entries[start..]
            .iter()
            .map(|&index| self.entries[index].clone())
            .collect()
    }
}
