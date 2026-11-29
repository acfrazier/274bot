use api::identity::{Cancellation, Scope, Settlement};
use api::process_condition::ProcessConditions;
use api::work::{
    CooperativeJob, InputRevision, PreparationPhase, RetainedState, StepContext, StepOutcome,
    SubmissionRefusal, WorkAdmission, WorkCharge, WorkFamily, WorkFamilySpec, WorkTicket,
};
use parking_lot::Mutex;
use script::work_admission::WorkService;
use std::hint::black_box;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

#[path = "../../script/src/t_track_bench_support.rs"]
mod measure;

type Service = Arc<Mutex<WorkService>>;
struct Spec;

#[derive(Debug, thiserror::Error)]
#[error("benchmark job failed")]
struct JobError;

impl WorkFamilySpec for Spec {
    const FAMILY: WorkFamily = WorkFamily::CardPreparation;
    type Input = ();
    type Output = u32;
    type Error = JobError;
    type Phase = PreparationPhase;

    fn revision(_: &()) -> InputRevision {
        InputRevision::FIRST
    }
    fn charge(_: &()) -> WorkCharge {
        WorkCharge::new(0, 0, 0, 0)
    }
    fn map_cancellation(reason: Cancellation) -> Cancellation {
        reason
    }
}

struct Job;
impl CooperativeJob for Job {
    type Output = u32;
    type Error = JobError;
    type Phase = PreparationPhase;

    fn step(&mut self, _: &mut StepContext<'_, PreparationPhase>) -> StepOutcome<u32, JobError> {
        StepOutcome::Completed(7)
    }
    fn retained(&self) -> RetainedState {
        RetainedState::clean(0)
    }
}

fn submit(shared: &Service, conditions: &ProcessConditions) -> WorkTicket<Spec> {
    let mut service = shared.lock();
    let identity = service.mint_identity(Scope::Process, None).unwrap();
    service
        .try_submit::<Spec, _>(identity, &(), Job, conditions)
        .unwrap_or_else(|refused| panic!("benchmark submit refused: {:?}", refused.refusal()))
}

fn wait(shared: &Service, ready: impl Fn(&WorkService) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let epoch = {
            let service = shared.lock();
            if ready(&service) {
                return;
            }
            service.publication_epoch()
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "benchmark worker did not publish");
        WorkService::wait_for_publication_change(shared, epoch, remaining);
    }
}

#[test]
#[ignore = "A10 release timing gate; tools/perf/t-track/check.sh supplies T_TRACK_OUT"]
fn t_track_work_service_microbenchmark() {
    measure::warm_process();
    let shared = WorkService::shared().unwrap();
    let conditions = ProcessConditions::new(shared.lock().incarnation());
    assert_eq!(shared.lock().capacity().jobs(), 0);
    let mut classes = Vec::new();
    classes.push(measure::measure(
        "work-service/admit-complete-release",
        false,
        || {
            let ticket = submit(&shared, &conditions);
            wait(&shared, |service| {
                service.borrow_terminal(&ticket).unwrap().is_some()
            });
            assert!(matches!(
                shared.lock().consume(&ticket).unwrap(),
                Settlement::Completed(7)
            ));
            wait(&shared, |service| service.capacity().jobs() == 0);
        },
    ));

    // Retained terminals hold all 64 job permits without worker scheduling noise.
    let mut tickets = Vec::with_capacity(64);
    for _ in 0..64 {
        let ticket = submit(&shared, &conditions);
        wait(&shared, |service| {
            service.borrow_terminal(&ticket).unwrap().is_some()
        });
        tickets.push(ticket);
    }
    classes.push(measure::measure(
        "work-service/saturated-refusal",
        true,
        || {
            let mut service = shared.lock();
            let identity = service.mint_identity(Scope::Process, None).unwrap();
            let refused = service
                .try_submit::<Spec, _>(identity, &(), Job, &conditions)
                .unwrap_err();
            assert_eq!(refused.refusal(), SubmissionRefusal::Full);
            assert_eq!(service.capacity().jobs(), 64);
        },
    ));

    let barrier = Arc::new(Barrier::new(5));
    let mut capacity_intact = true;
    std::thread::scope(|scope| {
        for _ in 0..4 {
            let shared = Arc::clone(&shared);
            let barrier = Arc::clone(&barrier);
            scope.spawn(move || {
                for _ in 0..measure::CALLS {
                    barrier.wait();
                    for _ in 0..32 {
                        black_box(shared.lock().capacity());
                    }
                    barrier.wait();
                }
            });
        }
        classes.push(measure::measure(
            "work-service/contended-capacity",
            true,
            || {
                barrier.wait();
                for _ in 0..32 {
                    capacity_intact &= black_box(shared.lock().capacity()).jobs() == 64;
                }
                barrier.wait();
            },
        ));
    });
    assert!(capacity_intact, "contention changed capacity");
    for ticket in tickets {
        assert!(matches!(
            shared.lock().consume(&ticket).unwrap(),
            Settlement::Completed(7)
        ));
    }
    wait(&shared, |service| service.capacity().jobs() == 0);
    WorkService::shutdown(&shared).unwrap();
    measure::write_report(classes);
}
