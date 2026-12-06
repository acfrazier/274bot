//! The named worker wrapper that runs one [`CooperativeBankPickJob`] on its
//! own thread, with a test gate that synchronizes step boundaries.

use api::work::{BankPickPhase, CooperativeJob, RetainedState, StepContext, StepOutcome};
#[cfg(test)]
use std::time::Duration;

use super::job::CooperativeBankPickJob;
use super::result::PickResult;
use super::spec::{BankPickInput, BankPickPreflights};
use super::state::BankPickJob;

pub(crate) struct BankPickWorkerJob<J> {
    pub(crate) inner: J,
    thread_name: String,
    #[cfg(test)]
    gate: Option<BankPickStepGate>,
}

pub(crate) type AdmittedBankPickJob = BankPickWorkerJob<CooperativeBankPickJob>;

impl<J> BankPickWorkerJob<J> {
    fn new(name: &str, inner: J) -> Self {
        let mut thread_name = String::with_capacity("bank-pick-".len() + name.len());
        thread_name.push_str("bank-pick-");
        thread_name.push_str(name);
        Self {
            inner,
            thread_name,
            #[cfg(test)]
            gate: None,
        }
    }
}

#[cfg(test)]
struct BankPickStepGate {
    entered: std::sync::mpsc::SyncSender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

impl<J> CooperativeJob for BankPickWorkerJob<J>
where
    J: CooperativeJob<Output = PickResult, Error = std::convert::Infallible, Phase = BankPickPhase>,
{
    type Output = PickResult;
    type Error = std::convert::Infallible;
    type Phase = BankPickPhase;

    fn request_thread(&self) -> Option<api::work::RequestThread<'_>> {
        Some(api::work::RequestThread::new(&self.thread_name))
    }

    fn retained(&self) -> RetainedState {
        self.inner.retained()
    }

    fn step(
        &mut self,
        context: &mut StepContext<'_, Self::Phase>,
    ) -> StepOutcome<Self::Output, Self::Error> {
        let outcome = self.inner.step(context);
        #[cfg(test)]
        if let Some(gate) = self.gate.take() {
            gate.entered
                .send(())
                .expect("bank-pick worker gate receiver remains alive");
            gate.release
                .recv_timeout(Duration::from_secs(4))
                .expect("bank-pick worker gate is released before its bound");
        }
        outcome
    }
}

impl BankPickWorkerJob<CooperativeBankPickJob> {
    pub(crate) fn for_job(
        name: &str,
        job: BankPickJob,
        input: BankPickInput,
        preflights: BankPickPreflights,
    ) -> Self {
        Self::new(name, CooperativeBankPickJob::new(job, input, preflights))
    }
}
