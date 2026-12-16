#[cfg(test)]
use super::super::script_runtime::BankPickWorkObservation;
#[cfg(test)]
use super::burst_observe::observe_bank_pick_burst_full;
#[cfg(test)]
use super::burst_types::{
    BankPickBurstAdmission, BankPickBurstGuest, BankPickBurstServiceSample,
    BANK_PICK_BURST_FULL_JOBS,
};
#[cfg(test)]
use std::time::Instant;

#[cfg(test)]
mod bank_pick_burst_oracle_tests {
    use super::*;
    use api::identity::{ProcessIncarnation, Publication, RequestIdMinter, Scope, WorkIdentity};
    use api::work::{InputRevision, WorkCapacity, WorkCharge};

    struct Receipt {
        admission: BankPickBurstAdmission,
        guests: Vec<(String, BankPickBurstGuest)>,
        runs: Vec<(api::selected::RunKey, String)>,
        capacity: WorkCapacity,
    }

    impl Receipt {
        fn correct() -> Self {
            let incarnation = ProcessIncarnation::from_start_nonce(std::num::NonZeroU64::MIN);
            let ids = RequestIdMinter::new();
            let runs: Vec<_> = (1..=3)
                .map(|slot| {
                    (
                        api::selected::RunKey {
                            slot,
                            session: 1,
                            run: 1,
                        },
                        format!("guest-{slot}"),
                    )
                })
                .collect();
            let owners = runs
                .iter()
                .take(2)
                .map(|(run, account)| {
                    (
                        account.clone(),
                        BankPickWorkObservation::Accepted {
                            identity: WorkIdentity::new(
                                ids.mint().unwrap(),
                                incarnation,
                                Scope::Slot(run.slot_key().unwrap()),
                                None,
                            )
                            .unwrap(),
                            revision: InputRevision::FIRST,
                        },
                    )
                })
                .chain(std::iter::once((
                    runs[2].1.clone(),
                    BankPickWorkObservation::Full {
                        revision: InputRevision::FIRST,
                        capacity_sequence: Publication::new(Scope::Process, ()).sequence(),
                        charge: WorkCharge::new(0, 192 * 1024 * 1024, 0, 0),
                    },
                )))
                .collect();
            let guests = runs
                .iter()
                .map(|(_, account)| {
                    let mut guest = BankPickBurstGuest::new();
                    guest.burst.query_submitted_at = Some(Instant::now());
                    (account.clone(), guest)
                })
                .collect();
            Self {
                admission: BankPickBurstAdmission {
                    owner_observations: owners,
                    ..Default::default()
                },
                guests,
                runs,
                capacity: WorkCapacity::new(BANK_PICK_BURST_FULL_JOBS, 384 * 1024 * 1024, 0),
            }
        }

        fn evaluate(&mut self) -> bool {
            observe_bank_pick_burst_full(
                &mut self.admission,
                &BankPickBurstServiceSample {
                    capacity_sequence: 0,
                    capacity: self.capacity,
                    worker_available: true,
                    health: None,
                },
                &self.guests,
                &self.runs,
                Instant::now(),
            );
            self.admission.full_witness.is_some()
        }
    }

    #[test]
    fn bank_pick_burst_oracle_accepts_slot_tickets_and_typed_full_custody() {
        let mut receipt = Receipt::correct();
        assert!(receipt.evaluate());
        let witness = receipt.admission.full_witness.unwrap();
        assert_eq!(witness.accepted_identity_accounts.len(), 2);
        assert_eq!(witness.account, "guest-3");
        assert_eq!(witness.retained_revision, InputRevision::FIRST);
    }

    #[test]
    fn bank_pick_burst_oracle_rejects_null_accounts() {
        let mut receipt = Receipt::correct();
        let (_, BankPickWorkObservation::Accepted { identity, .. }) =
            &mut receipt.admission.owner_observations[0]
        else {
            unreachable!()
        };
        *identity = WorkIdentity::new(identity.job(), identity.incarnation(), Scope::Process, None)
            .unwrap();
        assert!(!receipt.evaluate());
    }

    #[test]
    fn bank_pick_burst_oracle_rejects_missing_full_custody() {
        let mut receipt = Receipt::correct();
        receipt.admission.owner_observations.truncate(2);
        assert!(!receipt.evaluate());
    }

    #[test]
    fn bank_pick_burst_oracle_rejects_an_unfilled_job_limit() {
        for jobs in [2, BANK_PICK_BURST_FULL_JOBS - 1] {
            let mut receipt = Receipt::correct();
            receipt.capacity = WorkCapacity::new(jobs, receipt.capacity.bytes(), 0);
            assert!(!receipt.evaluate());
        }
    }
}
