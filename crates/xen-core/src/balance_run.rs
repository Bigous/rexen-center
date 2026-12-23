//! The load balancing advisor's calls: asking the server about each
//! proposed move, and running the moves the user accepted.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use xapi::{Host, Ref, Session, Vm, VmPowerState};

use crate::backend::{ConnectionId, OperationId, Shared};
use crate::balance::{BalanceSettings, Plan, Snapshot};
use crate::operations::{OperationObject, OperationStep, Span, TaskOutcome, run_task, set_busy};
use crate::xva_run::{CancelFlag, TransferControl};

/// The server is asked about at most this many moves for one proposal.
const MAX_ASKED: usize = 60;

/// What the advisor works on.
#[derive(Debug, Clone, PartialEq)]
pub struct BalanceInput {
    pub snapshot: Snapshot,
    pub settings: BalanceSettings,
}

/// The advisor's plan with every move accepted by
/// `VM.assert_can_boot_here`. A refused move is ruled out and the plan made
/// again without it. An error that is not the server's refusal ends it.
pub(crate) async fn recommend(session: &Session, input: &BalanceInput) -> xapi::Result<Plan> {
    let mut refused: HashSet<(Ref<Vm>, Ref<Host>)> = HashSet::new();
    let mut accepted: HashSet<(Ref<Vm>, Ref<Host>)> = HashSet::new();
    'plan: loop {
        let plan = input.snapshot.plan(&input.settings, &refused);
        for m in &plan.moves {
            let pair = (m.vm.clone(), m.to.clone());
            if accepted.contains(&pair) {
                continue;
            }
            let may = if accepted.len() + refused.len() < MAX_ASKED {
                match xapi::vm::assert_can_boot_here(session, &m.vm, &m.to).await {
                    Ok(()) => true,
                    Err(xapi::Error::Api { code, .. }) if code != "SESSION_INVALID" => {
                        tracing::debug!(code, "balance: the server refuses a move");
                        false
                    }
                    Err(e) => return Err(e),
                }
            } else {
                // Not asked: not proposed.
                false
            };
            if !may {
                refused.insert(pair);
                continue 'plan;
            }
            accepted.insert(pair);
        }
        return Ok(plan);
    }
}

/// Migrates the VMs one at a time, in order. A move that fails ends the
/// run; Cancel lets the current move finish and starts no other.
pub(crate) async fn run(
    shared: &Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    session: &Session,
    moves: &[(Ref<Vm>, Ref<Host>)],
) -> TaskOutcome {
    let cancel = Arc::new(CancelFlag::default());
    shared.register_transfer(
        op,
        TransferControl {
            cancel: cancel.clone(),
            finish: None,
        },
    );
    let outcome = moves_in_order(shared, connection, op, session, moves, &cancel).await;
    shared.unregister_transfer(op);
    outcome
}

async fn moves_in_order(
    shared: &Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    session: &Session,
    moves: &[(Ref<Vm>, Ref<Host>)],
    cancel: &CancelFlag,
) -> TaskOutcome {
    let count = moves.len();
    for (index, (vm, host)) in moves.iter().enumerate() {
        if cancel.is_set() {
            return TaskOutcome::Cancelled;
        }
        let model = crate::storage_run::model(shared, connection);
        // Shut down or moved by someone meanwhile: nothing left to do.
        let Some(record) = model
            .vms
            .get(vm)
            .filter(|v| v.power_state == VmPowerState::Running && &v.resident_on != host)
        else {
            continue;
        };
        let step = OperationStep::BalancingMove {
            vm: record.name_label.clone(),
            host: model
                .hosts
                .get(host)
                .map(|h| h.name_label.clone())
                .unwrap_or_default(),
            index: index + 1,
            count,
        };
        shared.update_operation(op, |o| o.step = Some(step));
        let span = Span(
            index as f64 / count as f64,
            (index + 1) as f64 / count as f64,
        );
        let object = OperationObject::Vm(vm.clone());
        set_busy(shared, connection, &object, true);
        let start = async {
            // Things may have changed since the proposal.
            xapi::vm::assert_can_boot_here(session, vm, host).await?;
            let options = HashMap::from([("live".to_owned(), "true".to_owned())]);
            xapi::vm::async_pool_migrate(session, vm, host, &options).await
        };
        let outcome = run_task(shared, op, session, start, span, false).await;
        set_busy(shared, connection, &object, false);
        match outcome {
            TaskOutcome::Succeeded => {}
            other => return other,
        }
    }
    TaskOutcome::Succeeded
}
